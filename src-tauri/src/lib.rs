//! Tauri command layer. Thin wrappers over runllama-core: no model, process
//! or hardware logic lives here.

mod agent_cmds;

use runllama_core::backends::{self, Discovery, LlamaProbe};
use runllama_core::bench::{self, BenchConfig, BenchResult};
use runllama_core::chat::{self, ChatEvent, ChatStats, Sampling};
use runllama_core::db::{BenchmarkRow, Conversation, Db, Message, ModelRow};
use runllama_core::hardware::{Monitor, Snapshot};
use runllama_core::gateway::{self, keys::{ApiKey, IssuedKey, KeySpec, KeyStats}, Gateway, GatewayConfig, GatewayStatus};
use runllama_core::hub;
use runllama_core::pool::{self, ModelPool};
use runllama_core::models::{self, ScanReport};
use runllama_core::server::{self, LaunchFailure, LaunchParams, LoadOptions, ModelManager, ModelState, ServerInfo};
use runllama_core::{advisor, attach, paths, runtime, storage};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::ipc::Channel;
use tauri::{Emitter, Manager, RunEvent, State};
use tokio::sync::Notify;

struct AppState {
    db: Arc<Db>,
    /// Hugging Face downloads (queue, progress, resume).
    hub: hub::Downloader,
    /// For huggingface.co (system proxy honoured; the model runtime's client is loopback-only).
    web: reqwest::Client,
    /// The only owner of the llama-server process; every page reads its state.
    server: ModelManager,
    /// Extra models loaded next to the main one (own processes and ports).
    pool: ModelPool,
    /// RunLlama's own API server: API keys, quotas, rate limits, usage.
    gateway: Gateway,
    /// Created on first use (NVML and PDH setup), off the startup path.
    monitor: Mutex<Option<Monitor>>,
    chat_cancel: Cancels,
    bench_cancel: Mutex<Option<Arc<Notify>>>,
    tune_cancel: Mutex<Option<(Arc<Notify>, Arc<std::sync::atomic::AtomicBool>)>>,
    agent_cancel: Cancels,
    /// MCP servers the user added, started on first use.
    mcp: agent_cmds::McpClients,
    /// Last vision placement decided by llama.cpp's fit, keyed by the settings
    /// that affect it, so the command preview can show what a load will run.
    vision_cache: Mutex<std::collections::HashMap<String, String>>,
}

type R<T> = Result<T, String>;

fn e<E: std::fmt::Display>(err: E) -> String {
    err.to_string()
}

/// Pages the window may show: the bundled app (production) or the Vite dev server.
fn is_app_url(url: &tauri::Url) -> bool {
    match url.scheme() {
        "tauri" => true,
        "http" | "https" => matches!(url.host_str(), Some("tauri.localhost")) || (cfg!(debug_assertions) && url.host_str() == Some("localhost")),
        "about" => url.as_str() == "about:blank",
        _ => false,
    }
}

fn pid_file() -> PathBuf {
    paths::data_dir().join("gui-server.json")
}

// ---- app / settings ------------------------------------------------------

#[derive(Serialize)]
struct AppInfo {
    version: String,
    data_dir: String,
    os: String,
    arch: String,
}

#[derive(Serialize)]
struct StorageInfo {
    #[serde(flatten)]
    usage: storage::Usage,
    /// `RUNLLAMA_DATA_DIR` is set: the root is fixed and cannot be moved here.
    overridden: bool,
}

fn storage_info_now() -> StorageInfo {
    StorageInfo {
        usage: storage::usage(&paths::storage_base(), &paths::data_dir()),
        overridden: std::env::var_os("RUNLLAMA_DATA_DIR").is_some(),
    }
}

#[tauri::command(async)]
fn storage_info() -> StorageInfo {
    storage_info_now()
}

/// Records a move of the storage root; it runs at the next start.
#[tauri::command(async)]
fn storage_move(new_root: String) -> R<StorageInfo> {
    if std::env::var_os("RUNLLAMA_DATA_DIR").is_some() {
        return Err("storage_overridden".into());
    }
    storage::request_move(&paths::storage_base(), &paths::data_dir(), Path::new(&new_root)).map_err(e)?;
    Ok(storage_info_now())
}

#[tauri::command(async)]
fn storage_cancel_move() -> R<StorageInfo> {
    storage::cancel_move(&paths::storage_base()).map_err(e)?;
    Ok(storage_info_now())
}

/// Old program files an update left in the install folder (installed copies only).
#[tauri::command(async)]
fn cleanup_scan() -> Vec<runllama_core::cleanup::Residue> {
    use runllama_core::cleanup;
    cleanup::current_install().map(|(dir, exe)| cleanup::find_residue(&dir, &exe)).unwrap_or_default()
}

/// Removes files the user confirmed; each must still be in a fresh scan.
#[tauri::command(async)]
fn cleanup_remove(paths: Vec<String>) -> R<runllama_core::cleanup::CleanupReport> {
    use runllama_core::cleanup;
    let (dir, exe) = cleanup::current_install().ok_or("cannot find the program folder")?;
    Ok(cleanup::remove_residue(&dir, &exe, &paths))
}

/// Restarts RunLlama (used to apply a storage move). Models are unloaded on exit.
#[tauri::command]
fn app_restart(app: tauri::AppHandle) {
    app.restart();
}

