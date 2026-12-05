//! `runllama` command line interface. All behaviour comes from runllama-core,
//! the same crate the desktop app uses.

use clap::{Args, Parser, Subcommand};
use runllama_core::bench::{self, BenchConfig};
use runllama_core::chat::{self, ChatEvent, Sampling};
use runllama_core::db::Db;
use runllama_core::hardware::Monitor;
use runllama_core::server::{LaunchParams, ServerInfo, ServerManager};
use runllama_core::{advisor, models, paths, runtime};
use serde_json::json;
use std::io::{BufRead, Write};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

#[derive(Parser)]
#[command(name = "runllama", version, about = "RunLlama - Your hardware. Your AI. Your freedom.", long_about = None)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args, Clone, Default)]
struct LaunchOpts {
    /// GPU layers: auto, all, or a number
    #[arg(long, default_value = "auto")]
    ngl: String,
    /// Context size in tokens (0 = model default)
    #[arg(long, short = 'c', default_value_t = 8192)]
    ctx: u32,
    /// Device: auto, cpu, or e.g. CUDA0
    #[arg(long, default_value = "auto")]
    device: String,
    /// CPU threads (-1 = auto)
    #[arg(long, short = 't', default_value_t = -1)]
    threads: i32,
    /// KV cache type for K and V (f16, q8_0, q4_0, ...)
    #[arg(long, default_value = "f16")]
    kv: String,
    /// Flash attention: auto, on, off
    #[arg(long, default_value = "auto")]
    flash_attn: String,
    /// Micro-batch size (prompt processing; also sets the compute buffer size)
    #[arg(long, default_value_t = 512)]
    ubatch: u32,
    /// Free VRAM in MiB that --ngl auto keeps (llama.cpp default: 1024)
    #[arg(long)]
    vram_margin: Option<u32>,
    /// Extra llama-server arguments (quoted string)
    #[arg(long, default_value = "")]
    extra: String,
}

#[derive(Subcommand)]
enum Cmd {
    /// Load a model and chat in the terminal
    Run {
        model: String,
        #[command(flatten)]
        launch: LaunchOpts,
        /// System prompt
        #[arg(long)]
        system: Option<String>,
    },
    /// Download a model (not implemented in this version)
    Pull { model: String },
    /// List local models
    List {
        /// Output JSON
        #[arg(long)]
        json: bool,
    },
    /// Remove a model from the index
    Remove {
        model: String,
        /// Also delete the file from disk
        #[arg(long)]
        delete_file: bool,
    },
    /// Start an OpenAI-compatible API server for a model
    Serve {
        model: String,
        #[command(flatten)]
        launch: LaunchOpts,
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 8080)]
        port: u16,
        /// Required when --host is not a loopback address
        #[arg(long, env = "RUNLLAMA_API_KEY", hide_env_values = true)]
        api_key: Option<String>,
    },
    /// Stop the server started by `runllama serve`
    Stop,
    /// Measure real inference speed and memory use
    Benchmark {
        model: String,
        #[command(flatten)]
        launch: LaunchOpts,
        #[arg(long, default_value_t = 3)]
        runs: u32,
        #[arg(long, default_value_t = 256)]
        max_tokens: i32,
        /// Write the full result as JSON
        #[arg(long)]
        json: Option<String>,
        /// Write per-run rows as CSV
        #[arg(long)]
        csv: Option<String>,
        /// Write the raw llama.cpp log
        #[arg(long)]
        log: Option<String>,
    },
    /// Measure launch settings that keep the model and its quality unchanged
    /// (threads, VRAM margin, flash attention, micro-batch) and report the
    /// fastest. Results are saved to vault://benchmarks/.
    Autotune {
        model: String,
        #[command(flatten)]
        launch: LaunchOpts,
        /// Generation runs per setting (averaged)
        #[arg(long, default_value_t = 3)]
        runs: u32,
        /// Tokens per generation run
        #[arg(long, default_value_t = 400)]
        max_tokens: i32,
        /// At most this many settings (the current one included)
        #[arg(long, default_value_t = 6)]
        trials: u32,
    },
    /// Image generation (not implemented in this version)
    Image,
    /// Video generation (not implemented in this version)
    Video,
    /// Experimental: generate with the built-in Rust engine (CPU, greedy, llama architecture only)
    Engine {
        /// Model file or name in the library
        model: String,
        #[arg(long, short = 'p', default_value = "Once upon a time")]
        prompt: String,
        /// Tokens to generate
        #[arg(long, short = 'n', default_value_t = 64)]
        n: usize,
        /// CPU threads (0 = physical cores)
        #[arg(long, short = 't', default_value_t = 0)]
        threads: usize,
        /// Print token ids and timing as JSON
        #[arg(long)]
        json: bool,
        /// Score instead of generating: comma-separated prompt token ids
        #[arg(long)]
        score_prompt: Option<String>,
        /// With --score-prompt: comma-separated continuation token ids to force
        #[arg(long)]
        score_forced: Option<String>,
        /// Only tokenize --prompt and print the ids (works with vocab-only files)
        #[arg(long)]
        tokenize: bool,
    },
    /// Show live hardware usage
    Monitor {
        /// Print one sample and exit
        #[arg(long)]
        once: bool,
        #[arg(long)]
        json: bool,
    },
    /// Show or change configuration
    Config {
        #[command(subcommand)]
        action: Option<ConfigCmd>,
    },
    /// Persistent storage (vault://): where it is, and resolving names
    Storage {
        #[command(subcommand)]
        action: Option<StorageCmd>,
    },
}

