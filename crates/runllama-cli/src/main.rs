//! `runllama` command line interface. All behaviour comes from runllama-core,
//! the same crate the desktop app uses: one data directory, one database,
//! one model library, one download queue and one set of launch profiles.
//!
//! Human-readable progress goes to stderr; answers and `--json` output go to
//! stdout. No command opens a window, so everything works headless (servers,
//! SSH sessions, CI, scheduled tasks).

mod hubcmd;
mod inst;
mod opts;
mod out;
mod syscmd;

use clap::{CommandFactory, Parser, Subcommand};
use opts::{LaunchOpts, SamplingOpts};
use out::{gib, mib, note, opt_f, AnyResult};
use runllama_core::bench::{self, BenchConfig};
use runllama_core::db::Db;
use runllama_core::hardware::Monitor;
use runllama_core::server::ServerManager;
use runllama_core::{models, paths, runtime};
use serde_json::json;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

#[derive(Parser)]
#[command(
    name = "runllama",
    version,
    about = "RunLlama - Your hardware. Your AI. Your freedom.",
    long_about = "RunLlama command line interface. Shares the model library, downloads, settings and loaded models with the RunLlama desktop app.",
    after_help = "Docs: docs/CLI.md  |  Shell completion: runllama completions <shell>"
)]
struct Cli {
    /// Machine-readable JSON on stdout (for scripts, XAgent, Studio)
    #[arg(long, global = true)]
    json: bool,
    /// Less output on stderr
    #[arg(long, short = 'q', global = true)]
    quiet: bool,
    /// Use this data directory instead of the app's (also RUNLLAMA_DATA_DIR)
    #[arg(long, global = true, value_name = "DIR")]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List local models
    #[command(visible_alias = "ls")]
    List {
        /// Also list vision projector (mmproj) files
        #[arg(long)]
        all: bool,
    },
    /// Search Hugging Face for GGUF models
    Search {
        query: String,
        /// downloads, likes, lastModified or trendingScore
        #[arg(long, default_value = "downloads")]
        sort: String,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// Download a model: owner/name[:QUANT] or owner/name/file.gguf (Ctrl+C pauses; run again to resume)
    Pull {
        /// e.g. mradermacher/llama2.c-stories15M-GGUF:Q4_K_M
        model: String,
        /// Quantization to download (default: Q4_K_M or the closest)
        #[arg(long)]
        quant: Option<String>,
        /// A specific file in the repository
        #[arg(long)]
        file: Option<String>,
        /// Do not download the vision projector of vision models
        #[arg(long)]
        no_mmproj: bool,
        /// Parallel connections per file (default: the app's setting, 4)
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=16))]
        segments: Option<u32>,
        /// Download again even if the file is already present
        #[arg(long)]
        force: bool,
        /// Only show what would be downloaded
        #[arg(long)]
        dry_run: bool,
    },
    /// Show, resume, cancel or clear downloads (shared with the desktop app)
    Downloads {
        #[command(subcommand)]
        action: Option<DlCmd>,
    },
    /// Chat with a model in the terminal, or answer one prompt and exit
    Run {
        model: String,
        /// Prompt to answer once (or pipe it on stdin); omit for interactive chat
        prompt: Vec<String>,
        #[command(flatten)]
        launch: LaunchOpts,
        #[command(flatten)]
        sampling: SamplingOpts,
        /// System prompt
        #[arg(long)]
        system: Option<String>,
        /// Keep the model loaded after the chat (in the background)
        #[arg(long)]
        keep: bool,
        /// Chat line by line even when stdin is not a terminal
        #[arg(long, short = 'i')]
        interactive: bool,
    },
    /// Load a model in the background and keep it loaded
    Load {
        model: String,
        #[command(flatten)]
        launch: LaunchOpts,
        /// Address to listen on (default 127.0.0.1)
        #[arg(long)]
        host: Option<String>,
        /// Port (default: a free one)
        #[arg(long)]
        port: Option<u16>,
        /// API key for the instance (default: a random one)
        #[arg(long, env = "RUNLLAMA_API_KEY", hide_env_values = true)]
        api_key: Option<String>,
    },
    /// Unload a loaded model (by name or llama-server pid)
    Unload {
        model: Option<String>,
        /// Unload every loaded model
        #[arg(long)]
        all: bool,
        /// Also unload models the desktop app loaded
        #[arg(long)]
        force: bool,
    },
    /// List loaded models (desktop app and CLI)
    Ps,
    /// Remove a model from the library
    #[command(visible_alias = "remove")]
    Rm {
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
        /// Run in the background (stop with `runllama stop`)
        #[arg(long, short = 'd')]
        detach: bool,
    },
    /// Stop servers and models started by the CLI (serve, load)
    Stop {
        /// Only this model
        model: Option<String>,
    },
    /// Show versions, folders, loaded models and downloads
    Status,
    /// Check GitHub Releases for a newer version (does not download anything)
    Update {
        /// Ignore pre-releases
        #[arg(long)]
        stable: bool,
    },
    /// Print a shell completion script (bash, zsh, fish, powershell, elvish)
    Completions { shell: clap_complete::Shell },
    /// Add or remove the runllama folder in your user PATH
    Path {
        #[arg(value_parser = ["add", "remove", "status"], default_value = "status")]
        action: String,
    },
    /// Measure real inference speed and memory use
    Benchmark {
        model: String,
        #[command(flatten)]
        launch: LaunchOpts,
        #[arg(long, default_value_t = 3)]
        runs: u32,
        #[arg(long, default_value_t = 256)]
        max_tokens: i32,
        /// Write the full result as JSON to a file
        #[arg(long, value_name = "FILE")]
        json_file: Option<String>,
        /// Write per-run rows as CSV
        #[arg(long, value_name = "FILE")]
        csv: Option<String>,
        /// Write the raw llama.cpp log
        #[arg(long, value_name = "FILE")]
        log: Option<String>,
    },
    /// Measure launch settings that keep the model and its quality unchanged
    /// (threads, VRAM margin, flash attention, micro-batch) and report the
    /// fastest. Results are saved to ssd://benchmarks/.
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
    },
    /// Show or change configuration
    Config {
        #[command(subcommand)]
        action: Option<ConfigCmd>,
    },
    /// Internal: background host for `load` / `serve --detach`
    #[command(name = "__host", hide = true)]
    Host { spec: PathBuf },
}