#[tauri::command]
fn app_info() -> AppInfo {
    AppInfo {
        version: runllama_core::VERSION.to_string(),
        data_dir: paths::data_dir().to_string_lossy().into_owned(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
    }
}

#[tauri::command]
fn settings_all(state: State<'_, AppState>) -> R<std::collections::HashMap<String, String>> {
    Ok(state
        .db
        .all_settings()
        .map_err(e)?
        .into_iter()
        .filter(|(k, _)| k != runtime::SETTING_DISCOVERY)
        .collect())
}

#[tauri::command]
fn settings_set(state: State<'_, AppState>, key: String, value: String) -> R<()> {
    state.db.set_setting(&key, &value).map_err(e)
}

// ---- hardware / discovery ------------------------------------------------

#[tauri::command(async)]
fn hw_snapshot(state: State<'_, AppState>) -> Snapshot {
    let pid = state.server.info().map(|i| i.pid);
    state.monitor.lock().unwrap().get_or_insert_with(Monitor::new).snapshot(pid)
}

#[tauri::command(async)]
fn discovery(state: State<'_, AppState>, refresh: bool) -> R<Discovery> {
    if !refresh {
        if let Some(d) = runtime::cached_discovery(&state.db) {
            return Ok(d);
        }
    }
    let d = runtime::refresh_discovery(&state.db).map_err(e)?;
    models::scan(&state.db).map_err(e)?;
    Ok(d)
}

#[tauri::command(async)]
fn backend_probe(server_exe: String) -> R<LlamaProbe> {
    let p = Path::new(&server_exe);
    let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if !name.starts_with("llama-server") {
        return Err("only a llama-server executable can be probed".into());
    }
    backends::probe(p).ok_or_else(|| "could not run llama-server".to_string())
}

#[tauri::command(async)]
fn active_server_exe(state: State<'_, AppState>) -> R<String> {
    runtime::server_exe(&state.db)
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(e)
}

// ---- models --------------------------------------------------------------

#[tauri::command(async)]
fn models_list(state: State<'_, AppState>) -> R<Vec<ModelRow>> {
    models::list(&state.db).map_err(e)
}

#[tauri::command(async)]
fn models_scan(state: State<'_, AppState>) -> R<ScanReport> {
    models::scan(&state.db).map_err(e)
}

#[tauri::command]
fn model_dirs(state: State<'_, AppState>) -> R<Vec<String>> {
    state.db.model_dirs().map_err(e)
}

#[tauri::command(async)]
fn model_dir_add(state: State<'_, AppState>, path: String) -> R<ScanReport> {
    if !Path::new(&path).is_dir() {
        return Err("not a folder".into());
    }
    state.db.add_model_dir(&path).map_err(e)?;
    models::scan(&state.db).map_err(e)
}

#[tauri::command(async)]
fn model_dir_remove(state: State<'_, AppState>, path: String) -> R<()> {
    state.db.remove_model_dir(&path).map_err(e)?;
    // Forget models that lived in that folder; files stay on disk.
    for m in state.db.models().map_err(e)? {
        if Path::new(&m.path).starts_with(&path) {
            let still_covered = state
                .db
                .model_dirs()
                .map_err(e)?
                .iter()
                .any(|d| Path::new(&m.path).starts_with(d));
            if !still_covered {
                state.db.remove_model(&m.path).map_err(e)?;
            }
        }
    }
    Ok(())
}

#[tauri::command(async)]
fn model_import(state: State<'_, AppState>, path: String) -> R<ModelRow> {
    models::import(&state.db, Path::new(&path)).map_err(e)
}

#[tauri::command(async)]
fn model_delete(state: State<'_, AppState>, path: String, delete_file: bool) -> R<()> {
    if state.server.info().map(|i| i.model_path == path).unwrap_or(false) {
        state.server.stop();
    }
    state.pool.stop(&path);
    models::delete(&state.db, &path, delete_file).map_err(e)
}

fn memory_for_load(state: &AppState) -> (u64, u64, u64) {
    let running_pid = state.server.info().map(|i| i.pid);
    let snap = state.monitor.lock().unwrap().get_or_insert_with(Monitor::new).snapshot(running_pid);
    advisor::memory_for_load(&snap)
}

fn file_len(p: Option<&String>) -> u64 {
    p.and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len()).unwrap_or(0)
}

#[tauri::command(async)]
fn advise(state: State<'_, AppState>, model_path: String, ctx: u32, kv_type: String) -> R<advisor::Advice> {
    let all = models::list(&state.db).map_err(e)?;
    let model = all.iter().find(|m| m.path == model_path).ok_or("unknown model")?;
    let mmproj = file_len(model.mmproj_path.as_ref());
    let (free, total, ram) = memory_for_load(&state);
    Ok(advisor::advise(model, mmproj, ctx, &kv_type, free, total, ram))
}

fn vision_key(p: &LaunchParams) -> String {
    let mut k = p.clone();
    k.vision = String::new();
    k.api_key = None;
    k.port = 0;
    k.host = String::new();
    k.extra_args = String::new();
    serde_json::to_string(&k).unwrap_or_default()
}

/// Turns `vision = auto` into `gpu` or `defer`. `exact`: ask llama.cpp's own
/// fit (two dry runs of `llama-fit-params`, a few seconds); otherwise reuse
/// the last answer for the same settings, or estimate.
fn resolve_vision(state: &AppState, mut p: LaunchParams, exe: Option<&Path>, exact: bool) -> LaunchParams {
    if p.vision != "auto" {
        return p;
    }
    if p.mmproj_path.is_none() || p.device == "cpu" {
        p.vision = "gpu".into();
        return p;
    }
    let key = vision_key(&p);
    if exact {
        if let Some(costs) = exe.and_then(|x| server::mmproj_costs_offload(x, &p)) {
            p.vision = if costs { "defer" } else { "gpu" }.into();
            state.vision_cache.lock().unwrap().insert(key, p.vision.clone());
            return p;
        }
    } else if let Some(v) = state.vision_cache.lock().unwrap().get(&key) {
        p.vision = v.clone();
        return p;
    }
    // Fallback: estimate from file sizes and free VRAM.
    let (free, total, ram) = memory_for_load(state);
    let model = models::list(&state.db).ok().and_then(|all| all.into_iter().find(|m| m.path == p.model_path));
    advisor::resolve_vision(&mut p, model.as_ref(), free, total, ram);
    p
}

#[tauri::command(async)]
fn profile_get(state: State<'_, AppState>, model_path: String) -> R<LaunchParams> {
    let mut p: LaunchParams = state
        .db
        .launch_profile(&model_path)
        .map_err(e)?
        .and_then(|j| serde_json::from_str(&j).ok())
        .unwrap_or_default();
    p.model_path = model_path.clone();
    // Pick up files added next to the model since the last scan (e.g. its mmproj).
    if let Some(dir) = Path::new(&model_path).parent() {
        let _ = models::refresh_folder(&state.db, dir);
    }
    if p.mmproj_path.as_ref().map_or(true, |m| !Path::new(m).is_file()) {
        p.mmproj_path = models::list(&state.db)
            .map_err(e)?
            .into_iter()
            .find(|m| m.path == model_path)
            .and_then(|m| m.mmproj_path);
    }
    p.api_key = None;
    Ok(p)
}

#[tauri::command]
fn profile_save(state: State<'_, AppState>, mut params: LaunchParams) -> R<()> {
    // Credentials are never written to the database.
    params.api_key = None;
    let json = serde_json::to_string(&params).map_err(e)?;
    state.db.save_launch_profile(&params.model_path, &json).map_err(e)
}

