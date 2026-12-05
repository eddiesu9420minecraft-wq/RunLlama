//! Loaded models: run, load, unload, ps, serve, stop and the hidden
//! background host that keeps a `load`ed model running after the CLI exits.
//!
//! Every RunLlama process records its loaded models in the shared instance
//! registry (`runllama_core::instances`). Before loading anything, the CLI
//! looks there and uses an instance that the desktop app or another CLI
//! already has, so a model is never loaded twice.

use crate::opts::{self, LaunchOpts, SamplingOpts};
use crate::out::{self, note, AnyResult};
use runllama_core::chat::{self, ChatEvent};
use runllama_core::db::Db;
use runllama_core::instances::{self, Instance};
use runllama_core::server::{LaunchParams, ServerInfo, ServerManager};
use runllama_core::{models, paths, runtime};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

pub const LOAD_TIMEOUT: Duration = Duration::from_secs(900);

pub fn ensure_models(db: &Db) -> AnyResult<()> {
    if db.model_dirs()?.is_empty() {
        note!("No model folders registered yet - searching this machine for GGUF models...");
        let d = runtime::refresh_discovery(db)?;
        note!("Found {} model folder(s).", d.gguf_dirs.len());
    }
    models::scan(db)?;
    Ok(())
}

fn owner_label(i: &Instance) -> String {
    let who = match i.owner.kind.as_str() {
        "gui" => "desktop app",
        "cli" => "CLI",
        _ => "other",
    };
    format!("{who} (pid {})", i.owner.pid)
}

fn print_failure(f: &runllama_core::server::LaunchFailure) {
    eprintln!("\nFailed to load the model ({}): {}", f.kind, f.message);
    if !f.command_line.is_empty() {
        eprintln!("Command: {}", out::redact(&f.command_line, &[]));
    }
    if !f.log_tail.is_empty() {
        eprintln!("--- last llama.cpp log lines ---");
        for l in f.log_tail.iter().rev().take(25).rev() {
            eprintln!("{}", out::redact(l, &[]));
        }
    }
    if f.kind == "oom" {
        eprintln!("\nOut of memory. Options: --ngl <smaller number>, --ctx <smaller>, --kv q8_0, or --device cpu.");
    }
}

/// Loads a model in this process and waits until it is ready.
pub async fn launch(db: &Db, mgr: &ServerManager, params: LaunchParams) -> AnyResult<ServerInfo> {
    let exe = runtime::server_exe(db)?;
    note!("Loading {} ...", params.model_path);
    match mgr.start(&exe, params, LOAD_TIMEOUT).await {
        Ok(info) => {
            note!(
                "Ready in {:.1}s  |  ctx {}  |  GPU layers {}  |  {}",
                info.load_ms.unwrap_or(0) as f64 / 1000.0,
                info.n_ctx.map(|c| c.to_string()).unwrap_or_else(|| "?".into()),
                info.offloaded_layers.clone().unwrap_or_else(|| "?".into()),
                info.base_url
            );
            Ok(info)
        }
        Err(f) => {
            print_failure(&f);
            Err(format!("model load failed ({})", f.kind).into())
        }
    }
}

// ---- background host ---------------------------------------------------------

/// What `runllama load` / `serve --detach` hands to the background host.
#[derive(Serialize, Deserialize)]
struct HostSpec {
    params: LaunchParams,
}

pub fn is_loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