#[derive(Subcommand)]
enum StorageCmd {
    /// Show the vault:// root, its use and whether stored names were migrated
    Info {
        #[arg(long)]
        json: bool,
    },
    /// Print the file path for a vault:// name (the old ssd:// spelling works too)
    Resolve { uri: String },
    /// Rewrite stored ssd:// names to vault:// now (also runs automatically at start)
    MigrateUris,
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Show settings, model folders and detected backends
    Show,
    /// Search this machine for llama.cpp, Ollama, ComfyUI and model folders
    Discover,
    /// Register a folder that contains GGUF models
    AddDir { path: String },
    /// Unregister a model folder (files are not touched)
    RemoveDir { path: String },
    /// Set the llama-server executable to use
    SetServer { path: String },
}

type AnyResult<T> = Result<T, Box<dyn std::error::Error>>;

fn cmd_storage(db: &runllama_core::db::Db, action: StorageCmd) -> AnyResult<()> {
    use runllama_core::{paths, storage};
    match action {
        StorageCmd::Info { json } => {
            let u = storage::usage(&paths::storage_base(), &paths::data_dir());
            let migrated = db.get_setting(storage::URI_MIGRATION_KEY)?.as_deref() == Some("vault");
            if json {
                let mut v = serde_json::to_value(&u)?;
                v["legacy_scheme"] = storage::LEGACY_SCHEME.into();
                v["uris_migrated"] = migrated.into();
                println!("{}", serde_json::to_string_pretty(&v)?);
                return Ok(());
            }
            println!("{} -> {}", storage::SCHEME, u.root);
            println!("  persistent: kept by updates, uninstall and cleanup (not encrypted)");
            println!("  {} is accepted as the old name of {}", storage::LEGACY_SCHEME, storage::SCHEME);
            println!("  stored names migrated to {}: {}", storage::SCHEME, if migrated { "yes" } else { "no" });
            for (k, b) in &u.parts {
                println!("  {k:<12} {}", mib(*b));
            }
            if let Some(to) = &u.pending_move_to {
                println!("  moves to {to} at the next start");
            }
        }
        StorageCmd::Resolve { uri } => {
            let p = storage::resolve(&paths::data_dir(), &uri)?;
            let canon = storage::canonical_uri(&uri);
            if canon != uri {
                eprintln!("note: {} is the old name; it is the same as {canon}", storage::LEGACY_SCHEME);
            }
            println!("{}", p.display());
        }
        StorageCmd::MigrateUris => {
            let r = storage::migrate_legacy_uris(db, &paths::data_dir(), &paths::db_path())?;
            if r.already_done {
                println!("Stored names already use {}.", storage::SCHEME);
            } else {
                println!("Rewrote {} database values and {} files from {} to {}.", r.rows, r.files.len(), storage::LEGACY_SCHEME, storage::SCHEME);
                if let Some(b) = &r.db_backup {
                    println!("Database backup: {b}");
                }
                for (_, b) in &r.files {
                    println!("File backup: {b}");
                }
            }
        }
    }
    Ok(())
}