#[tauri::command(async)]
fn command_preview(state: State<'_, AppState>, params: LaunchParams) -> R<String> {
    let exe = runtime::server_exe(&state.db).map_err(e)?;
    let port = if params.port == 0 { 0 } else { params.port };
    let params = resolve_vision(&state, params, Some(&exe), false);
    let args = params.build_args(port).map_err(e)?;
    let mut line = server::command_line(&exe, &args);
    if params.port == 0 {
        line = line.replace("--port 0", "--port <auto>");
    }
    Ok(line)
}

// ---- server --------------------------------------------------------------

/// Requests a model load and returns immediately. Loading runs on a background
/// task; progress and the result arrive as `model-state` events.
#[tauri::command]
async fn server_start(state: State<'_, AppState>, params: LaunchParams) -> Result<ModelState, LaunchFailure> {
    let fail = |m: String| LaunchFailure {
        kind: "invalid".into(),
        message: m,
        exit_code: None,
        command_line: String::new(),
        log_tail: vec![],
    };
    let exe = runtime::server_exe(&state.db).map_err(|x| fail(x.to_string()))?;
    // llama-server allows any web origin by default. Without a key a web page
    // open in the user's browser could talk to the local model, so the app
    // always sets one (visible on the API page).
    let opts = LoadOptions { timeout: Duration::from_secs(1800), auto_api_key: true };
    let params = if params.vision == "auto" && params.mmproj_path.is_some() {
        let exe2 = exe.clone();
        let st = state.inner();
        // A few seconds of llama-fit-params; keep it off the async runtime.
        tokio::task::block_in_place(|| resolve_vision(st, params, Some(&exe2), true))
    } else {
        resolve_vision(&state, params, Some(&exe), false)
    };
    state.server.request_load(&exe, params, opts)?;
    Ok(state.server.state())
}

// ---- extra models --------------------------------------------------------

/// Memory a model would need with these settings, against what is free now.
/// Free memory is read without adding back the main model: it stays loaded.
fn pool_budget_for(state: &AppState, p: &LaunchParams) -> R<pool::Budget> {
    let all = models::list(&state.db).map_err(e)?;
    let model = all.iter().find(|m| m.path == p.model_path).ok_or("unknown model")?;
    let mmproj = if p.vision == "defer" { 0 } else { file_len(p.mmproj_path.as_ref()) };
    let snap = state.monitor.lock().unwrap().get_or_insert_with(Monitor::new).snapshot(None);
    let (free, total, ram) = advisor::memory_for_load(&snap);
    let a = advisor::advise(model, mmproj, p.ctx_size, &p.cache_type_k, free, total, ram);
    let need = a.model_bytes + a.mmproj_bytes + a.kv_bytes + a.overhead_bytes;
    Ok(pool::budget(need, free, ram))
}

#[tauri::command(async)]
fn pool_budget(state: State<'_, AppState>, params: LaunchParams) -> R<pool::Budget> {
    pool_budget_for(&state, &params)
}

/// Loads a model next to the main one. Refused while another load is running
/// (free memory is not meaningful then) or when the estimate does not fit.
#[tauri::command]
async fn pool_load(state: State<'_, AppState>, mut params: LaunchParams) -> R<Vec<ModelState>> {
    if state.server.state().phase == "loading" || state.pool.busy() {
        return Err("busy_loading".into());
    }
    if state.server.info().map(|i| i.model_path == params.model_path).unwrap_or(false) {
        return Err("already_main".into());
    }
    let exe = runtime::server_exe(&state.db).map_err(e)?;
    // The on-demand projector reload only exists for the main model.
    if params.vision == "auto" || params.vision == "defer" {
        params.vision = "gpu".into();
    }
    // Always loopback and a fresh port for extras.
    params.host = "127.0.0.1".into();
    params.port = 0;
    let b = pool_budget_for(&state, &params)?;
    if !b.ok {
        return Err(format!("memory_budget:{}:{}", b.need, b.available));
    }
    let opts = LoadOptions { timeout: Duration::from_secs(1800), auto_api_key: true };
    state.pool.load(&exe, params, opts).map_err(|f| f.to_string())?;
    Ok(state.pool.states())
}

#[tauri::command(async)]
fn pool_stop(state: State<'_, AppState>, model_path: String) -> Vec<ModelState> {
    state.pool.stop(&model_path);
    state.pool.states()
}

#[tauri::command(async)]
fn pool_list(state: State<'_, AppState>) -> Vec<ModelState> {
    state.pool.states()
}

/// Cancels a load in progress or unloads the model; returns once the process is gone.
#[tauri::command(async)]
fn server_stop(state: State<'_, AppState>) -> bool {
    state.server.stop()
}

#[tauri::command(async)]
fn model_state(state: State<'_, AppState>) -> ModelState {
    state.server.state()
}

#[tauri::command(async)]
fn server_info(state: State<'_, AppState>) -> Option<ServerInfo> {
    state.server.info()
}

#[tauri::command(async)]
fn server_log(state: State<'_, AppState>) -> Vec<String> {
    state.server.log_lines()
}

#[tauri::command(async)]
fn server_api_key(state: State<'_, AppState>) -> Option<String> {
    state.server.api_key()
}

// ---- API management (RunLlama's own API server) --------------------------

fn gateway_config(db: &Db) -> GatewayConfig {
    let get = |k: &str| db.get_setting(k).ok().flatten();
    let d = GatewayConfig::default();
    GatewayConfig {
        port: get("api.port").and_then(|v| v.parse().ok()).filter(|p: &u16| *p > 0).unwrap_or(d.port),
        lan: get("api.lan").as_deref() == Some("1"),
        autostart: get("api.autostart").as_deref() == Some("1"),
    }
}

/// The models the API server can forward to: the main model first, then the extras.
fn gateway_resolver(server: ModelManager, pool: ModelPool) -> gateway::Resolver {
    Arc::new(move || {
        let mut v = Vec::new();
        let mut push = |i: ServerInfo, key: Option<String>| {
            if i.status == "ready" {
                v.push(gateway::Upstream { id: gateway::model_id(&i.model_path), path: i.model_path, base_url: i.base_url, api_key: key });
            }
        };
        if let Some(i) = server.info() {
            push(i, server.api_key());
        }
        for st in pool.states() {
            if let Some(i) = st.info {
                let key = pool.get(&i.model_path).and_then(|m| m.api_key());
                push(i, key);
            }
        }
        v
    })
}

#[derive(Serialize)]
struct ApiOverview {
    status: GatewayStatus,
    config: GatewayConfig,
}

fn api_overview_now(state: &AppState) -> ApiOverview {
    ApiOverview { status: state.gateway.status(), config: gateway_config(&state.db) }
}