fn new_api_key() -> String {
    format!("rl-{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

/// Starts `runllama __host` detached from this console. It loads the model
/// and keeps it loaded until it is unloaded (or the machine restarts).
/// Returns once the instance is ready.
pub async fn spawn_host(params: LaunchParams, api_key: String) -> AnyResult<Instance> {
    let data = paths::ensure_data_dir()?;
    let hosts = data.join("instances");
    let logs = data.join("logs");
    std::fs::create_dir_all(&hosts)?;
    std::fs::create_dir_all(&logs)?;
    let tag = uuid::Uuid::new_v4().simple().to_string();
    let spec_path = hosts.join(format!("host-{tag}.spec"));
    std::fs::write(&spec_path, serde_json::to_string(&HostSpec { params: LaunchParams { api_key: None, ..params.clone() } })?)?;
    let stem = std::path::Path::new(&params.model_path).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let safe: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' { c } else { '_' }).take(60).collect();
    let log_path = logs.join(format!("host-{safe}-{tag}.log"));
    let log = std::fs::File::create(&log_path)?;
    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("__host")
        .arg(&spec_path)
        .env("RUNLLAMA_DATA_DIR", &data)
        .env("RUNLLAMA_HOST_KEY", &api_key)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    let mut child = spawn_detached(&mut cmd)?;
    note!("Loading {} in the background (log: {}) ...", params.model_path, log_path.display());
    let started = Instant::now();
    let ctrlc = tokio::signal::ctrl_c();
    tokio::pin!(ctrlc);
    loop {
        if let Some(i) = instances::list().into_iter().find(|i| i.owner.pid == child.id()) {
            let _ = std::fs::remove_file(&spec_path);
            return Ok(i);
        }
        if let Some(status) = child.try_wait()? {
            let _ = std::fs::remove_file(&spec_path);
            let text = std::fs::read_to_string(&log_path).unwrap_or_default();
            let tail: Vec<&str> = text.lines().rev().take(25).collect();
            for l in tail.into_iter().rev() {
                eprintln!("{}", out::redact(l, &[&api_key]));
            }
            return Err(format!("the model did not load (background host exited with {status})").into());
        }
        if started.elapsed() > LOAD_TIMEOUT + Duration::from_secs(10) {
            let _ = child.kill();
            return Err("timed out waiting for the model to load".into());
        }
        tokio::select! {
            _ = &mut ctrlc => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&spec_path);
                return Err("cancelled".into());
            }
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
    }
}

#[cfg(windows)]
fn spawn_detached(cmd: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    // Break away from the console's job (if any) so closing the terminal does
    // not end the model; fall back when the job does not allow it.
    // Our own stdin/stdout/stderr may be pipes of the caller (`| tail`, a
    // script's capture). Windows passes every inheritable handle to the child,
    // which would keep those pipes open for as long as the model stays loaded,
    // so the caller would never see end-of-file. Stop them from being inherited.
    unsafe {
        use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
        use windows_sys::Win32::System::Console::{GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE};
        for h in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let handle = GetStdHandle(h);
            if !handle.is_null() {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
    }
    cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB);
    match cmd.spawn() {
        Ok(c) => Ok(c),
        Err(_) => {
            cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
            cmd.spawn()
        }
    }
}

#[cfg(unix)]
fn spawn_detached(cmd: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    use std::os::unix::process::CommandExt;
    // Own process group: Ctrl+C or closing the terminal does not reach it.
    cmd.process_group(0);
    cmd.spawn()
}

/// `runllama __host <spec>`: the background process behind `load`. Not for
/// direct use. Runs without a console window and logs to the file it was given.
pub async fn cmd_host(db: &Db, spec_path: PathBuf) -> AnyResult<()> {
    let spec: HostSpec = serde_json::from_str(&std::fs::read_to_string(&spec_path)?)?;
    let key = std::env::var("RUNLLAMA_HOST_KEY").ok().filter(|k| !k.is_empty());
    std::env::remove_var("RUNLLAMA_HOST_KEY");
    let mut params = spec.params;
    params.api_key = key.clone();
    let mgr = ServerManager::new();
    let secret = key.clone().unwrap_or_default();
    mgr.set_log_sink(move |l| eprintln!("{}", out::redact(l, &[&secret])));
    eprintln!("[runllama host {}] loading {}", std::process::id(), params.model_path);
    let info = launch(db, &mgr, params).await?;
    eprintln!("[runllama host {}] ready at {}", std::process::id(), info.base_url);
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = tokio::time::sleep(Duration::from_millis(500)) => {
                if mgr.state().phase != "ready" {
                    eprintln!("[runllama host {}] llama-server stopped; exiting", std::process::id());
                    break;
                }
            }
        }
    }
    mgr.stop();
    Ok(())
}

// ---- finding instances -------------------------------------------------------

