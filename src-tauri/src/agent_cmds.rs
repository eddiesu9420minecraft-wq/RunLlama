//! Agent and MCP commands. Built-in tools are local and read-only; MCP tools
//! come only from servers the user added, and only the tools the user allowed.

use super::{e, AppState, R};
use runllama_core::agent::{self, AgentOutput, Builtin, Step, ToolFuture, ToolHost};
use runllama_core::chat::Sampling;
use runllama_core::fileengine::{ContextDoc, ParserRegistry};
use runllama_core::mcp::{self, ServerConfig, Tool};
use runllama_core::{attach, db::Db};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use tauri::ipc::Channel;
use tauri::State;
use tokio::sync::Notify;

const KEY: &str = "mcp_servers";

/// Running MCP servers, started on first use.
pub type McpClients = tokio::sync::Mutex<HashMap<String, mcp::Client>>;

fn load(db: &Db) -> Vec<ServerConfig> {
    db.get_setting(KEY).ok().flatten().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn store(db: &Db, list: &[ServerConfig]) -> R<()> {
    db.set_setting(KEY, &serde_json::to_string(list).map_err(e)?).map_err(e)
}

async fn stop_client(state: &AppState, id: &str) {
    if let Some(c) = state.mcp.lock().await.remove(id) {
        c.stop().await;
    }
}

#[tauri::command]
pub fn mcp_servers(state: State<'_, AppState>) -> Vec<ServerConfig> {
    load(&state.db)
}

#[tauri::command(async)]
pub async fn mcp_save(state: State<'_, AppState>, mut config: ServerConfig) -> R<ServerConfig> {
    config.name = config.name.trim().to_string();
    config.command = config.command.trim().to_string();
    config.args.retain(|a| !a.trim().is_empty());
    mcp::validate(&config).map_err(|c| c.to_string())?;
    let mut list = load(&state.db);
    if config.id.is_empty() {
        config.id = uuid::Uuid::new_v4().to_string();
    }
    match list.iter_mut().find(|s| s.id == config.id) {
        Some(old) => {
            if old.command != config.command || old.args != config.args {
                // A different program: forget what was allowed for the old one.
                config.allowed.clear();
            }
            *old = config.clone();
        }
        None => list.push(config.clone()),
    }
    store(&state.db, &list)?;
    stop_client(&state, &config.id).await;
    Ok(config)
}

#[tauri::command(async)]
pub async fn mcp_remove(state: State<'_, AppState>, id: String) -> R<()> {
    let mut list = load(&state.db);
    list.retain(|s| s.id != id);
    store(&state.db, &list)?;
    stop_client(&state, &id).await;
    Ok(())
}

#[tauri::command(async)]
pub async fn mcp_set_allowed(state: State<'_, AppState>, id: String, tools: Vec<String>) -> R<()> {
    let mut list = load(&state.db);
    let s = list.iter_mut().find(|s| s.id == id).ok_or("mcp_not_found")?;
    s.allowed = tools;
    store(&state.db, &list)
}

async fn ensure_started<'a>(clients: &'a mut HashMap<String, mcp::Client>, cfg: &ServerConfig) -> R<&'a mut mcp::Client> {
    if !clients.contains_key(&cfg.id) {
        let c = mcp::Client::start(cfg).await.map_err(e)?;
        clients.insert(cfg.id.clone(), c);
    }
    Ok(clients.get_mut(&cfg.id).unwrap())
}

/// Starts the server if needed and lists its tools.
#[tauri::command(async)]
pub async fn mcp_tools(state: State<'_, AppState>, id: String) -> R<Vec<Tool>> {
    let cfg = load(&state.db).into_iter().find(|s| s.id == id).ok_or("mcp_not_found")?;
    let mut clients = state.mcp.lock().await;
    let res = ensure_started(&mut clients, &cfg).await?.list_tools().await;
    if res.is_err() {
        // A broken connection is not kept.
        if let Some(c) = clients.remove(&id) {
            c.stop().await;
        }
    }
    res.map_err(e)
}

#[tauri::command(async)]
pub async fn mcp_stop(state: State<'_, AppState>, id: String) -> R<()> {
    stop_client(&state, &id).await;
    Ok(())
}