#[tauri::command(async)]
fn api_overview(state: State<'_, AppState>) -> ApiOverview {
    api_overview_now(&state)
}

/// Saves the settings. A running server keeps its address until it is restarted.
#[tauri::command(async)]
fn api_config_set(state: State<'_, AppState>, config: GatewayConfig) -> R<ApiOverview> {
    if config.port < 1024 {
        return Err("port_range".into());
    }
    state.db.set_setting("api.port", &config.port.to_string()).map_err(e)?;
    state.db.set_setting("api.lan", if config.lan { "1" } else { "0" }).map_err(e)?;
    state.db.set_setting("api.autostart", if config.autostart { "1" } else { "0" }).map_err(e)?;
    Ok(api_overview_now(&state))
}

#[tauri::command]
async fn api_server_start(state: State<'_, AppState>) -> R<ApiOverview> {
    state.gateway.start(&gateway_config(&state.db)).map_err(e)?;
    Ok(api_overview_now(&state))
}

#[tauri::command]
async fn api_server_stop(state: State<'_, AppState>) -> R<ApiOverview> {
    state.gateway.stop().await;
    Ok(api_overview_now(&state))
}

#[tauri::command]
async fn api_server_restart(state: State<'_, AppState>) -> R<ApiOverview> {
    state.gateway.restart(&gateway_config(&state.db)).await.map_err(e)?;
    Ok(api_overview_now(&state))
}

#[tauri::command(async)]
fn api_keys_list(state: State<'_, AppState>) -> Vec<ApiKey> {
    state.gateway.keys().list()
}

/// Returns the full key once; it is not stored and cannot be shown again.
#[tauri::command(async)]
fn api_key_create(state: State<'_, AppState>, spec: KeySpec) -> R<IssuedKey> {
    state.gateway.keys().create(&spec).map_err(e)
}

#[tauri::command(async)]
fn api_key_update(state: State<'_, AppState>, id: String, spec: KeySpec) -> R<ApiKey> {
    state.gateway.keys().update(&id, &spec).map_err(e)
}

/// New secret for the key; the old one stops working immediately.
#[tauri::command(async)]
fn api_key_reset(state: State<'_, AppState>, id: String) -> R<IssuedKey> {
    state.gateway.keys().reset(&id).map_err(e)
}

#[tauri::command(async)]
fn api_key_set_enabled(state: State<'_, AppState>, id: String, enabled: bool) -> R<ApiKey> {
    state.gateway.keys().set_enabled(&id, enabled).map_err(e)
}

#[tauri::command(async)]
fn api_key_revoke(state: State<'_, AppState>, id: String) -> R<ApiKey> {
    state.gateway.keys().revoke(&id).map_err(e)
}

#[tauri::command(async)]
fn api_key_delete(state: State<'_, AppState>, id: String) -> R<()> {
    state.gateway.keys().delete(&id).map_err(e)
}

#[tauri::command(async)]
fn api_key_reset_usage(state: State<'_, AppState>, id: String, history: bool) -> R<ApiKey> {
    state.gateway.keys().reset_usage(&id, history).map_err(e)
}

/// Statistics for one key, or for all keys together when `id` is null.
#[tauri::command(async)]
fn api_stats(state: State<'_, AppState>, id: Option<String>, days: u32) -> R<KeyStats> {
    state.gateway.keys().stats(id.as_deref(), days.clamp(1, 366) as usize).map_err(e)
}

// ---- chat ----------------------------------------------------------------

#[derive(Serialize)]
struct ChatReply {
    content: String,
    reasoning: String,
    stats: ChatStats,
    cancelled: bool,
}

#[tauri::command]
async fn chat_send(
    state: State<'_, AppState>,
    messages: Vec<Value>,
    sampling: Sampling,
    model_path: Option<String>,
    on_event: Channel<ChatEvent>,
) -> R<ChatReply> {
    // An extra model when the conversation uses one that is loaded next to
    // the main model; otherwise the main model.
    let mgr = model_path
        .as_deref()
        .and_then(|p| state.pool.get(p))
        .filter(|m| m.state().phase == "ready")
        .unwrap_or_else(|| state.server.clone());
    let info = mgr.info().filter(|i| i.status == "ready").ok_or("no model is loaded")?;
    let cancel = Arc::new(Notify::new());
    let token = state.chat_cancel.add(cancel.clone());
    let key = mgr.api_key();
    let res = chat::stream_chat(mgr.http(), &info.base_url, key.as_deref(), &messages, &sampling, cancel, |ev| {
        let _ = on_event.send(ev);
    })
    .await;
    state.chat_cancel.remove(token);
    let out = res.map_err(e)?;
    Ok(ChatReply {
        content: out.content,
        reasoning: out.reasoning,
        stats: out.stats,
        cancelled: out.cancelled,
    })
}

#[tauri::command]
fn chat_cancel(state: State<'_, AppState>) {
    state.chat_cancel.cancel_all();
}

#[tauri::command]
fn conv_list(state: State<'_, AppState>) -> R<Vec<Conversation>> {
    state.db.conversations().map_err(e)
}

#[tauri::command]
fn conv_create(state: State<'_, AppState>, title: String, model_path: Option<String>, system_prompt: String) -> R<Conversation> {
    state.db.create_conversation(&title, model_path.as_deref(), &system_prompt).map_err(e)
}

#[tauri::command]
fn conv_update(
    state: State<'_, AppState>,
    id: String,
    title: Option<String>,
    system_prompt: Option<String>,
    model_path: Option<String>,
) -> R<()> {
    state
        .db
        .update_conversation(&id, title.as_deref(), system_prompt.as_deref(), model_path.as_deref())
        .map_err(e)
}

#[tauri::command]
fn conv_delete(state: State<'_, AppState>, id: String) -> R<()> {
    state.db.delete_conversation(&id).map_err(e)
}

#[tauri::command]
fn conv_messages(state: State<'_, AppState>, id: String) -> R<Vec<Message>> {
    state.db.messages(&id).map_err(e)
}

#[tauri::command]
fn msg_add(
    state: State<'_, AppState>,
    conv_id: String,
    role: String,
    content: String,
    reasoning: String,
    attachments: Value,
    stats: Option<Value>,
) -> R<Message> {
    if !matches!(role.as_str(), "user" | "assistant" | "system") {
        return Err("invalid role".into());
    }
    state
        .db
        .add_message(&conv_id, &role, &content, &reasoning, &attachments, stats.as_ref())
        .map_err(e)
}

#[tauri::command]
fn msg_truncate(state: State<'_, AppState>, conv_id: String, from_seq: i64, inclusive: bool) -> R<()> {
    state.db.truncate_messages(&conv_id, from_seq, inclusive).map_err(e)
}