/// Instances matching `target`: a llama-server pid, a model path, or a
/// case-insensitive part of the model name.
pub fn match_instances(all: &[Instance], target: &str) -> Vec<Instance> {
    if let Ok(pid) = target.parse::<u32>() {
        if let Some(i) = all.iter().find(|i| i.pid == pid) {
            return vec![i.clone()];
        }
    }
    let t = target.to_lowercase();
    let exact: Vec<Instance> = all
        .iter()
        .filter(|i| i.model_path.eq_ignore_ascii_case(target) || i.model_name.to_lowercase() == t || i.model_name.to_lowercase() == t.trim_end_matches(".gguf"))
        .cloned()
        .collect();
    if !exact.is_empty() {
        return exact;
    }
    all.iter().filter(|i| i.model_name.to_lowercase().contains(&t) || i.model_path.to_lowercase().contains(&t)).cloned().collect()
}

// ---- ps / load / unload / stop -----------------------------------------------

pub fn cmd_ps() -> AnyResult<()> {
    let all = instances::list();
    if out::json() {
        return out::print_json(&all);
    }
    if all.is_empty() {
        println!("No models are loaded.");
        return Ok(());
    }
    println!("{:<40} {:<22} {:>7} {:<24} {:>7} {:>9}  {}", "MODEL", "OWNER", "PID", "URL", "CTX", "GPU", "SINCE");
    for i in &all {
        println!(
            "{:<40} {:<22} {:>7} {:<24} {:>7} {:>9}  {}",
            i.model_name,
            owner_label(i),
            i.pid,
            i.base_url,
            i.n_ctx.map(|c| c.to_string()).unwrap_or_else(|| "?".into()),
            i.offloaded_layers.clone().unwrap_or_else(|| "?".into()),
            i.started_at
        );
    }
    Ok(())
}

fn print_instance(i: &Instance, verb: &str) -> AnyResult<()> {
    if out::json() {
        return out::print_json(&json!({ "status": verb, "instance": i }));
    }
    println!("{verb}: {} at {} (llama-server pid {}, owner {})", i.model_name, i.base_url, i.pid, owner_label(i));
    Ok(())
}

pub async fn cmd_load(db: &Db, model: String, o: LaunchOpts, host: Option<String>, port: Option<u16>, api_key: Option<String>) -> AnyResult<()> {
    ensure_models(db)?;
    let m = runtime::resolve_model(db, &model)?;
    if let Some(i) = instances::find_model(&m.path) {
        note!("{} is already loaded by the {}; not loading it again.", i.model_name, owner_label(&i));
        return print_instance(&i, "already_loaded");
    }
    let exe = runtime::server_exe(db)?;
    // API clients may send images at any time; there is no reload on demand in the background.
    let mut p = opts::params_for(db, &m, &o, false, Some(&exe));
    if let Some(h) = host {
        p.host = h;
    }
    if let Some(pt) = port {
        p.port = pt;
    }
    let api_key = api_key.filter(|k| !k.is_empty());
    if !is_loopback(&p.host) && api_key.is_none() {
        return Err("listening on a non-loopback address needs an API key of at least 16 characters (set RUNLLAMA_API_KEY, or pass it with the api-key option)".into());
    }
    let key = api_key.unwrap_or_else(new_api_key);
    p.api_key = Some(key.clone());
    p.validate()?;
    let i = spawn_host(p, key).await?;
    note!(
        "Ready  |  ctx {}  |  GPU layers {}  |  {}",
        i.n_ctx.map(|c| c.to_string()).unwrap_or_else(|| "?".into()),
        i.offloaded_layers.clone().unwrap_or_else(|| "?".into()),
        i.base_url
    );
    note!("Chat with `runllama run {}`; unload with `runllama unload {}`.", i.model_name, i.model_name);
    print_instance(&i, "loaded")
}