#[derive(Subcommand)]
enum DlCmd {
    /// List downloads (default)
    List,
    /// Resume a paused or failed download (id prefix, or `all`)
    Resume {
        id: String,
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..=16))]
        segments: Option<u32>,
    },
    /// Cancel a download and delete its partial file (id prefix, or `all`)
    Cancel { id: String },
    /// Remove finished, failed and cancelled entries from the list (files stay)
    Clear,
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
    /// Set the folder downloads go to (shared with the app)
    SetDownloadDir { path: String },
}

fn cmd_list(db: &Db, all: bool) -> AnyResult<()> {
    inst::ensure_models(db)?;
    let rows: Vec<_> = models::list(db)?.into_iter().filter(|m| all || !m.is_mmproj).collect();
    if out::json() {
        return out::print_json(&rows);
    }
    let loaded = runllama_core::instances::list();
    println!("{:<46} {:<10} {:<9} {:>10} {:>8}  {}", "NAME", "ARCH", "QUANT", "SIZE", "CTX", "MEASURED SPEED");
    for m in &rows {
        let is_loaded = loaded.iter().any(|i| i.model_path.eq_ignore_ascii_case(&m.path));
        println!(
            "{:<46} {:<10} {:<9} {:>10} {:>8}  {}{}{}",
            m.file_name.trim_end_matches(".gguf"),
            m.arch.clone().unwrap_or_default(),
            m.quant.clone().unwrap_or_default(),
            gib(m.size_bytes),
            m.ctx_train.map(|c| c.to_string()).unwrap_or_default(),
            m.measured_tps.map(|t| format!("{t:.1} tok/s")).unwrap_or_else(|| "not benchmarked".into()),
            if m.mmproj_path.is_some() { "  [vision]" } else { "" },
            if is_loaded { "  [loaded]" } else { "" }
        );
    }
    Ok(())
}