// ---- benchmark -----------------------------------------------------------

#[derive(Clone, Serialize)]
struct BenchProgress {
    run: u32,
    total: u32,
    stats: ChatStats,
}

#[tauri::command]
async fn bench_run(state: State<'_, AppState>, config: BenchConfig, on_progress: Channel<BenchProgress>) -> R<BenchmarkRow> {
    let info = state.server.info().filter(|i| i.status == "ready").ok_or("no model is loaded")?;
    if config.runs == 0 || config.runs > 50 || config.max_tokens < 1 || config.max_tokens > 8192 {
        return Err("runs must be 1-50 and max tokens 1-8192".into());
    }
    let cancel = Arc::new(Notify::new());
    *state.bench_cancel.lock().unwrap() = Some(cancel.clone());
    let key = state.server.api_key();
    let res = bench::run(state.server.http(), &info, key.as_deref(), &config, cancel, |run, total, stats| {
        let _ = on_progress.send(BenchProgress { run, total, stats: stats.clone() });
    })
    .await;
    *state.bench_cancel.lock().unwrap() = None;
    let result: BenchResult = res.map_err(e)?;
    if result.runs.is_empty() {
        return Err("benchmark was cancelled before any run finished".into());
    }
    let mut value = serde_json::to_value(&result).map_err(e)?;
    value["llama_log"] = json!(state.server.log_lines());
    let id = state.db.add_benchmark(&result.model_path, &result.model_name, &value).map_err(e)?;
    state
        .db
        .benchmarks()
        .map_err(e)?
        .into_iter()
        .find(|b| b.id == id)
        .ok_or_else(|| "benchmark was not saved".to_string())
}

#[derive(Serialize, Clone)]
struct TuneProgress {
    done: usize,
    total: usize,
    trial: runllama_core::autotune::TuneTrial,
}

/// AutoTune: loads the model with each candidate setting in the main slot and
/// measures it. The main model is unloaded first (the UI asks before calling);
/// refused while extra models hold memory, since they would skew the numbers.
#[tauri::command]
async fn autotune_run(
    state: State<'_, AppState>,
    mut params: LaunchParams,
    config: runllama_core::autotune::TuneConfig,
    on_progress: Channel<TuneProgress>,
) -> R<runllama_core::autotune::TuneResult> {
    use runllama_core::autotune;
    if !state.pool.states().is_empty() {
        return Err("autotune_pool_busy".into());
    }
    if config.max_trials == 0 || config.max_trials > 8 || config.gen_runs == 0 || config.gen_runs > 5 || config.gen_tokens < 16 || config.gen_tokens > 1024 {
        return Err("invalid autotune settings".into());
    }
    params.validate().map_err(e)?;
    let exe = runtime::server_exe(&state.db).map_err(e)?;
    state.server.stop();
    if params.vision == "auto" && params.mmproj_path.is_some() {
        let st = state.inner();
        let exe2 = exe.clone();
        params = tokio::task::block_in_place(|| resolve_vision(st, params, Some(&exe2), true));
    }
    params.api_key = None;
    params.port = 0;
    params.host = "127.0.0.1".into();
    let cores = runllama_core::autotune::physical_cores();
    let cancel = Arc::new(Notify::new());
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    *state.tune_cancel.lock().unwrap() = Some((cancel.clone(), stop.clone()));
    let res = autotune::run(&state.server, &exe, params, config, cores, cancel, stop, |done, total, t| {
        let _ = on_progress.send(TuneProgress { done, total, trial: t.clone() });
    })
    .await;
    *state.tune_cancel.lock().unwrap() = None;
    if let Ok(j) = serde_json::to_string(&res) {
        let _ = state.db.set_setting("autotune_last", &j);
    }
    Ok(res)
}

#[tauri::command]
fn autotune_cancel(state: State<'_, AppState>) {
    if let Some((c, s)) = state.tune_cancel.lock().unwrap().as_ref() {
        s.store(true, std::sync::atomic::Ordering::Relaxed);
        c.notify_one();
    }
}

#[tauri::command(async)]
fn autotune_last(state: State<'_, AppState>) -> Option<Value> {
    state.db.get_setting("autotune_last").ok().flatten().and_then(|j| serde_json::from_str(&j).ok())
}

/// Cancel handles of the requests that are running now. A list, not a single
/// slot: when the page reloads, the IPC layer can send a command that is still
/// running a second time, and both copies must be stoppable.
#[derive(Default)]
pub struct Cancels {
    next: std::sync::atomic::AtomicU64,
    list: Mutex<Vec<(u64, Arc<Notify>)>>,
}

impl Cancels {
    pub fn add(&self, n: Arc<Notify>) -> u64 {
        let id = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.list.lock().unwrap().push((id, n));
        id
    }
    pub fn remove(&self, id: u64) {
        self.list.lock().unwrap().retain(|(i, _)| *i != id);
    }
    pub fn cancel_all(&self) {
        for (_, n) in self.list.lock().unwrap().iter() {
            n.notify_one();
        }
    }
}

/// Stops everything the page was waiting for. Called when the page starts
/// loading again (a reload): the old page is gone, so nobody will read the
/// result, and an unfinished generation would make the next request wait.
/// Downloads are not stopped; they run in the background on purpose.
fn cancel_page_work(state: &AppState) {
    state.chat_cancel.cancel_all();
    state.agent_cancel.cancel_all();
    if let Some(c) = state.bench_cancel.lock().unwrap().as_ref() {
        c.notify_one();
    }
    if let Some((c, s)) = state.tune_cancel.lock().unwrap().as_ref() {
        s.store(true, std::sync::atomic::Ordering::Relaxed);
        c.notify_one();
    }
}

#[tauri::command]
fn bench_cancel(state: State<'_, AppState>) {
    if let Some(c) = state.bench_cancel.lock().unwrap().as_ref() {
        c.notify_one();
    }
}

#[tauri::command]
fn bench_list(state: State<'_, AppState>) -> R<Vec<BenchmarkRow>> {
    state.db.benchmarks().map_err(e)
}

#[tauri::command]
fn bench_delete(state: State<'_, AppState>, id: i64) -> R<()> {
    state.db.delete_benchmark(id).map_err(e)
}

#[derive(Serialize)]
struct AttachResult {
    loaded: Vec<attach::Stored>,
    refused: Vec<attach::Refused>,
}