pub fn cmd_unload(target: Option<String>, all: bool, force: bool) -> AnyResult<()> {
    let list = instances::list();
    let chosen = if all {
        list.clone()
    } else {
        let t = target.ok_or("name a model (see `runllama ps`) or pass --all")?;
        let hits = match_instances(&list, &t);
        match hits.len() {
            0 => return Err(format!("no loaded model matches '{t}' (see `runllama ps`)").into()),
            1 => hits,
            _ => return Err(format!("'{t}' matches several loaded models: {}", hits.iter().map(|i| format!("{} (pid {})", i.model_name, i.pid)).collect::<Vec<_>>().join(", ")).into()),
        }
    };
    let mut done = Vec::new();
    let mut skipped = Vec::new();
    for i in chosen {
        if i.owner.kind == "gui" && instances::process_alive(i.owner.pid) && !force {
            note!("{} is loaded by the desktop app (pid {}); unload it there, or pass --force.", i.model_name, i.owner.pid);
            skipped.push(i);
            continue;
        }
        let ok = instances::kill(i.pid);
        note!("{} {} (llama-server pid {}).", if ok { "Unloaded" } else { "Already gone:" }, i.model_name, i.pid);
        done.push(i);
    }
    if out::json() {
        out::print_json(&json!({ "unloaded": done, "skipped": skipped }))?;
    } else if done.is_empty() && skipped.is_empty() {
        println!("No models are loaded.");
    }
    if !skipped.is_empty() && done.is_empty() {
        return Err("nothing was unloaded".into());
    }
    Ok(())
}

/// Stops what the CLI started (`serve`, `load`): every instance owned by a
/// `runllama` process, or only those matching `target`.
pub fn cmd_stop(target: Option<String>) -> AnyResult<()> {
    let mine: Vec<Instance> = instances::list().into_iter().filter(|i| i.owner.kind == "cli").collect();
    let chosen = match &target {
        Some(t) => match_instances(&mine, t),
        None => mine,
    };
    for i in &chosen {
        let ok = instances::kill(i.pid);
        note!("{} {} at {} (llama-server pid {}).", if ok { "Stopped" } else { "Already gone:" }, i.model_name, i.base_url, i.pid);
    }
    // Older versions recorded `serve` in serve.json.
    let _ = std::fs::remove_file(paths::serve_state_path());
    if out::json() {
        out::print_json(&json!({ "stopped": chosen }))?;
    } else if chosen.is_empty() {
        println!("Nothing started by the RunLlama CLI is running.");
    }
    Ok(())
}

// ---- serve -------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub async fn cmd_serve(db: &Db, model: String, o: LaunchOpts, host: String, port: u16, api_key: Option<String>, detach: bool) -> AnyResult<()> {
    ensure_models(db)?;
    let m = runtime::resolve_model(db, &model)?;
    if let Some(i) = instances::find_model(&m.path) {
        note!(
            "{} is already loaded by the {} at {}/v1; not loading it twice. Unload it first to serve it on {host}:{port}.",
            i.model_name,
            owner_label(&i),
            i.base_url
        );
        return print_instance(&i, "already_loaded");
    }
    let exe = runtime::server_exe(db)?;
    let mut p = opts::params_for(db, &m, &o, false, Some(&exe));
    p.host = host;
    p.port = port;
    p.api_key = api_key.filter(|k| !k.is_empty());
    p.validate()?;
    if detach {
        let key = p.api_key.clone().unwrap_or_else(new_api_key);
        let user_key = p.api_key.is_some();
        p.api_key = Some(key.clone());
        let i = spawn_host(p, key).await?;
        note!("OpenAI-compatible API: {}/v1 (background; stop with `runllama stop`)", i.base_url);
        if !user_key {
            note!("A random API key protects it; use `runllama run {}` to chat, or pass --api-key / RUNLLAMA_API_KEY.", i.model_name);
        }
        return print_instance(&i, "serving");
    }
    let mgr = ServerManager::new();
    let secret = p.api_key.clone().unwrap_or_default();
    if !out::quiet() {
        mgr.set_log_sink(move |l| eprintln!("{}", out::redact(l, &[&secret])));
    }
    let info = launch(db, &mgr, p).await?;
    note!("OpenAI-compatible API: {}/v1  (Ctrl+C to stop)", info.base_url);
    if info.host != "127.0.0.1" && info.host != "localhost" {
        note!("Listening on {} - requests must send the API key as a Bearer token.", info.host);
    }
    if out::json() {
        let i = instances::find_model(&info.model_path);
        out::print_json(&json!({ "status": "serving", "instance": i }))?;
    }
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = tokio::time::sleep(Duration::from_millis(500)) => {
                if mgr.state().phase != "ready" {
                    note!("llama-server exited.");
                    break;
                }
            }
        }
    }
    mgr.stop();
    Ok(())
}