fn gib(b: u64) -> String {
    format!("{:.2} GiB", b as f64 / 1073741824.0)
}

fn mib(b: u64) -> String {
    format!("{:.0} MiB", b as f64 / 1048576.0)
}

fn opt_f(v: Option<f64>, unit: &str) -> String {
    v.map(|x| format!("{x:.2} {unit}")).unwrap_or_else(|| "n/a".into())
}

/// `defer_vision`: allow leaving the vision projector out when it would take VRAM the model needs.
fn params_for(model: &runllama_core::db::ModelRow, o: &LaunchOpts, defer_vision: bool, exe: Option<&std::path::Path>) -> LaunchParams {
    let mut p = LaunchParams {
        model_path: model.path.clone(),
        mmproj_path: model.mmproj_path.clone(),
        device: o.device.clone(),
        gpu_layers: o.ngl.clone(),
        ctx_size: o.ctx,
        threads: o.threads,
        cache_type_k: o.kv.clone(),
        cache_type_v: o.kv.clone(),
        flash_attn: o.flash_attn.clone(),
        ubatch_size: o.ubatch.max(1),
        batch_size: 2048.max(o.ubatch),
        fit_target_mib: o.vram_margin,
        extra_args: o.extra.clone(),
        ..Default::default()
    };
    if !defer_vision {
        p.vision = "gpu".into();
        return p;
    }
    // Same rule as the app: leave the vision projector out when it would push
    // model weights off the GPU. llama.cpp's own fit decides; estimate if it cannot.
    if p.vision == "auto" && p.mmproj_path.is_some() && p.device != "cpu" {
        if let Some(costs) = exe.and_then(|x| runllama_core::server::mmproj_costs_offload(x, &p)) {
            p.vision = if costs { "defer" } else { "gpu" }.into();
        }
    }
    let (free, total, ram) = runllama_core::advisor::memory_for_load(&Monitor::new().snapshot(None));
    runllama_core::advisor::resolve_vision(&mut p, Some(model), free, total, ram);
    if p.vision == "defer" {
        eprintln!("Vision projector not loaded: it would take VRAM the model needs (text speed first).");
    }
    p
}

fn ensure_models(db: &Db) -> AnyResult<()> {
    if db.model_dirs()?.is_empty() {
        eprintln!("No model folders registered yet - searching this machine for GGUF models...");
        let d = runtime::refresh_discovery(db)?;
        eprintln!("Found {} model folder(s).", d.gguf_dirs.len());
    }
    models::scan(db)?;
    Ok(())
}

async fn launch(db: &Db, mgr: &ServerManager, params: LaunchParams) -> AnyResult<ServerInfo> {
    let exe = runtime::server_exe(db)?;
    eprintln!("Loading {} ...", params.model_path);
    match mgr.start(&exe, params, Duration::from_secs(900)).await {
        Ok(info) => {
            eprintln!(
                "Ready in {:.1}s  |  ctx {}  |  GPU layers {}  |  {}",
                info.load_ms.unwrap_or(0) as f64 / 1000.0,
                info.n_ctx.map(|c| c.to_string()).unwrap_or_else(|| "?".into()),
                info.offloaded_layers.clone().unwrap_or_else(|| "?".into()),
                info.base_url
            );
            Ok(info)
        }
        Err(f) => {
            eprintln!("\nFailed to load the model ({}): {}", f.kind, f.message);
            eprintln!("Command: {}", f.command_line);
            eprintln!("--- last llama.cpp log lines ---");
            for l in f.log_tail.iter().rev().take(25).rev() {
                eprintln!("{l}");
            }
            if f.kind == "oom" {
                eprintln!("\nOut of memory. Options: --ngl <smaller number>, --ctx <smaller>, --kv q8_0, or --device cpu.");
            }
            Err("model load failed".into())
        }
    }
}

