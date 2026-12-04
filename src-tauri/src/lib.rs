//! Tauri command layer. Thin wrappers over runllama-core: no model, process
//! or hardware logic lives here.

use runllama_core::backends::{self, Discovery, LlamaProbe};
use runllama_core::bench::{self, BenchConfig, BenchResult};
use runllama_core::chat::{self, ChatEvent, ChatStats, Sampling};
use runllama_core::db::{BenchmarkRow, Conversation, Db, Message, ModelRow};
use runllama_core::hardware::{Monitor, Snapshot};
use runllama_core::models::{self, ScanReport};
use runllama_core::server::{self, LaunchFailure, LaunchParams, LoadOptions, ModelManager, ModelState, ServerInfo};
use runllama_core::{advisor, paths, runtime};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::ipc::Channel;
use tauri::{Emitter, Manager, RunEvent, State};
use tokio::sync::Notify;

struct AppState {
    db: Db,
    /// The only owner of the llama-server process; every page reads its state.
    server: ModelManager,
    /// Created on first use (NVML and PDH setup), off the startup path.
    monitor: Mutex<Option<Monitor>>,
    chat_cancel: Mutex<Option<Arc<Notify>>>,
    bench_cancel: Mutex<Option<Arc<Notify>>>,
}

type R<T> = Result<T, String>;

fn e<E: std::fmt::Display>(err: E) -> String {
    err.to_string()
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
    models::delete(&state.db, &path, delete_file).map_err(e)
}

#[tauri::command(async)]
fn advise(state: State<'_, AppState>, model_path: String, ctx: u32, kv_type: String) -> R<advisor::Advice> {
    let all = models::list(&state.db).map_err(e)?;
    let model = all.iter().find(|m| m.path == model_path).ok_or("unknown model")?;
    let mmproj = model
        .mmproj_path
        .as_ref()
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .unwrap_or(0);
    let running_pid = state.server.info().map(|i| i.pid);
    let snap = state.monitor.lock().unwrap().get_or_insert_with(Monitor::new).snapshot(running_pid);
    let (mut free, total) = snap
        .primary_gpu()
        .map(|g| match (g.driver_total, g.driver_used) {
            // Prefer the driver's own accounting: it is what llama.cpp will see.
            (Some(total), Some(used)) => (total.saturating_sub(used), total),
            _ => (g.dedicated_total.saturating_sub(g.dedicated_used.unwrap_or(0)), g.dedicated_total),
        })
        .unwrap_or((0, 0));
    // Memory held by the currently loaded model is released before the next load.
    if let Some(p) = &snap.process {
        free = (free + p.gpu_dedicated.unwrap_or(0)).min(total);
    }
    let ram = snap.ram_available + snap.process.as_ref().map(|p| p.rss).unwrap_or(0);
    Ok(advisor::advise(model, mmproj, ctx, &kv_type, free, total, ram))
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
    state.server.request_load(&exe, params, opts)?;
    Ok(state.server.state())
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
    on_event: Channel<ChatEvent>,
) -> R<ChatReply> {
    let info = state.server.info().filter(|i| i.status == "ready").ok_or("no model is loaded")?;
    let cancel = Arc::new(Notify::new());
    *state.chat_cancel.lock().unwrap() = Some(cancel.clone());
    let key = state.server.api_key();
    let res = chat::stream_chat(state.server.http(), &info.base_url, key.as_deref(), &messages, &sampling, cancel, |ev| {
        let _ = on_event.send(ev);
    })
    .await;
    *state.chat_cancel.lock().unwrap() = None;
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
    if let Some(c) = state.chat_cancel.lock().unwrap().as_ref() {
        c.notify_one();
    }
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
    loaded: Vec<runllama_core::attach::Loaded>,
    refused: Vec<runllama_core::attach::Refused>,
}

/// Reads files picked or dropped in Chat. Content decides the type, not the extension.
#[tauri::command(async)]
async fn attachments_read(paths: Vec<String>) -> R<AttachResult> {
    tokio::task::spawn_blocking(move || {
        let mut out = AttachResult { loaded: vec![], refused: vec![] };
        for p in paths {
            match runllama_core::attach::load_path(Path::new(&p)) {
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
    tokio::task::spawn_blocking(move || match runllama_core::attach::load_bytes(&name, &bytes) {
        Ok(l) => AttachResult { loaded: vec![l], refused: vec![] },
        Err(r) => AttachResult { loaded: vec![], refused: vec![r] },
    })
    .await
    .map_err(e)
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

#[tauri::command]
fn save_text_file(path: String, content: String) -> R<()> {
    std::fs::write(&path, content).map_err(e)
}

pub fn run() {
    let db = Db::open_default().expect("cannot open the RunLlama database");

    let state = AppState {
        db,
        server: ModelManager::new(),
        monitor: Mutex::new(None),
        chat_cancel: Mutex::new(None),
        bench_cancel: Mutex::new(None),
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
        .manage(state)
        .setup(|app| {
            let window_config = app
                .config()
                .app
                .windows
                .first()
                .cloned()
                .ok_or("missing window configuration")?;
            #[allow(unused_mut)]
            let mut builder = tauri::WebviewWindowBuilder::from_config(app.handle(), &window_config)?;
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

            let server = app.state::<AppState>().server.clone();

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
            model_state,
            server_info,
            server_log,
            server_api_key,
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
            bench_list,
            bench_delete,
            bench_export,
            save_text_file,
            attachments_read,
            attachment_bytes,
        ])
        .build(tauri::generate_context!())
        .expect("error while building RunLlama");

    app.run(|handle, event| {
        if let RunEvent::Exit = event {
            handle.state::<AppState>().server.stop();
            let _ = std::fs::remove_file(pid_file());
        }
    });
}