// ---- run (chat) --------------------------------------------------------------

/// Where to send chat requests, and what to clean up afterwards.
struct Target {
    base_url: String,
    key: Option<String>,
    /// Loaded only for this command; unloaded at the end.
    temp: Option<ServerManager>,
    model_name: String,
}

async fn target_for(db: &Db, model: &str, o: &LaunchOpts, keep: bool) -> AnyResult<Target> {
    ensure_models(db)?;
    let m = runtime::resolve_model(db, model)?;
    if let Some(i) = instances::find_model(&m.path) {
        note!("Using {} already loaded by the {} at {}.", i.model_name, owner_label(&i), i.base_url);
        return Ok(Target { key: instances::key_for(i.pid), base_url: i.base_url, temp: None, model_name: i.model_name });
    }
    let exe = runtime::server_exe(db).ok();
    if keep {
        let mut p = opts::params_for(db, &m, o, false, exe.as_deref());
        let key = new_api_key();
        p.api_key = Some(key.clone());
        let i = spawn_host(p, key.clone()).await?;
        note!("Loaded in the background; it stays loaded after this chat (`runllama unload {}`).", i.model_name);
        return Ok(Target { key: Some(key), base_url: i.base_url, temp: None, model_name: i.model_name });
    }
    let mgr = ServerManager::new();
    let mut p = opts::params_for(db, &m, o, true, exe.as_deref());
    // Other local programs must not use this temporary instance without the key.
    let key = new_api_key();
    p.api_key = Some(key.clone());
    let info = launch(db, &mgr, p).await?;
    Ok(Target { key: Some(key), base_url: info.base_url, temp: Some(mgr), model_name: info.model_name })
}

async fn ask(http: &reqwest::Client, t: &Target, messages: &[serde_json::Value], s: &runllama_core::chat::Sampling, echo: bool) -> AnyResult<chat::ChatOutput> {
    let cancel = Arc::new(Notify::new());
    let c2 = cancel.clone();
    let ctrlc = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            c2.notify_one();
        }
    });
    let mut in_reasoning = false;
    let res = chat::stream_chat(http, &t.base_url, t.key.as_deref(), messages, s, cancel, |ev| {
        if !echo {
            return;
        }
        let mut so = std::io::stdout();
        match ev {
            ChatEvent::Reasoning { text } => {
                if !in_reasoning {
                    in_reasoning = true;
                    let _ = write!(so, "[thinking] ");
                }
                let _ = write!(so, "{text}");
            }
            ChatEvent::Content { text } => {
                if in_reasoning {
                    in_reasoning = false;
                    let _ = write!(so, "\n[answer] ");
                }
                let _ = write!(so, "{text}");
            }
        }
        let _ = so.flush();
    })
    .await;
    ctrlc.abort();
    Ok(res?)
}

fn print_stats(s: &chat::ChatStats) {
    note!(
        "\n[prompt {} tok @ {} | gen {} tok @ {} | TTFT {} | total {:.0} ms]",
        s.prompt_tokens.map(|v| v.to_string()).unwrap_or_else(|| "n/a".into()),
        out::opt_f(s.prompt_tps, "tok/s"),
        s.gen_tokens.map(|v| v.to_string()).unwrap_or_else(|| "n/a".into()),
        out::opt_f(s.gen_tps, "tok/s"),
        out::opt_f(s.ttft_ms, "ms"),
        s.total_ms
    );
}

const CHAT_HELP: &str = "Commands: /bye or /exit to quit, /clear to forget the conversation, /system <text> to set the system prompt, /help.";