fn print_stats(s: &chat::ChatStats) {
    eprintln!(
        "\n[prompt {} tok @ {} | gen {} tok @ {} | TTFT {} | total {:.0} ms]",
        s.prompt_tokens.map(|v| v.to_string()).unwrap_or_else(|| "n/a".into()),
        opt_f(s.prompt_tps, "tok/s"),
        s.gen_tokens.map(|v| v.to_string()).unwrap_or_else(|| "n/a".into()),
        opt_f(s.gen_tps, "tok/s"),
        opt_f(s.ttft_ms, "ms"),
        s.total_ms
    );
}

async fn cmd_run(db: &Db, model: String, o: LaunchOpts, system: Option<String>) -> AnyResult<()> {
    ensure_models(db)?;
    let m = runtime::resolve_model(db, &model)?;
    let mgr = ServerManager::new();
    let info = launch(db, &mgr, params_for(&m, &o, true, runtime::server_exe(db).ok().as_deref())).await?;
    let mut messages = Vec::new();
    if let Some(s) = system {
        messages.push(json!({"role": "system", "content": s}));
    }
    eprintln!("Type a message and press Enter. /bye to quit.");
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
        if line == "/bye" || line == "/exit" {
            break;
        }
        messages.push(json!({"role": "user", "content": line}));
        let cancel = Arc::new(Notify::new());
        let c2 = cancel.clone();
        let ctrlc = tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                c2.notify_one();
            }
        });
        let mut in_reasoning = false;
        let out = chat::stream_chat(mgr.http(), &info.base_url, None, &messages, &Sampling::default(), cancel, |ev| {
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
        match out {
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
    mgr.stop();
    Ok(())
}

async fn cmd_serve(db: &Db, model: String, o: LaunchOpts, host: String, port: u16, api_key: Option<String>) -> AnyResult<()> {
    ensure_models(db)?;
    let m = runtime::resolve_model(db, &model)?;
    // API clients can send images at any time and there is no on-demand reload here.
    let mut p = params_for(&m, &o, false, None);
    p.host = host;
    p.port = port;
    p.api_key = api_key;
    let mgr = ServerManager::new();
    mgr.set_log_sink(|l| eprintln!("{l}"));
    let info = launch(db, &mgr, p).await?;
    paths::ensure_data_dir()?;
    std::fs::write(paths::serve_state_path(), serde_json::to_string_pretty(&json!({"pid": info.pid, "port": info.port, "host": info.host}))?)?;
    eprintln!("OpenAI-compatible API: {}/v1  (Ctrl+C to stop)", info.base_url);
    if info.host != "127.0.0.1" {
        eprintln!("Listening on {} - requests must send the API key as a Bearer token.", info.host);
    }
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = tokio::time::sleep(Duration::from_millis(500)) => {
                if mgr.info().is_none() {
                    eprintln!("llama-server exited.");
                    break;
                }
            }
        }
    }
    mgr.stop();
    let _ = std::fs::remove_file(paths::serve_state_path());
    Ok(())
}