fn cmd_rm(db: &Db, model: String, delete_file: bool) -> AnyResult<()> {
    let m = runtime::resolve_model(db, &model)?;
    if let Some(i) = runllama_core::instances::find_model(&m.path) {
        return Err(format!("{} is loaded (llama-server pid {}); unload it first", i.model_name, i.pid).into());
    }
    models::delete(db, &m.path, delete_file)?;
    if out::json() {
        return out::print_json(&json!({ "removed": m.path, "file_deleted": delete_file }));
    }
    println!("Removed {} from the library{}.", m.file_name, if delete_file { " and deleted the file" } else { " (file kept)" });
    Ok(())
}

fn cmd_config(db: &Db, action: Option<ConfigCmd>) -> AnyResult<()> {
    match action.unwrap_or(ConfigCmd::Show) {
        ConfigCmd::Show => {
            if out::json() {
                return out::print_json(&json!({
                    "data_dir": paths::data_dir(),
                    "llama_server": runtime::server_exe(db).ok(),
                    "model_dirs": db.model_dirs()?,
                    "download_dir": runllama_core::hub::download_root(db),
                    "discovery": runtime::cached_discovery(db),
                }));
            }
            println!("Data directory : {}", paths::data_dir().display());
            println!("Downloads to   : {}", runllama_core::hub::download_root(db).display());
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
        ConfigCmd::SetDownloadDir { path } => {
            let p = std::path::Path::new(&path);
            if !p.is_absolute() {
                return Err("the download folder must be an absolute path".into());
            }
            std::fs::create_dir_all(p)?;
            db.set_setting("download_dir", &path)?;
            println!("Downloads go to {path}");
        }
    }
    Ok(())
}

fn not_implemented(what: &str, planned: &str) -> AnyResult<()> {
    eprintln!("`runllama {what}` is not implemented in {} (planned for {planned}).", runllama_core::VERSION);
    std::process::exit(2);
}

fn main() {
    let cli = Cli::parse();
    out::init(cli.json, cli.quiet);
    if let Some(d) = &cli.data_dir {
        std::env::set_var("RUNLLAMA_DATA_DIR", d);
    }
    // Commands that need no database.
    match &cli.cmd {
        Cmd::Completions { shell } => {
            let mut buf = Vec::new();
            clap_complete::generate(*shell, &mut Cli::command(), "runllama", &mut buf);
            // A closed pipe (`| head`) is not an error worth a panic.
            let _ = std::io::stdout().write_all(&buf);
            return;
        }
        Cmd::Path { action } => return finish(syscmd::cmd_path(action)),
        _ => {}
    }
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime");
    let res = rt.block_on(run(cli.cmd));
    finish(res);
}

fn finish(res: AnyResult<()>) {
    if let Err(e) = res {
        let msg = out::redact(&e.to_string(), &[]);
        if out::json() {
            println!("{}", json!({ "error": msg }));
        } else {
            eprintln!("Error: {msg}");
        }
        std::process::exit(1);
    }
}

async fn run(cmd: Cmd) -> AnyResult<()> {
    let db = match runllama_core::storage::open_database() {
        Ok((d, moved)) => {
            if let Some(m) = moved {
                note!("Storage move {} -> {}: {}", m.from, m.to, if m.ok { "done" } else { m.error.as_deref().unwrap_or("failed") });
            }
            Arc::new(d)
        }
        Err(e) => return Err(format!("cannot open the RunLlama database: {e}").into()),
    };
    match cmd {
        Cmd::List { all } => cmd_list(&db, all),
        Cmd::Search { query, sort, limit } => hubcmd::cmd_search(query, sort, limit).await,
        Cmd::Pull { model, quant, file, no_mmproj, segments, force, dry_run } => hubcmd::cmd_pull(db, model, quant, file, no_mmproj, segments, force, dry_run).await,
        Cmd::Downloads { action } => match action.unwrap_or(DlCmd::List) {
            DlCmd::List => hubcmd::cmd_downloads_list(&db),
            DlCmd::Resume { id, segments } => hubcmd::cmd_downloads_resume(db, id, segments).await,
            DlCmd::Cancel { id } => hubcmd::cmd_downloads_cancel(db, id).await,
            DlCmd::Clear => hubcmd::cmd_downloads_clear(db),
        },
        Cmd::Run { model, prompt, launch, sampling, system, keep, interactive } => inst::cmd_run(&db, model, prompt, launch, sampling, system, keep, interactive).await,
        Cmd::Load { model, launch, host, port, api_key } => inst::cmd_load(&db, model, launch, host, port, api_key).await,
        Cmd::Unload { model, all, force } => inst::cmd_unload(model, all, force),
        Cmd::Ps => inst::cmd_ps(),
        Cmd::Rm { model, delete_file } => cmd_rm(&db, model, delete_file),
        Cmd::Serve { model, launch, host, port, api_key, detach } => inst::cmd_serve(&db, model, launch, host, port, api_key, detach).await,
        Cmd::Stop { model } => inst::cmd_stop(model),
        Cmd::Status => syscmd::cmd_status(&db),
        Cmd::Update { stable } => syscmd::cmd_update(stable).await,
        Cmd::Completions { .. } | Cmd::Path { .. } => unreachable!(),
        Cmd::Benchmark { model, launch, runs, max_tokens, json_file, csv, log } => cmd_benchmark(&db, model, launch, runs, max_tokens, json_file, csv, log).await,
        Cmd::Autotune { model, launch, runs, max_tokens, trials } => cmd_autotune(&db, model, launch, runs, max_tokens, trials).await,
        Cmd::Image => not_implemented("image", "v0.3.0-alpha"),
        Cmd::Video => not_implemented("video", "v0.3.0-alpha"),
        Cmd::Engine { model, prompt, n, threads, score_prompt, score_forced, tokenize } => {
            if tokenize {
                let g = runllama_core::engine::gguf::Gguf::open(std::path::Path::new(&model))?;
                let t = runllama_core::engine::tokenizer::Tokenizer::from_gguf(&g)?;
                println!("{}", json!(t.encode(&prompt)));
                Ok(())
            } else {
                cmd_engine(&db, model, prompt, n, threads, out::json(), score_prompt.map(|p| (p, score_forced.unwrap_or_default())))
            }
        }
        Cmd::Monitor { once } => cmd_monitor(once, out::json()),
        Cmd::Config { action } => cmd_config(&db, action),
        Cmd::Host { spec } => inst::cmd_host(&db, spec).await,
    }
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
    inst::ensure_models(db)?;
    let m = runtime::resolve_model(db, &model)?;
    let mgr = ServerManager::new();
    let info = inst::launch(db, &mgr, opts::params_for(db, &m, &o, true, runtime::server_exe(db).ok().as_deref())).await?;
    let cfg = BenchConfig { runs, max_tokens, ..Default::default() };
    note!("Running {} timed run(s), up to {} tokens each ...", cfg.runs, cfg.max_tokens);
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
    if !out::json() {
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
    }

    let value = serde_json::to_value(&r)?;
    db.add_benchmark(&r.model_path, &r.model_name, &value)?;
    if out::json() {
        out::print_json(&value)?;
    }
    if let Some(p) = json_out {
        std::fs::write(&p, serde_json::to_string_pretty(&value)?)?;
        note!("JSON written to {p}");
    }
    if let Some(p) = csv_out {
        std::fs::write(&p, bench::to_csv(&r))?;
        note!("CSV written to {p}");
    }
    if let Some(p) = log_out {
        std::fs::write(&p, log.join("\n"))?;
        note!("Log written to {p}");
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

async fn cmd_autotune(db: &Db, model: String, o: LaunchOpts, runs: u32, max_tokens: i32, trials: u32) -> AnyResult<()> {
    use runllama_core::autotune::{self, TuneConfig};
    inst::ensure_models(db)?;
    let m = runtime::resolve_model(db, &model)?;
    let exe = runtime::server_exe(db)?;
    let mut p = opts::params_for(db, &m, &o, true, Some(&exe));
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