struct McpTool {
    exposed: String,
    server: ServerConfig,
    tool: String,
}

struct AppTools<'s> {
    builtin: Builtin,
    mcp: Vec<McpTool>,
    mcp_specs: Vec<Value>,
    clients: &'s McpClients,
}

impl ToolHost for AppTools<'_> {
    fn specs(&self) -> Vec<Value> {
        let mut v = self.builtin.specs();
        v.extend(self.mcp_specs.iter().cloned());
        v
    }

    fn call<'a>(&'a self, name: &'a str, args: Value) -> ToolFuture<'a> {
        Box::pin(async move {
            if self.builtin.has(name) {
                return self.builtin.call(name, &args);
            }
            let t = self.mcp.iter().find(|t| t.exposed == name).ok_or_else(|| format!("unknown tool {name}"))?;
            // Checked again at call time: only tools the user allowed.
            if !t.server.allowed.contains(&t.tool) {
                return Err("this tool is not allowed".into());
            }
            let mut clients = self.clients.lock().await;
            let c = ensure_started(&mut clients, &t.server).await?;
            c.call(&t.tool, args).await
        })
    }
}

#[tauri::command(async)]
#[allow(clippy::too_many_arguments)]
pub async fn agent_run(
    state: State<'_, AppState>,
    messages: Vec<Value>,
    sampling: Sampling,
    docs: Vec<ContextDoc>,
    use_mcp: bool,
    max_steps: usize,
    on_step: Channel<Step>,
) -> R<AgentOutput> {
    let mgr = state.server.clone();
    let info = mgr.info().filter(|i| i.status == "ready").ok_or("no model is loaded")?;

    // Index the attached documents (cached by content hash).
    let db = state.db.clone();
    let doc_ids = tokio::task::spawn_blocking(move || {
        let reg = ParserRegistry::default();
        let dir = attach::store_dir();
        let mut ids = Vec::new();
        for d in &docs {
            if let Ok(b) = attach::original(&dir, &d.id) {
                if let Ok(i) = db.fe_add(&reg, "app", &d.id, &d.name, &d.mime, &b) {
                    if i.status == "ready" {
                        ids.push(i.id);
                    }
                }
            }
        }
        ids
    })
    .await
    .map_err(e)?;

    // MCP tools the user allowed, from enabled servers.
    let mut mcp_tools = Vec::new();
    let mut mcp_specs = Vec::new();
    if use_mcp {
        for cfg in load(&state.db).into_iter().filter(|s| s.enabled && !s.allowed.is_empty()) {
            let listed = {
                let mut clients = state.mcp.lock().await;
                match ensure_started(&mut clients, &cfg).await {
                    Ok(c) => c.list_tools().await.map_err(e),
                    Err(err) => Err(err),
                }
            };
            let Ok(listed) = listed else { continue };
            for t in listed.into_iter().filter(|t| cfg.allowed.contains(&t.name)) {
                let exposed = mcp::exposed_name(&cfg.name, &t.name);
                mcp_specs.push(json!({ "type": "function", "function": { "name": exposed, "description": format!("[{}] {}", cfg.name, t.description), "parameters": t.input_schema } }));
                mcp_tools.push(McpTool { exposed, server: cfg.clone(), tool: t.name });
            }
        }
    }
    let tools = AppTools { builtin: Builtin { db: state.db.clone(), owner: "app".into(), docs: doc_ids }, mcp: mcp_tools, mcp_specs, clients: &state.mcp };

    let cancel = Arc::new(Notify::new());
    *state.agent_cancel.lock().unwrap() = Some(cancel.clone());
    let key = mgr.api_key();
    let res = agent::run(mgr.http(), &info.base_url, key.as_deref(), messages, &sampling, &tools, max_steps, cancel, |s| {
        let _ = on_step.send(s.clone());
    })
    .await;
    *state.agent_cancel.lock().unwrap() = None;
    res.map_err(e)
}

#[tauri::command]
pub fn agent_cancel(state: State<'_, AppState>) {
    if let Some(c) = state.agent_cancel.lock().unwrap().as_ref() {
        c.notify_one();
    }
}