#[allow(clippy::too_many_arguments)]
pub async fn cmd_run(db: &Db, model: String, prompt: Vec<String>, o: LaunchOpts, so: SamplingOpts, system: Option<String>, keep: bool, interactive: bool) -> AnyResult<()> {
    let mut prompt = prompt.join(" ");
    // `echo text | runllama run model` answers once, like a prompt argument.
    if prompt.is_empty() && !interactive && !std::io::stdin().is_terminal() {
        std::io::stdin().read_to_string(&mut prompt)?;
        prompt = prompt.trim().to_string();
    }
    let t = target_for(db, &model, &o, keep).await?;
    let http = reqwest::Client::builder().no_proxy().build()?;
    let sampling = so.to_sampling();
    let mut messages = Vec::new();
    if let Some(s) = &system {
        messages.push(json!({"role": "system", "content": s}));
    }
    let result = if !prompt.is_empty() {
        one_shot(&http, &t, &mut messages, &sampling, prompt).await
    } else {
        chat_loop(&http, &t, &mut messages, &sampling, system).await
    };
    if let Some(m) = t.temp {
        m.stop();
    }
    result
}

async fn one_shot(http: &reqwest::Client, t: &Target, messages: &mut Vec<serde_json::Value>, s: &runllama_core::chat::Sampling, prompt: String) -> AnyResult<()> {
    messages.push(json!({"role": "user", "content": prompt}));
    let o = ask(http, t, messages, s, !out::json()).await?;
    if out::json() {
        out::print_json(&json!({
            "model": t.model_name,
            "content": o.content,
            "reasoning": if o.reasoning.is_empty() { None } else { Some(&o.reasoning) },
            "cancelled": o.cancelled,
            "stats": o.stats,
        }))?;
    } else {
        println!();
        print_stats(&o.stats);
    }
    Ok(())
}

async fn chat_loop(http: &reqwest::Client, t: &Target, messages: &mut Vec<serde_json::Value>, s: &runllama_core::chat::Sampling, mut system: Option<String>) -> AnyResult<()> {
    eprintln!("Chatting with {}. {CHAT_HELP}", t.model_name);
    let stdin = std::io::stdin();
    loop {
        eprint!("\n>>> ");
        std::io::stderr().flush().ok();
        let mut line = String::new();
        if stdin.lock().read_line(&mut line)? == 0 {
            break;
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match line {
            "/bye" | "/exit" | "/quit" => break,
            "/help" | "/?" => {
                eprintln!("{CHAT_HELP}");
                continue;
            }
            "/clear" => {
                messages.clear();
                if let Some(sys) = &system {
                    messages.push(json!({"role": "system", "content": sys}));
                }
                eprintln!("Conversation cleared.");
                continue;
            }
            _ => {}
        }
        if let Some(sys) = line.strip_prefix("/system ") {
            messages.retain(|m| m["role"] != "system");
            messages.insert(0, json!({"role": "system", "content": sys}));
            system = Some(sys.to_string());
            eprintln!("System prompt set.");
            continue;
        }
        messages.push(json!({"role": "user", "content": line}));
        match ask(http, t, messages, s, true).await {
            Ok(o) => {
                println!();
                print_stats(&o.stats);
                messages.push(json!({"role": "assistant", "content": o.content}));
            }
            Err(e) => {
                eprintln!("\nError: {e}");
                messages.pop();
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use runllama_core::instances::Owner;

    fn inst(pid: u32, name: &str) -> Instance {
        Instance {
            pid,
            model_path: format!("D:/m/{name}.gguf"),
            model_name: name.into(),
            host: "127.0.0.1".into(),
            port: 1,
            base_url: "http://127.0.0.1:1".into(),
            owner: Owner { kind: "cli".into(), pid: 1 },
            n_ctx: None,
            offloaded_layers: None,
            multimodal: false,
            has_api_key: true,
            started_at: String::new(),
            load_ms: None,
            params: LaunchParams::default(),
        }
    }

    #[test]
    fn instances_match_by_pid_name_or_fragment() {
        let all = vec![inst(10, "Qwen3-4B-Q4_K_M"), inst(20, "Qwen3-4B-Q8_0"), inst(30, "stories15M-Q4_K_M")];
        assert_eq!(match_instances(&all, "20").len(), 1);
        assert_eq!(match_instances(&all, "qwen3-4b-q8_0")[0].pid, 20);
        assert_eq!(match_instances(&all, "qwen3").len(), 2);
        assert_eq!(match_instances(&all, "stories")[0].pid, 30);
        assert!(match_instances(&all, "llama").is_empty());
    }

    #[test]
    fn api_keys_are_random_and_long() {
        let a = new_api_key();
        assert!(a.len() >= 32 && a != new_api_key());
    }
}