/// Indexes a conversation's text attachments (cached by content hash) and
/// returns what to send with the latest question: nothing extra when they fit
/// in `budget` tokens, otherwise the matching parts with source labels.
#[tauri::command(async)]
async fn doc_context(state: State<'_, AppState>, docs: Vec<runllama_core::fileengine::ContextDoc>, query: String, budget: u64) -> R<runllama_core::fileengine::DocContext> {
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        let reg = runllama_core::fileengine::ParserRegistry::default();
        let dir = attach::store_dir();
        db.fe_context(&reg, "app", &docs, |id| attach::original(&dir, id), &query, budget.clamp(256, 1 << 22))
    })
    .await
    .map_err(e)?
    .map_err(e)
}

/// Reads files picked or dropped in Chat into the attachment store. The
/// content decides the type, not the extension. Nothing in a file is executed.
#[tauri::command(async)]
async fn attachments_read(paths: Vec<String>) -> R<AttachResult> {
    tokio::task::spawn_blocking(move || {
        let dir = attach::store_dir();
        let mut out = AttachResult { loaded: vec![], refused: vec![] };
        for p in paths {
            match attach::store_path(&dir, Path::new(&p)) {
                Ok(l) => out.loaded.push(l),
                Err(r) => out.refused.push(r),
            }
        }
        out
    })
    .await
    .map_err(e)
}

/// Same as `attachments_read` for content without a path (pasted from the
/// clipboard). The body is the raw file; the `x-name` header carries the
/// URI-encoded file name.
#[tauri::command(async)]
async fn attachment_bytes(request: tauri::ipc::Request<'_>) -> R<AttachResult> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err("expected raw bytes".into());
    };
    let name = request
        .headers()
        .get("x-name")
        .and_then(|v| v.to_str().ok())
        .map(percent_decode)
        .unwrap_or_else(|| "clipboard".into());
    let bytes = bytes.clone();
    tokio::task::spawn_blocking(move || match attach::store_bytes(&attach::store_dir(), &name, &bytes) {
        Ok(l) => AttachResult { loaded: vec![l], refused: vec![] },
        Err(r) => AttachResult { loaded: vec![], refused: vec![r] },
    })
    .await
    .map_err(e)
}

/// Converted content of a stored attachment (image `data:` URL or text), read
/// only when a message is sent or previewed.
#[tauri::command(async)]
fn attachment_payload(id: String) -> R<String> {
    attach::payload(&attach::store_dir(), &id).map_err(e)
}

/// Original bytes of a stored attachment, returned as a binary IPC response.
#[tauri::command(async)]
fn attachment_original(id: String) -> R<tauri::ipc::Response> {
    attach::original(&attach::store_dir(), &id).map(tauri::ipc::Response::new).map_err(e)
}

/// Writes a stored attachment (or an inline `data:` URL from older messages)
/// to a path the user chose in the save dialog.
#[tauri::command(async)]
fn attachment_save(id: Option<String>, data_url: Option<String>, dest: String) -> R<()> {
    let bytes = match (id, data_url) {
        (Some(id), _) => attach::original(&attach::store_dir(), &id).map_err(e)?,
        (None, Some(d)) => decode_data_url(&d)?,
        _ => return Err("nothing to save".into()),
    };
    std::fs::write(&dest, bytes).map_err(e)
}

fn decode_data_url(d: &str) -> R<Vec<u8>> {
    use base64::Engine;
    let (head, b64) = d.split_once(',').ok_or("not a data URL")?;
    if !head.starts_with("data:") || !head.ends_with(";base64") {
        return Err("not a base64 data URL".into());
    }
    base64::engine::general_purpose::STANDARD.decode(b64).map_err(e)
}

#[tauri::command]
fn clipboard_read_text(app: tauri::AppHandle) -> R<String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    app.clipboard().read_text().map_err(e)
}

#[tauri::command]
fn clipboard_write_text(app: tauri::AppHandle, text: String) -> R<()> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    app.clipboard().write_text(text).map_err(e)
}

/// Puts an image on the clipboard: a stored attachment, or an inline `data:` URL.
#[tauri::command(async)]
fn clipboard_write_image(app: tauri::AppHandle, id: Option<String>, data_url: Option<String>) -> R<()> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    let url = match (id, data_url) {
        (Some(id), _) => attach::payload(&attach::store_dir(), &id).map_err(e)?,
        (None, Some(d)) => d,
        _ => return Err("no image".into()),
    };
    let png = decode_data_url(&url)?;
    let img = tauri::image::Image::from_bytes(&png).map_err(e)?;
    app.clipboard().write_image(&img).map_err(e)
}

/// Shows a model file in the system file manager. Only files RunLlama indexed.
#[tauri::command]
fn reveal_path(app: tauri::AppHandle, state: State<'_, AppState>, path: String) -> R<()> {
    use tauri_plugin_opener::OpenerExt;
    let known = state.db.models().map_err(e)?.iter().any(|m| m.path == path);
    if !known || !Path::new(&path).exists() {
        return Err("not an indexed model file".into());
    }
    app.opener().reveal_item_in_dir(&path).map_err(e)
}

/// Opens an http(s) link from a chat message in the default browser, after
/// the user confirmed it in RunLlama's own dialog.
#[tauri::command]
fn open_external(app: tauri::AppHandle, url: String) -> R<()> {
    use tauri_plugin_opener::OpenerExt;
    let ok = url.starts_with("https://") || url.starts_with("http://");
    if !ok || url.chars().any(|c| c.is_control() || c == ' ') {
        return Err("only http and https links can be opened".into());
    }
    app.opener().open_url(url, None::<&str>).map_err(e)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() && s.is_char_boundary(i + 3) {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Export formats: `json` (full result), `csv` (one row per run), `log` (raw llama.cpp log).
#[tauri::command]
fn bench_export(state: State<'_, AppState>, id: i64, format: String, path: String) -> R<()> {
    let row = state
        .db
        .benchmarks()
        .map_err(e)?
        .into_iter()
        .find(|b| b.id == id)
        .ok_or("unknown benchmark")?;
    let text = match format.as_str() {
        "json" => {
            let mut v = row.result.clone();
            if let Some(o) = v.as_object_mut() {
                o.remove("llama_log");
            }
            serde_json::to_string_pretty(&v).map_err(e)?
        }
        "csv" => {
            let r: BenchResult = serde_json::from_value(row.result.clone()).map_err(e)?;
            bench::to_csv(&r)
        }
        "log" => row
            .result
            .get("llama_log")
            .and_then(|l| l.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join("\n"))
            .unwrap_or_default(),
        _ => return Err("unknown format".into()),
    };
    std::fs::write(&path, text).map_err(e)
}

// ---- Hugging Face ----------------------------------------------------------

const KEYRING_SERVICE: &str = "RunLlama";
const KEYRING_HF: &str = "huggingface-token";

/// The token lives in the OS credential store (Windows Credential Manager),
/// never in the database, the log or the UI after it was entered.
fn hf_token_load() -> Option<String> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_HF).ok()?.get_password().ok().filter(|t| !t.is_empty())
}