fn cmd_stop() -> AnyResult<()> {
    let path = paths::serve_state_path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        println!("No server started by `runllama serve` is recorded.");
        return Ok(());
    };
    let v: serde_json::Value = serde_json::from_str(&text)?;
    let pid = v["pid"].as_u64().unwrap_or(0) as u32;
    let killed = Monitor::new().kill_if_named(pid, "llama-server");
    let _ = std::fs::remove_file(&path);
    println!("{}", if killed { format!("Stopped llama-server (pid {pid}).") } else { "Server was not running.".to_string() });
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn cmd_benchmark(
    db: &Db,
    model: String,
    o: LaunchOpts,
    runs: u32,
    max_tokens: i32,
    json_out: Option<String>,
    csv_out: Option<String>,
    log_out: Option<String>,
) -> AnyResult<()> {
    ensure_models(db)?;
    let m = runtime::resolve_model(db, &model)?;
    let mgr = ServerManager::new();
    let info = launch(db, &mgr, params_for(&m, &o, true, runtime::server_exe(db).ok().as_deref())).await?;
    let cfg = BenchConfig { runs, max_tokens, ..Default::default() };
    eprintln!("Running {} timed run(s), up to {} tokens each ...", cfg.runs, cfg.max_tokens);
    let cancel = Arc::new(Notify::new());
    let res = bench::run(mgr.http(), &info, None, &cfg, cancel, |i, n, s| {
        eprintln!(
            "  run {i}/{n}: prompt {} | gen {} ({} tok) | TTFT {}",
            opt_f(s.prompt_tps, "tok/s"),
            opt_f(s.gen_tps, "tok/s"),
            s.gen_tokens.unwrap_or(0),
            opt_f(s.ttft_ms, "ms")
        );
    })
    .await;
    let log = mgr.log_lines();
    mgr.stop();
    let r = res?;
    let h = &r.hardware;
    let b = |v: Option<u64>| v.map(mib).unwrap_or_else(|| "n/a".into());
    let f = |v: Option<f32>, u: &str| v.map(|x| format!("{x:.1} {u}")).unwrap_or_else(|| "n/a".into());
    println!("\n=== RunLlama benchmark (measured) ===");
    println!("Model              : {}", r.model_name);
    println!("Model load time    : {:.2} s", r.load_ms.unwrap_or(0) as f64 / 1000.0);
    println!("Context            : {}", r.n_ctx.map(|c| c.to_string()).unwrap_or_else(|| "n/a".into()));
    println!("GPU layers         : {}", r.offloaded_layers.clone().unwrap_or_else(|| "n/a".into()));
    println!("Prompt processing  : {}", opt_f(r.summary.prompt_tps_avg, "tok/s"));
    println!("Generation         : {}  (min {}, max {})", opt_f(r.summary.gen_tps_avg, "tok/s"), opt_f(r.summary.gen_tps_min, ""), opt_f(r.summary.gen_tps_max, ""));
    println!("Time to first token: {}", opt_f(r.summary.ttft_ms_avg, "ms"));
    println!("Tokens generated   : {}", r.summary.gen_tokens_total);
    println!("Inference time     : {:.2} s", r.summary.total_ms / 1000.0);
    println!("GPU                : {}", h.gpu_name.clone().unwrap_or_else(|| "n/a".into()));
    println!("VRAM (dedicated)   : {} peak, process  /  {} peak, whole adapter  /  {} total", b(h.proc_vram_dedicated_peak), b(h.gpu_dedicated_peak), b(h.vram_total));
    println!("Shared GPU memory  : {} peak, process  /  {} peak, whole adapter", b(h.proc_vram_shared_peak), b(h.gpu_shared_peak));
    println!("RAM (process)      : {} peak", b(h.proc_ram_peak));
    println!("CPU usage          : {} avg system, {} avg llama-server", f(h.cpu_percent_avg, "%"), f(h.proc_cpu_percent_avg, "%"));
    println!("GPU usage          : {} avg, {} peak", f(h.gpu_util_avg, "%"), f(h.gpu_util_peak, "%"));
    println!("GPU temperature    : {} peak", f(h.gpu_temp_peak, "C"));
    println!("GPU power          : {} avg, {} peak", f(h.gpu_power_avg, "W"), f(h.gpu_power_peak, "W"));
    println!("Hardware samples   : {}", h.samples);

    let value = serde_json::to_value(&r)?;
    db.add_benchmark(&r.model_path, &r.model_name, &value)?;
    if let Some(p) = json_out {
        std::fs::write(&p, serde_json::to_string_pretty(&value)?)?;
        println!("JSON written to {p}");
    }
    if let Some(p) = csv_out {
        std::fs::write(&p, bench::to_csv(&r))?;
        println!("CSV written to {p}");
    }
    if let Some(p) = log_out {
        std::fs::write(&p, log.join("\n"))?;
        println!("Log written to {p}");
    }
    Ok(())
}

fn cmd_list(db: &Db, as_json: bool) -> AnyResult<()> {
    ensure_models(db)?;
    let rows = models::list(db)?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }
    println!("{:<46} {:<10} {:<9} {:>10} {:>8}  {}", "NAME", "ARCH", "QUANT", "SIZE", "CTX", "MEASURED SPEED");
    for m in rows.iter().filter(|m| !m.is_mmproj) {
        println!(
            "{:<46} {:<10} {:<9} {:>10} {:>8}  {}{}",
            m.file_name.trim_end_matches(".gguf"),
            m.arch.clone().unwrap_or_default(),
            m.quant.clone().unwrap_or_default(),
            gib(m.size_bytes),
            m.ctx_train.map(|c| c.to_string()).unwrap_or_default(),
            m.measured_tps.map(|t| format!("{t:.1} tok/s")).unwrap_or_else(|| "not benchmarked".into()),
            if m.mmproj_path.is_some() { "  [vision]" } else { "" }
        );
    }
    Ok(())
}

fn cmd_monitor(once: bool, as_json: bool) -> AnyResult<()> {
    let mut mon = Monitor::new();
    std::thread::sleep(Duration::from_millis(300));
    loop {
        let s = mon.snapshot(None);
        if as_json {
            println!("{}", serde_json::to_string(&s)?);
        } else {
            println!("CPU {:>5.1}%  RAM {} / {}", s.cpu_percent, gib(s.ram_used), gib(s.ram_total));
            for g in &s.gpus {
                let o = |v: Option<f32>, u: &str| v.map(|x| format!("{x:.0}{u}")).unwrap_or_else(|| "n/a".into());
                println!(
                    "  {:<36} VRAM {} / {}  shared {} / {}  util {}  temp {}  power {}",
                    g.name,
                    g.dedicated_used.map(mib).unwrap_or_else(|| "n/a".into()),
                    mib(g.dedicated_total),
                    g.shared_used.map(mib).unwrap_or_else(|| "n/a".into()),
                    mib(g.shared_total),
                    o(g.util_percent, "%"),
                    o(g.temp_c, "C"),
                    o(g.power_w, "W"),
                );
            }
        }
        if once {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    Ok(())
}

fn cmd_config(db: &Db, action: Option<ConfigCmd>) -> AnyResult<()> {
    match action.unwrap_or(ConfigCmd::Show) {
        ConfigCmd::Show => {
            println!("Data directory : {}", paths::data_dir().display());
            println!("llama-server   : {}", runtime::server_exe(db).map(|p| p.display().to_string()).unwrap_or_else(|e| e.to_string()));
            println!("Model folders  :");
            for d in db.model_dirs()? {
                println!("  {d}");
            }
            if let Some(d) = runtime::cached_discovery(db) {
                println!("Detected llama.cpp installs:");
                for i in &d.llama {
                    println!("  {}  [{}]", i.server_exe, i.backends.join(", "));
                }
                println!("Ollama         : {}", d.ollama_exe.unwrap_or_else(|| "not found".into()));
                println!("ComfyUI        : {}", if d.comfyui_dirs.is_empty() { "not found".into() } else { d.comfyui_dirs.join(", ") });
            }
        }
        ConfigCmd::Discover => {
            let d = runtime::refresh_discovery(db)?;
            println!("{}", serde_json::to_string_pretty(&d)?);
        }
        ConfigCmd::AddDir { path } => {
            if !std::path::Path::new(&path).is_dir() {
                return Err(format!("not a folder: {path}").into());
            }
            db.add_model_dir(&path)?;
            let r = models::scan(db)?;
            println!("Added. {} model file(s) indexed, {} new.", r.found, r.added);
        }
        ConfigCmd::RemoveDir { path } => {
            db.remove_model_dir(&path)?;
            println!("Removed {path} from the model folders (files untouched).");
        }
        ConfigCmd::SetServer { path } => {
            if !std::path::Path::new(&path).is_file() {
                return Err(format!("not a file: {path}").into());
            }
            db.set_setting(runtime::SETTING_SERVER_EXE, &path)?;
            println!("llama-server set to {path}");
        }
    }
    Ok(())
}

fn not_implemented(what: &str, planned: &str) -> AnyResult<()> {
    eprintln!("`runllama {what}` is not implemented in {} (planned for {planned}).", runllama_core::VERSION);
    std::process::exit(2);
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let db = match runllama_core::storage::open_database() {
        Ok((d, moved)) => {
            if let Some(m) = moved {
                eprintln!("Storage move {} -> {}: {}", m.from, m.to, if m.ok { "done" } else { m.error.as_deref().unwrap_or("failed") });
            }
            d
        }
        Err(e) => {
            eprintln!("Cannot open the RunLlama database: {e}");
            std::process::exit(1);
        }
    };
    let res: AnyResult<()> = match cli.cmd {
        Cmd::Run { model, launch, system } => cmd_run(&db, model, launch, system).await,
        Cmd::Pull { .. } => not_implemented("pull", "v0.3.0-alpha; in the desktop app, use Explore and Downloads"),
        Cmd::List { json } => cmd_list(&db, json),
        Cmd::Remove { model, delete_file } => (|| -> AnyResult<()> {
            let m = runtime::resolve_model(&db, &model)?;
            models::delete(&db, &m.path, delete_file)?;
            println!("Removed {} from the index{}.", m.file_name, if delete_file { " and deleted the file" } else { " (file kept)" });
            Ok(())
        })(),
        Cmd::Serve { model, launch, host, port, api_key } => cmd_serve(&db, model, launch, host, port, api_key).await,
        Cmd::Stop => cmd_stop(),
        Cmd::Benchmark { model, launch, runs, max_tokens, json, csv, log } => {
            cmd_benchmark(&db, model, launch, runs, max_tokens, json, csv, log).await
        }
        Cmd::Autotune { model, launch, runs, max_tokens, trials } => cmd_autotune(&db, model, launch, runs, max_tokens, trials).await,
        Cmd::Image => not_implemented("image", "v0.3.0-alpha"),
        Cmd::Video => not_implemented("video", "v0.3.0-alpha"),
        Cmd::Engine { model, prompt, n, threads, json, score_prompt, score_forced, tokenize } => {
            if tokenize {
                (|| -> AnyResult<()> {
                    let g = runllama_core::engine::gguf::Gguf::open(std::path::Path::new(&model))?;
                    let t = runllama_core::engine::tokenizer::Tokenizer::from_gguf(&g)?;
                    println!("{}", json!(t.encode(&prompt)));
                    Ok(())
                })()
            } else {
                cmd_engine(&db, model, prompt, n, threads, json, score_prompt.map(|p| (p, score_forced.unwrap_or_default())))
            }
        }
        Cmd::Monitor { once, json } => cmd_monitor(once, json),
        Cmd::Config { action } => cmd_config(&db, action),
        Cmd::Storage { action } => cmd_storage(&db, action.unwrap_or(StorageCmd::Info { json: false })),
    };
    // `advisor` is exercised by the desktop app; keep the CLI linked against the same code.
    let _ = advisor::kv_bytes_per_elem;
    if let Err(e) = res {
        eprintln!("Error: {e}");
        std::process::exit(1);
    }
}

async fn cmd_autotune(db: &Db, model: String, o: LaunchOpts, runs: u32, max_tokens: i32, trials: u32) -> AnyResult<()> {
    use runllama_core::autotune::{self, TuneConfig};
    ensure_models(db)?;
    let m = runtime::resolve_model(db, &model)?;
    let exe = runtime::server_exe(db)?;
    let mut p = params_for(&m, &o, true, Some(&exe));
    p.port = 0;
    p.host = "127.0.0.1".into();
    let cfg = TuneConfig { gen_runs: runs.clamp(1, 5), gen_tokens: max_tokens.clamp(16, 1024), max_trials: trials.clamp(1, 8), ..Default::default() };
    let mgr = ServerManager::new();
    let cancel = Arc::new(Notify::new());
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    eprintln!("AutoTune: up to {} settings, {} x {} tokens each ...", cfg.max_trials, cfg.gen_runs, cfg.gen_tokens);
    let res = autotune::run(&mgr, &exe, p, cfg, autotune::physical_cores(), cancel, stop, |i, n, t| {
        let ch = if t.changes.is_empty() { "current settings".to_string() } else { t.changes.join(", ") };
        match &t.error {
            Some(e) => eprintln!("  [{i}/{n}] {:<24} failed: {e}", t.label),
            None => eprintln!("  [{i}/{n}] {:<24} gen {} | prompt {} | GPU {}   ({ch})", t.label, opt_f(t.tg_tps, "tok/s"), opt_f(t.pp_tps, "tok/s"), t.offloaded_layers.clone().unwrap_or_else(|| "n/a".into())),
        }
    })
    .await;
    match res.best.and_then(|i| res.trials.get(i)) {
        Some(b) if b.label == "current" => println!("Fastest: the current settings ({}).", opt_f(b.tg_tps, "tok/s")),
        Some(b) => println!("Fastest: {} ({}) -> {}", b.label, opt_f(b.tg_tps, "tok/s"), b.changes.join(", ")),
        None => println!("No setting finished."),
    }
    if let Some(s) = &res.saved_to {
        println!("Saved to {s}");
    }
    Ok(())
}

fn cmd_engine(db: &Db, model: String, prompt: String, n: usize, threads: usize, json: bool, score: Option<(String, String)>) -> AnyResult<()> {
    use runllama_core::engine::Model;
    let path = if std::path::Path::new(&model).is_file() {
        std::path::PathBuf::from(&model)
    } else {
        std::path::PathBuf::from(runtime::resolve_model(db, &model)?.path)
    };
    let threads = if threads == 0 { runllama_core::autotune::physical_cores().max(1) } else { threads };
    let t0 = std::time::Instant::now();
    let m = Model::load(&path, threads)?;
    let load_ms = t0.elapsed().as_secs_f64() * 1000.0;
    if let Some((p, f)) = score {
        let ids = |s: &str| -> AnyResult<Vec<u32>> { s.split(',').filter(|x| !x.trim().is_empty()).map(|x| Ok(x.trim().parse::<u32>()?)).collect() };
        let steps = m.score(&ids(&p)?, &ids(&f)?, 5)?;
        let v: Vec<_> = steps.iter().map(|(top, lp)| json!({ "top": top, "forced_logprob": lp })).collect();
        println!("{}", json!({ "steps": v }));
        return Ok(());
    }
    if !json {
        eprintln!("[Rust engine, experimental] {} layers, {} embd, {} threads, loaded in {:.0} ms", m.cfg.n_layer, m.cfg.n_embd, threads, load_ms);
        print!("{prompt}");
    }
    let mut pending: Vec<u8> = Vec::new();
    let (ids, out, st) = m.generate(&prompt, n, 0, |_, b| {
        if json {
            return;
        }
        pending.extend_from_slice(b);
        // Print whole UTF-8 characters only.
        let ok = match std::str::from_utf8(&pending) {
            Ok(_) => pending.len(),
            Err(e) => e.valid_up_to(),
        };
        if ok > 0 {
            print!("{}", String::from_utf8_lossy(&pending[..ok]));
            pending.drain(..ok);
            let _ = std::io::stdout().flush();
        }
    })?;
    if json {
        println!("{}", json!({ "prompt_ids": ids, "ids": out, "text": m.tok.decode(&out), "load_ms": load_ms, "stats": st, "pp_tps": st.pp_tps(), "tg_tps": st.tg_tps(), "threads": threads }));
    } else {
        println!();
        eprintln!("prompt {} tok, {:.1} tok/s | gen {} tok, {:.1} tok/s", st.prompt_tokens, st.pp_tps(), st.gen_tokens, st.tg_tps());
    }
    Ok(())
}