#[tauri::command]
async fn hub_token_set(state: State<'_, AppState>, token: Option<String>) -> R<bool> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_HF).map_err(e)?;
    match token.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) {
        Some(t) => {
            if !t.starts_with("hf_") || t.len() > 200 || !t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Err("hub_token_format".into());
            }
            entry.set_password(&t).map_err(e)?;
            state.hub.set_token(Some(t));
        }
        None => {
            let _ = entry.delete_credential();
            state.hub.set_token(None);
        }
    }
    Ok(state.hub.token().is_some())
}

#[tauri::command]
async fn hub_search(state: State<'_, AppState>, query: String, sort: String, limit: u32) -> R<Vec<hub::RepoSummary>> {
    hub::search(&state.web, &query, &sort, limit, state.hub.token().as_deref()).await.map_err(e)
}

#[tauri::command]
async fn hub_repo(state: State<'_, AppState>, id: String) -> R<hub::RepoDetail> {
    hub::repo(&state.web, &id, "main", state.hub.token().as_deref()).await.map_err(e)
}

/// Makes a finished download show up in the model library: registers the
/// download folder once, then indexes the repository folder.
fn index_download(db: &Db, t: &hub::DlTask) {
    let root = download_root(db);
    let dirs = db.model_dirs().unwrap_or_default();
    if !dirs.iter().any(|d| root.starts_with(d)) {
        let _ = db.add_model_dir(&root.to_string_lossy());
    }
    if let Some(dir) = Path::new(&t.dest).parent() {
        let _ = models::refresh_folder(db, dir);
    }
}

fn download_root(db: &Db) -> PathBuf {
    db.get_setting("download_dir")
        .ok()
        .flatten()
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| paths::data_dir().join("models"))
}

#[derive(Serialize)]
struct HubSettings {
    download_dir: String,
    free_bytes: Option<u64>,
    config: hub::DlConfig,
    has_token: bool,
}

fn hub_settings_now(state: &AppState) -> HubSettings {
    let dir = download_root(&state.db);
    HubSettings {
        free_bytes: hub::available_space(&dir),
        download_dir: dir.to_string_lossy().into_owned(),
        config: state.hub.config(),
        has_token: state.hub.token().is_some(),
    }
}

#[tauri::command]
async fn hub_settings(state: State<'_, AppState>) -> R<HubSettings> {
    Ok(hub_settings_now(&state))
}

#[tauri::command]
async fn hub_settings_set(state: State<'_, AppState>, download_dir: Option<String>, config: Option<hub::DlConfig>) -> R<HubSettings> {
    if let Some(d) = download_dir {
        let p = PathBuf::from(&d);
        if !p.is_absolute() {
            return Err("download folder must be an absolute path".into());
        }
        std::fs::create_dir_all(&p).map_err(e)?;
        state.db.set_setting("download_dir", &d).map_err(e)?;
    }
    if let Some(c) = config {
        state.hub.set_config(c);
    }
    Ok(hub_settings_now(&state))
}

#[tauri::command]
async fn hub_enqueue(state: State<'_, AppState>, repo: String, files: Vec<hub::RepoFile>, force: bool) -> R<hub::EnqueueReport> {
    let library: Vec<(String, u64)> = models::list(&state.db).map_err(e)?.into_iter().map(|m| (m.path, m.size_bytes)).collect();
    let root = download_root(&state.db);
    state.hub.enqueue(&repo, "main", &files, &root, &library, force).map_err(e)
}

#[tauri::command]
async fn hub_downloads(state: State<'_, AppState>) -> R<Vec<hub::DlTask>> {
    Ok(state.hub.list())
}

#[tauri::command]
async fn hub_action(state: State<'_, AppState>, id: String, action: String) -> R<()> {
    match action.as_str() {
        "pause" => state.hub.pause(&id),
        "resume" => state.hub.resume(&id),
        "cancel" => state.hub.cancel(&id),
        "remove" => {
            state.hub.remove(&id);
        }
        _ => return Err("unknown action".into()),
    }
    Ok(())
}

/// Shows a finished download in the file manager.
#[tauri::command]
async fn hub_reveal(app: tauri::AppHandle, state: State<'_, AppState>, id: String) -> R<()> {
    use tauri_plugin_opener::OpenerExt;
    let t = state.hub.list().into_iter().find(|t| t.id == id && t.state == "done").ok_or("not a finished download")?;
    app.opener().reveal_item_in_dir(&t.dest).map_err(e)
}

#[tauri::command]
fn save_text_file(path: String, content: String) -> R<()> {
    std::fs::write(&path, content).map_err(e)
}

pub fn run() {
    // Finishes a storage move requested last session before anything opens files.
    let (db, _moved) = runllama_core::storage::open_database().expect("cannot open the RunLlama database");

    let db = Arc::new(db);
    let web = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(20))
        .read_timeout(std::time::Duration::from_secs(60))
        .build()
        .expect("HTTP client");
    let downloader = hub::Downloader::new(db.clone(), web.clone());
    downloader.set_token(hf_token_load());
    let server = ModelManager::new();
    let pool = ModelPool::new();
    let keys = gateway::keys::KeyStore::open(db.clone()).expect("cannot read the API keys");
    let gateway = Gateway::new(keys, gateway_resolver(server.clone(), pool.clone()));
    let state = AppState {
        db,
        hub: downloader,
        web,
        server,
        pool,
        gateway,
        monitor: Mutex::new(None),
        chat_cancel: Cancels::default(),
        bench_cancel: Mutex::new(None),
        tune_cancel: Mutex::new(None),
        agent_cancel: Cancels::default(),
        mcp: Default::default(),
        vision_cache: Mutex::new(Default::default()),
    };

    let app = tauri::Builder::default()
        // One window, one model runtime: a second launch focuses the first
        // instead of starting another process that would fight over the model.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(w) = app.webview_windows().values().next() {
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_opener::init())
        .manage(state)
        .on_page_load(|webview, payload| {
            if payload.event() == tauri::webview::PageLoadEvent::Started {
                cancel_page_work(&webview.state::<AppState>());
            }
        })
        .setup(|app| {
            let window_config = app
                .config()
                .app
                .windows
                .first()
                .cloned()
                .ok_or("missing window configuration")?;
            // The window is an application, not a browser: no browser shortcuts
            // (print, find, reload, view source, DevTools), no autofill, no
            // downloads UI, and no navigation away from the app's own pages
            // (which would also show the browser's error page when offline).
            // Editing keys (copy, paste, cut, undo, select all) and IME input
            // are not affected by these settings.
            #[allow(unused_mut)]
            let mut builder = tauri::WebviewWindowBuilder::from_config(app.handle(), &window_config)?
                .browser_accelerator_keys(false)
                .zoom_hotkeys_enabled(false)
                .general_autofill_enabled(false)
                .on_navigation(|url| is_app_url(url))
                .on_download(|_, _| false);
            #[cfg(all(feature = "automation", windows))]
            if let Ok(port) = std::env::var("RUNLLAMA_CDP_PORT") {
                if port.parse::<u16>().is_ok() {
                    builder = builder.additional_browser_args(&format!(
                        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --remote-debugging-port={port} --remote-allow-origins=*"
                    ));
                }
            }
            builder.build()?;

            // A llama-server left behind by a crashed session would keep VRAM allocated.
            // This runs after the single-instance check, so it can never hit a live session.
            // Done on a thread so the window is not held up; it only ever
            // touches the recorded pid, and only if it is still llama-server.
            if let Ok(text) = std::fs::read_to_string(pid_file()) {
                let _ = std::fs::remove_file(pid_file());
                if let Some(pid) = serde_json::from_str::<Value>(&text).ok().and_then(|v| v["pid"].as_u64()) {
                    std::thread::spawn(move || {
                        Monitor::new().kill_if_named(pid as u32, "llama-server");
                    });
                }
            }

            // Stored attachment files that no message refers to any more
            // (deleted conversations, attachments removed before sending).
            let h = app.handle().clone();
            std::thread::spawn(move || {
                if let Ok(ids) = h.state::<AppState>().db.attachment_ids() {
                    attach::collect_garbage(&attach::store_dir(), &ids, Duration::from_secs(24 * 3600));
                }
            });

            let server = app.state::<AppState>().server.clone();

            // The API server, if the user chose to start it with RunLlama.
            {
                let st = app.state::<AppState>();
                let cfg = gateway_config(&st.db);
                if cfg.autostart {
                    let gw = st.gateway.clone();
                    tauri::async_runtime::spawn(async move {
                        if let Err(err) = gw.start(&cfg) {
                            eprintln!("[RunLlama] API server did not start: {err}");
                        }
                    });
                }
            }

            // Download progress to the UI; finished files go into the model library.
            {
                let st = app.state::<AppState>();
                let handle = app.handle().clone();
                st.hub.set_sink(move |tasks| {
                    let _ = handle.emit("hub-downloads", tasks);
                });
                let db = st.db.clone();
                st.hub.set_on_done(move |t| index_download(&db, t));
            }

            {
                let handle = app.handle().clone();
                app.state::<AppState>().pool.set_sink(move |list| {
                    let _ = handle.emit("pool-state", list);
                });
            }

            // Model state changes are pushed to the UI, and the pid of the
            // running server is recorded so a crashed session can be cleaned up.
            let handle = app.handle().clone();
            server.set_state_sink(move |st| {
                match &st.info {
                    Some(i) => {
                        let _ = std::fs::write(pid_file(), json!({ "pid": i.pid }).to_string());
                    }
                    None => {
                        let _ = std::fs::remove_file(pid_file());
                    }
                }
                let _ = handle.emit("model-state", st);
            });

            // llama.cpp prints bursts of several hundred lines while loading.
            // They are forwarded in batches so the UI thread is not woken per line.
            let pending: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
            let sink_buf = pending.clone();
            server.set_log_sink(move |line| sink_buf.lock().unwrap().push(line.to_string()));
            let handle = app.handle().clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(Duration::from_millis(120));
                let batch = std::mem::take(&mut *pending.lock().unwrap());
                if !batch.is_empty() {
                    let _ = handle.emit("llama-log", batch);
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            hub_token_set,
            hub_search,
            hub_repo,
            hub_settings,
            hub_settings_set,
            hub_enqueue,
            hub_downloads,
            hub_action,
            hub_reveal,
            settings_all,
            settings_set,
            hw_snapshot,
            discovery,
            backend_probe,
            active_server_exe,
            models_list,
            models_scan,
            model_dirs,
            model_dir_add,
            model_dir_remove,
            model_import,
            model_delete,
            advise,
            profile_get,
            profile_save,
            command_preview,
            server_start,
            server_stop,
            storage_info,
            storage_move,
            storage_cancel_move,
            app_restart,
            cleanup_scan,
            cleanup_remove,
            pool_budget,
            pool_load,
            pool_stop,
            pool_list,
            model_state,
            server_info,
            server_log,
            server_api_key,
            api_overview,
            api_config_set,
            api_server_start,
            api_server_stop,
            api_server_restart,
            api_keys_list,
            api_key_create,
            api_key_update,
            api_key_reset,
            api_key_set_enabled,
            api_key_revoke,
            api_key_delete,
            api_key_reset_usage,
            api_stats,
            chat_send,
            chat_cancel,
            conv_list,
            conv_create,
            conv_update,
            conv_delete,
            conv_messages,
            msg_add,
            msg_truncate,
            bench_run,
            bench_cancel,
            autotune_run,
            autotune_cancel,
            autotune_last,
            bench_list,
            bench_delete,
            bench_export,
            save_text_file,
            attachments_read,
            doc_context,
            agent_cmds::agent_run,
            agent_cmds::agent_cancel,
            agent_cmds::mcp_servers,
            agent_cmds::mcp_save,
            agent_cmds::mcp_remove,
            agent_cmds::mcp_set_allowed,
            agent_cmds::mcp_tools,
            agent_cmds::mcp_stop,
            attachment_bytes,
            attachment_payload,
            attachment_original,
            attachment_save,
            clipboard_read_text,
            clipboard_write_text,
            clipboard_write_image,
            reveal_path,
            open_external,
        ])
        .build(tauri::generate_context!())
        .expect("error while building RunLlama");

    app.run(|handle, event| {
        if let RunEvent::Exit = event {
            handle.state::<AppState>().pool.stop_all();
            handle.state::<AppState>().server.stop();
            // Dropping the clients kills the MCP server processes (kill_on_drop).
            if let Ok(mut m) = handle.state::<AppState>().mcp.try_lock() {
                m.clear();
            }
            let _ = std::fs::remove_file(pid_file());
        }
    });
}
