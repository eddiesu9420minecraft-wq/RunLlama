//! Model runtime: the single llama-server process and its state machine.
//!
//! The child is started with an explicit argument vector (no shell), bound to
//! loopback unless the user opts into LAN access with an API key.

use crate::{quiet_command, Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const KV_TYPES: &[&str] = &["f32", "f16", "bf16", "q8_0", "q4_0", "q4_1", "iq4_nl", "q5_0", "q5_1"];
const LOG_CAPACITY: usize = 4000;

/// Flags the app sets itself. Allowing them in "custom arguments" would let a
/// pasted command line silently re-bind the server or download remote files.
const RESERVED_FLAGS: &[&str] = &[
    "-m", "--model", "--host", "--port", "--api-key", "--api-key-file", "-hf", "-hfr", "--hf-repo",
    "-hff", "--hf-file", "-hft", "--hf-token", "-mu", "--model-url", "-mmu", "--mmproj-url", "-dr", "--docker-repo",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LaunchParams {
    pub model_path: String,
    pub mmproj_path: Option<String>,
    /// Where the vision projector (`mmproj_path`) goes:
    /// - `auto`: on the GPU when model + projector + KV cache fit in free VRAM,
    ///   otherwise deferred (see `defer`). Resolved by the app before loading;
    ///   unresolved it behaves like `gpu`.
    /// - `gpu`: always loaded with the model, on the GPU.
    /// - `cpu`: always loaded, kept in system RAM (`--no-mmproj-offload`). Saves
    ///   VRAM; image encoding is much slower.
    /// - `defer`: not loaded now. The app reloads with `gpu` when an image is
    ///   sent. Only set by the app; the projector's ~1 GiB of VRAM would
    ///   otherwise push MoE expert weights to the CPU and slow every token.
    pub vision: String,
    /// `auto`, `cpu`, or a comma separated device list such as `CUDA0` / `Vulkan0,Vulkan1`.
    pub device: String,
    /// `auto` (llama.cpp fits layers to free memory), `all`, or a number.
    pub gpu_layers: String,
    /// 0 = context length stored in the model.
    pub ctx_size: u32,
    pub batch_size: u32,
    pub ubatch_size: u32,
    /// -1 = let llama.cpp decide.
    pub threads: i32,
    pub flash_attn: String,
    pub cache_type_k: String,
    pub cache_type_v: String,
    /// Keep all MoE expert weights on the CPU.
    pub cpu_moe: bool,
    /// Keep MoE expert weights of the first N layers on the CPU (0 = off).
    pub n_cpu_moe: u32,
    pub mlock: bool,
    pub no_mmap: bool,
    /// Multi-GPU split, e.g. `3,1`. Empty = default.
    pub tensor_split: String,
    pub main_gpu: Option<u32>,
    /// Free-memory margin in MiB that `gpu_layers = auto` keeps per device.
    pub fit_target_mib: Option<u32>,
    pub parallel: u32,
    pub host: String,
    /// 0 = pick a free port.
    pub port: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Extra llama-server arguments, shell-style quoting supported.
    pub extra_args: String,
}

impl Default for LaunchParams {
    fn default() -> Self {
        Self {
            model_path: String::new(),
            mmproj_path: None,
            vision: "auto".into(),
            device: "auto".into(),
            gpu_layers: "auto".into(),
            ctx_size: 8192,
            batch_size: 2048,
            ubatch_size: 512,
            threads: -1,
            flash_attn: "auto".into(),
            cache_type_k: "f16".into(),
            cache_type_v: "f16".into(),
            cpu_moe: false,
            n_cpu_moe: 0,
            mlock: false,
            no_mmap: false,
            tensor_split: String::new(),
            main_gpu: None,
            fit_target_mib: None,
            parallel: 1,
            host: "127.0.0.1".into(),
            port: 0,
            api_key: None,
            extra_args: String::new(),
        }
    }
}

fn is_loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

impl LaunchParams {
    pub fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(Error::Invalid(m.to_string()));
        let model = Path::new(&self.model_path);
        if !model.is_file() {
            return bad("model file does not exist");
        }
        if let Some(mm) = &self.mmproj_path {
            if !Path::new(mm).is_file() {
                return bad("mmproj file does not exist");
            }
        }
        if !matches!(self.vision.as_str(), "auto" | "gpu" | "cpu" | "defer") {
            return bad("vision must be auto, gpu, cpu or defer");
        }
        if !(self.device == "auto"
            || self.device == "cpu"
            || (!self.device.is_empty() && self.device.chars().all(|c| c.is_ascii_alphanumeric() || c == ',')))
        {
            return bad("invalid device list");
        }
        if !(self.gpu_layers == "auto" || self.gpu_layers == "all" || self.gpu_layers.parse::<u32>().is_ok()) {
            return bad("gpu_layers must be auto, all or a number");
        }
        if !matches!(self.flash_attn.as_str(), "auto" | "on" | "off") {
            return bad("flash_attn must be auto, on or off");
        }
        if !KV_TYPES.contains(&self.cache_type_k.as_str()) || !KV_TYPES.contains(&self.cache_type_v.as_str()) {
            return bad("unsupported KV cache type");
        }
        if !self.tensor_split.chars().all(|c| c.is_ascii_digit() || c == ',' || c == '.') {
            return bad("tensor_split must look like 3,1");
        }
        if self.batch_size == 0 || self.ubatch_size == 0 || self.parallel == 0 {
            return bad("batch sizes and parallel must be at least 1");
        }
        if !self.host.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '-')) || self.host.is_empty() {
            return bad("invalid host");
        }
        if !is_loopback(&self.host) && self.api_key.as_deref().map_or(true, |k| k.len() < 16) {
            return bad("listening on a non-loopback address requires an API key of at least 16 characters");
        }
        self.extra()?;
        Ok(())
    }

    fn extra(&self) -> Result<Vec<String>> {
        if self.extra_args.trim().is_empty() {
            return Ok(Vec::new());
        }
        let parts = shlex::split(&self.extra_args)
            .ok_or_else(|| Error::Invalid("custom arguments: unbalanced quotes".into()))?;
        for p in &parts {
            let flag = p.split('=').next().unwrap_or(p);
            if RESERVED_FLAGS.contains(&flag) {
                return Err(Error::Invalid(format!("custom arguments: {flag} is managed by RunLlama and cannot be overridden")));
            }
            if p.contains('\0') {
                return Err(Error::Invalid("custom arguments contain a NUL byte".into()));
            }
        }
        Ok(parts)
    }

    /// Argument vector for llama-server (without the executable). The API key
    /// is passed through the environment, never on the command line.
    pub fn build_args(&self, port: u16) -> Result<Vec<String>> {
        self.validate()?;
        let mut a: Vec<String> = Vec::new();
        let mut push = |k: &str, v: String| {
            a.push(k.to_string());
            a.push(v);
        };
        push("-m", self.model_path.clone());
        if let Some(mm) = self.mmproj_path.as_ref().filter(|_| self.vision != "defer") {
            push("--mmproj", mm.clone());
        }
        push("--host", self.host.clone());
        push("--port", port.to_string());
        match self.device.as_str() {
            "auto" => {}
            "cpu" => push("--device", "none".into()),
            d => push("--device", d.to_string()),
        }
        if self.device == "cpu" {
            push("-ngl", "0".into());
        } else {
            push("-ngl", self.gpu_layers.clone());
        }
        push("-c", self.ctx_size.to_string());
        push("-b", self.batch_size.to_string());
        push("-ub", self.ubatch_size.to_string());
        if self.threads > 0 {
            push("-t", self.threads.to_string());
        }
        push("-fa", self.flash_attn.clone());
        push("-ctk", self.cache_type_k.clone());
        push("-ctv", self.cache_type_v.clone());
        push("-np", self.parallel.to_string());
        // Trace level: includes llama.cpp's memory breakdown and layer offload report.
        push("-lv", "4".into());
        if let Some(t) = self.fit_target_mib {
            push("--fit-target", t.to_string());
        }
        if !self.tensor_split.is_empty() {
            push("-ts", self.tensor_split.clone());
        }
        if let Some(g) = self.main_gpu {
            push("-mg", g.to_string());
        }
        if self.n_cpu_moe > 0 {
            push("--n-cpu-moe", self.n_cpu_moe.to_string());
        }
        if self.cpu_moe {
            a.push("--cpu-moe".into());
        }
        if self.mmproj_path.is_some() && self.vision == "cpu" {
            a.push("--no-mmproj-offload".into());
        }
        if self.mlock {
            a.push("--mlock".into());
        }
        if self.no_mmap {
            a.push("--no-mmap".into());
        }
        a.extend(self.extra()?);
        Ok(a)
    }
}

/// Asks llama.cpp's own `llama-fit-params` (shipped next to llama-server)
/// where the weights would go for these settings, with `target_mib` of VRAM
/// kept free. Returns the fitted arguments it prints (e.g. `-c 16384 -ngl 41
/// -ot ...`), or None when the tool is missing, fails or takes too long.
pub fn fit_preview(server_exe: &Path, p: &LaunchParams, target_mib: u64) -> Option<String> {
    let dir = server_exe.parent()?;
    let tool = ["llama-fit-params.exe", "llama-fit-params"].iter().map(|n| dir.join(n)).find(|t| t.is_file())?;
    let mut cmd = crate::quiet_command(&tool);
    cmd.args(["-m", &p.model_path, "-c", &p.ctx_size.to_string(), "-fa", &p.flash_attn, "-ctk", &p.cache_type_k, "-ctv", &p.cache_type_v])
        .args(["-b", &p.batch_size.to_string(), "-ub", &p.ubatch_size.to_string(), "-np", &p.parallel.to_string()])
        .args(["--fit-target", &target_mib.to_string()]);
    match p.device.as_str() {
        "auto" => {}
        "cpu" => {
            cmd.args(["--device", "none"]);
        }
        d => {
            cmd.args(["--device", d]);
        }
    }
    if p.gpu_layers != "auto" {
        cmd.args(["-ngl", &p.gpu_layers]);
    }
    if !p.tensor_split.is_empty() {
        cmd.args(["-ts", &p.tensor_split]);
    }
    if let Some(g) = p.main_gpu {
        cmd.args(["-mg", &g.to_string()]);
    }
    if p.n_cpu_moe > 0 {
        cmd.args(["--n-cpu-moe", &p.n_cpu_moe.to_string()]);
    }
    if p.cpu_moe {
        cmd.arg("--cpu-moe");
    }
    cmd.current_dir(dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) | Err(_) => return None,
            Ok(None) if started.elapsed() > Duration::from_secs(30) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    let mut out = String::new();
    std::io::Read::read_to_string(child.stdout.as_mut()?, &mut out).ok()?;
    out.lines().map(str::trim).filter(|l| !l.is_empty()).last().map(str::to_string)
}

/// Whether loading the vision projector would change where llama.cpp puts
/// the model's weights.
///
/// Errs on the side of "yes": llama-fit-params (build 12125) budgets a larger
/// compute buffer than llama-server itself (measured 509 vs 78 MiB for
/// Qwen3.5-4B at -c 4096), so a model that would just fit together with its
/// projector can be reported as not fitting. That only costs one reload when
/// the first image is sent; the opposite mistake would slow every token. llama-server raises the free-memory target of its
/// automatic fit by the projector's estimated worst-case use, so the same is
/// done here: one fit with the normal target, one with the target raised by
/// the projector, both run by llama.cpp itself. Some(true) = the projector
/// costs offload; None = could not tell (tool missing or failed).
pub fn mmproj_costs_offload(server_exe: &Path, p: &LaunchParams) -> Option<bool> {
    let mm = p.mmproj_path.as_ref()?;
    let mm_mib = std::fs::metadata(mm).ok()?.len() / (1024 * 1024);
    // Measured: 641 MiB file -> 889 MiB estimate, 858 MiB file -> 1131 MiB.
    let mm_need = mm_mib + 280;
    let base = p.fit_target_mib.map(u64::from).unwrap_or(1024);
    // One after the other: each run creates a CUDA context, which would change
    // the free memory the other one sees.
    let a = fit_preview(server_exe, p, base)?;
    let b = fit_preview(server_exe, p, base + mm_need)?;
    Some(a != b)
}

fn quote(arg: &str) -> String {
    if !arg.is_empty() && arg.chars().all(|c| c.is_ascii_alphanumeric() || "-_./\\:=,".contains(c)) {
        arg.to_string()
    } else {
        format!("\"{}\"", arg.replace('"', "\\\""))
    }
}

/// Human-readable command line for display.
pub fn command_line(exe: &Path, args: &[String]) -> String {
    std::iter::once(exe.to_string_lossy().into_owned())
        .chain(args.iter().cloned())
        .map(|a| quote(&a))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn free_port() -> Result<u16> {
    let l = TcpListener::bind(("127.0.0.1", 0))?;
    Ok(l.local_addr()?.port())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfo {
    pub pid: u32,
    pub host: String,
    pub port: u16,
    pub base_url: String,
    pub model_path: String,
    pub model_name: String,
    pub server_exe: String,
    pub command_line: String,
    /// `loading` or `ready`.
    pub status: String,
    /// Measured wall time from process start until `/health` reported ready.
    pub load_ms: Option<u64>,
    /// Context size reported by the running server.
    pub n_ctx: Option<u32>,
    /// e.g. `37/37`, parsed from the llama.cpp load log.
    pub offloaded_layers: Option<String>,
    pub multimodal: bool,
    pub has_api_key: bool,
    pub started_at: String,
    pub params: LaunchParams,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaunchFailure {
    /// `invalid`, `spawn`, `oom`, `exit`, `timeout`, `stopped`.
    pub kind: String,
    pub message: String,
    pub exit_code: Option<i32>,
    pub command_line: String,
    pub log_tail: Vec<String>,
}

impl std::fmt::Display for LaunchFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.kind, self.message)
    }
}

const OOM_MARKERS: &[&str] = &[
    "out of memory",
    "outofmemory",
    "failed to allocate",
    "unable to allocate",
    "cudamalloc failed",
    "erroroutofdevicememory",
    "insufficient memory",
    "not enough memory",
    "bad_alloc",
];

pub fn looks_like_oom(lines: &[String]) -> bool {
    lines.iter().any(|l| {
        let l = l.to_lowercase();
        OOM_MARKERS.iter().any(|m| l.contains(m))
    })
}

type LogSink = Arc<dyn Fn(&str) + Send + Sync>;
type StateSink = Arc<dyn Fn(&ModelState) + Send + Sync>;

/// The one description of what the model runtime is doing. Every front end
/// (GUI pages, CLI) reads this instead of keeping its own idea of the state.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelState {
    /// `idle`, `loading`, `ready`, `unloading` or `failed`.
    pub phase: String,
    /// Increases with every change, so stale updates can be ignored.
    pub seq: u64,
    pub model_path: Option<String>,
    pub model_name: Option<String>,
    /// Present once the process exists (`loading`) and while it runs (`ready`).
    pub info: Option<ServerInfo>,
    /// Why the last load failed (`failed` only).
    pub failure: Option<LaunchFailure>,
    /// The requested launch parameters without the API key, for retrying.
    pub params: Option<LaunchParams>,
    /// What llama.cpp last reported doing while loading: `stopping_previous`,
    /// `starting`, `fit`, `tensors`, `context`, `warmup`, `mmproj`. Taken from
    /// real log lines; llama.cpp does not report a percentage.
    pub stage: Option<String>,
    /// Unix time in milliseconds when the current load was requested.
    pub load_started_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadRequest {
    Started,
    /// The same model with the same settings is already running: nothing was restarted.
    AlreadyLoaded,
    /// The same model with the same settings is already being loaded.
    AlreadyLoading,
}

#[derive(Debug, Clone, Copy)]
pub struct LoadOptions {
    pub timeout: Duration,
    /// Generate a random API key when the caller did not set one.
    pub auto_api_key: bool,
}

struct Shared {
    child: Option<Child>,
    api_key: Option<String>,
    /// Identifies the current load. Anything that replaces or cancels it bumps
    /// this, and the superseded background task then leaves the state alone.
    generation: u64,
    state: ModelState,
}

struct Inner {
    shared: Mutex<Shared>,
    log: Arc<Mutex<VecDeque<String>>>,
    log_sink: Mutex<Option<LogSink>>,
    state_sink: Mutex<Option<StateSink>>,
    changed: tokio::sync::watch::Sender<u64>,
    http: reqwest::Client,
}

/// Owns the single llama-server process. Cheap to clone; all clones share it.
#[derive(Clone)]
pub struct ModelManager {
    inner: Arc<Inner>,
}

/// Earlier name, kept for the CLI.
pub type ServerManager = ModelManager;

impl Default for ModelManager {
    fn default() -> Self {
        Self::new()
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn kill_and_reap(mut child: Child) {
    crate::instances::unregister(child.id());
    let _ = child.kill();
    // Returns once the process is gone, which is when the OS and the GPU
    // driver have released its memory.
    let _ = child.wait();
}

/// Load stage named by a llama.cpp log line, if the line marks one.
fn stage_of(line: &str) -> Option<&'static str> {
    const MARKERS: &[(&str, &str)] = &[
        ("fitting params to device memory", "fit"),
        ("load_tensors: loading model tensors", "tensors"),
        ("llama_context: n_ctx ", "context"),
        ("warming up the model", "warmup"),
        ("clip_ctx:", "mmproj"),
    ];
    MARKERS.iter().find(|(m, _)| line.contains(m)).map(|(_, s)| *s)
}

impl Inner {
    /// Publishes the state after a change made under the lock.
    fn commit(&self, mut sh: std::sync::MutexGuard<'_, Shared>) {
        sh.state.seq += 1;
        let st = sh.state.clone();
        drop(sh);
        let sink = self.state_sink.lock().unwrap().clone();
        if let Some(s) = sink {
            s(&st);
        }
        self.changed.send_replace(st.seq);
    }

    fn push_log(&self, line: &str) {
        let mut l = self.log.lock().unwrap();
        if l.len() >= LOG_CAPACITY {
            l.pop_front();
        }
        l.push_back(line.to_string());
    }

    fn log_tail(&self, n: usize) -> Vec<String> {
        let log = self.log.lock().unwrap();
        log.iter().skip(log.len().saturating_sub(n)).cloned().collect()
    }

    fn failure(&self, kind: &str, message: String, exit_code: Option<i32>, cmd: &str) -> LaunchFailure {
        LaunchFailure {
            kind: kind.to_string(),
            message,
            exit_code,
            command_line: cmd.to_string(),
            log_tail: self.log_tail(60),
        }
    }

    /// Ends load `generation` as failed, unless it was replaced or cancelled meanwhile.
    fn fail(&self, generation: u64, f: LaunchFailure) {
        let mut sh = self.shared.lock().unwrap();
        if sh.generation != generation {
            return;
        }
        let child = sh.child.take();
        sh.api_key = None;
        sh.state.phase = "failed".into();
        sh.state.info = None;
        sh.state.stage = None;
        sh.state.failure = Some(f);
        self.commit(sh);
        if let Some(c) = child {
            kill_and_reap(c);
        }
    }

    fn spawn_reader<R: std::io::Read + Send + 'static>(self: &Arc<Self>, stream: R, generation: u64) {
        let log = self.log.clone();
        let sink = self.log_sink.lock().unwrap().clone();
        let weak = Arc::downgrade(self);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stream);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&buf);
                        let line = line.trim_end_matches(['\r', '\n']);
                        if line.is_empty() {
                            continue;
                        }
                        {
                            let mut l = log.lock().unwrap();
                            if l.len() >= LOG_CAPACITY {
                                l.pop_front();
                            }
                            l.push_back(line.to_string());
                        }
                        if let Some(s) = &sink {
                            s(line);
                        }
                        let stage = stage_of(line);
                        let offloaded = parse_offloaded(line);
                        if stage.is_some() || offloaded.is_some() {
                            let Some(inner) = weak.upgrade() else { break };
                            let mut sh = inner.shared.lock().unwrap();
                            if sh.generation == generation && sh.state.phase == "loading" {
                                if let Some(s) = stage {
                                    sh.state.stage = Some(s.to_string());
                                }
                                if let (Some(o), Some(i)) = (offloaded, sh.state.info.as_mut()) {
                                    i.offloaded_layers = Some(o);
                                }
                                inner.commit(sh);
                            }
                        }
                    }
                }
            }
        });
    }
}

struct LoadJob {
    generation: u64,
    previous: Option<Child>,
    exe: PathBuf,
    args: Vec<String>,
    cmd_line: String,
    params: LaunchParams,
    port: u16,
    timeout: Duration,
    started: Instant,
}

impl ModelManager {
    pub fn new() -> Self {
        let (changed, _) = tokio::sync::watch::channel(0);
        Self {
            inner: Arc::new(Inner {
                shared: Mutex::new(Shared {
                    child: None,
                    api_key: None,
                    generation: 0,
                    state: ModelState { phase: "idle".into(), ..Default::default() },
                }),
                log: Arc::new(Mutex::new(VecDeque::with_capacity(LOG_CAPACITY))),
                log_sink: Mutex::new(None),
                state_sink: Mutex::new(None),
                changed,
                http: reqwest::Client::builder()
                    .no_proxy()
                    .pool_idle_timeout(std::time::Duration::from_secs(4))
                    .build()
                    .unwrap_or_else(|_| reqwest::Client::new()),
            }),
        }
    }

    /// Called for every raw llama.cpp log line.
    pub fn set_log_sink(&self, sink: impl Fn(&str) + Send + Sync + 'static) {
        *self.inner.log_sink.lock().unwrap() = Some(Arc::new(sink));
    }

    /// Called after every state change, outside the internal lock.
    pub fn set_state_sink(&self, sink: impl Fn(&ModelState) + Send + Sync + 'static) {
        *self.inner.state_sink.lock().unwrap() = Some(Arc::new(sink));
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.inner.http
    }

    pub fn log_lines(&self) -> Vec<String> {
        self.inner.log.lock().unwrap().iter().cloned().collect()
    }

    /// Current state. Also notices a server that died after it was ready
    /// (crash, out of memory during generation) and reports it as `failed`.
    /// A process that is still loading is left to its load task, which reads
    /// the exit code and the log.
    pub fn state(&self) -> ModelState {
        let mut sh = self.inner.shared.lock().unwrap();
        if sh.state.phase == "ready" {
            let exit = sh.child.as_mut().and_then(|c| c.try_wait().ok().flatten());
            if let Some(status) = exit {
                if let Some(c) = sh.child.take() {
                    crate::instances::unregister(c.id());
                }
                sh.api_key = None;
                let cmd = sh.state.info.take().map(|i| i.command_line).unwrap_or_default();
                let tail = self.inner.log_tail(200);
                let oom = looks_like_oom(&tail);
                let msg = if oom {
                    "llama-server ran out of memory and exited".to_string()
                } else {
                    format!("llama-server exited unexpectedly (exit code {:?})", status.code())
                };
                sh.state.phase = "failed".into();
                sh.state.failure = Some(self.inner.failure(if oom { "oom" } else { "crashed" }, msg, status.code(), &cmd));
                let st = sh.state.clone();
                self.inner.commit(sh);
                return ModelState { seq: st.seq + 1, ..st };
            }
        }
        sh.state.clone()
    }

    /// The running (or starting) server, if any.
    pub fn info(&self) -> Option<ServerInfo> {
        self.state().info
    }

    pub fn api_key(&self) -> Option<String> {
        self.inner.shared.lock().unwrap().api_key.clone()
    }

    /// Cancels a load in progress or unloads the model, and returns once the
    /// process has exited. Returns false when there was nothing to stop.
    pub fn stop(&self) -> bool {
        let inner = &self.inner;
        let (child, generation) = {
            let mut sh = inner.shared.lock().unwrap();
            let child = sh.child.take();
            let busy = matches!(sh.state.phase.as_str(), "loading" | "ready" | "unloading");
            if child.is_none() && !busy {
                if sh.state.phase == "failed" {
                    let seq = sh.state.seq;
                    sh.state = ModelState { phase: "idle".into(), seq, ..Default::default() };
                    inner.commit(sh);
                }
                return false;
            }
            sh.generation += 1;
            sh.api_key = None;
            sh.state.phase = "unloading".into();
            sh.state.stage = None;
            sh.state.info = None;
            let generation = sh.generation;
            inner.commit(sh);
            (child, generation)
        };
        if let Some(c) = child {
            kill_and_reap(c);
        }
        let mut sh = inner.shared.lock().unwrap();
        if sh.generation == generation {
            let seq = sh.state.seq;
            sh.state = ModelState { phase: "idle".into(), seq, ..Default::default() };
            inner.commit(sh);
        }
        true
    }

    /// Asks for a model to be loaded and returns at once; the work happens on
    /// a background task and is reported through [`ModelManager::state`].
    ///
    /// * The request is validated before anything running is touched.
    /// * The same model with the same settings is never loaded twice.
    /// * A different request replaces the current one: the old process is
    ///   killed and reaped before the new one starts, so two models never hold
    ///   VRAM at the same time.
    ///
    /// Must be called from within a Tokio runtime.
    pub fn request_load(
        &self,
        server_exe: &Path,
        mut params: LaunchParams,
        opts: LoadOptions,
    ) -> std::result::Result<LoadRequest, LaunchFailure> {
        let inner = &self.inner;
        if params.api_key.as_deref() == Some("") {
            params.api_key = None;
        }
        let invalid = |e: Error| LaunchFailure {
            kind: "invalid".into(),
            message: e.to_string(),
            exit_code: None,
            command_line: String::new(),
            log_tail: vec![],
        };
        if !server_exe.is_file() {
            return Err(invalid(Error::Backend(format!(
                "llama-server not found at {}",
                server_exe.display()
            ))));
        }
        let port = if params.port == 0 { free_port().map_err(invalid)? } else { params.port };
        let args = params.build_args(port).map_err(invalid)?;
        let cmd_line = command_line(server_exe, &args);
        let mut display_params = params.clone();
        display_params.api_key = None;
        // Never load a model a second time when another RunLlama process
        // (the desktop app or the CLI) already has it loaded.
        if let Some(other) = crate::instances::loaded_elsewhere(&params.model_path) {
            return Err(LaunchFailure {
                kind: "loaded_elsewhere".into(),
                message: format!(
                    "this model is already loaded by RunLlama {} (pid {}) at {}; use that instance or unload it there first",
                    if other.owner.kind == "gui" { "desktop app" } else { "CLI" },
                    other.owner.pid,
                    other.base_url
                ),
                exit_code: None,
                command_line: String::new(),
                log_tail: vec![],
            });
        }

        let mut sh = inner.shared.lock().unwrap();
        let same = sh.state.params.as_ref() == Some(&display_params)
            && (params.api_key.is_none() || params.api_key == sh.api_key || sh.state.phase == "loading" && sh.api_key.is_none());
        match sh.state.phase.as_str() {
            "ready" if same => return Ok(LoadRequest::AlreadyLoaded),
            "loading" if same => return Ok(LoadRequest::AlreadyLoading),
            _ => {}
        }
        if opts.auto_api_key && params.api_key.is_none() {
            params.api_key = Some(format!("rl-{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple()));
        }
        sh.generation += 1;
        let previous = sh.child.take();
        sh.api_key = None;
        let seq = sh.state.seq;
        sh.state = ModelState {
            phase: "loading".into(),
            seq,
            model_path: Some(params.model_path.clone()),
            model_name: Path::new(&params.model_path).file_stem().map(|s| s.to_string_lossy().into_owned()),
            info: None,
            failure: None,
            params: Some(display_params),
            stage: Some(if previous.is_some() { "stopping_previous" } else { "starting" }.into()),
            load_started_ms: Some(now_ms()),
        };
        let job = LoadJob {
            generation: sh.generation,
            previous,
            exe: server_exe.to_path_buf(),
            args,
            cmd_line,
            params,
            port,
            timeout: opts.timeout,
            started: Instant::now(),
        };
        inner.log.lock().unwrap().clear();
        inner.commit(sh);
        tokio::spawn(run_load(inner.clone(), job));
        Ok(LoadRequest::Started)
    }

    /// Loads a model and waits until it is ready (or failed, or was cancelled).
    pub async fn start(
        &self,
        server_exe: &Path,
        params: LaunchParams,
        timeout: Duration,
    ) -> std::result::Result<ServerInfo, LaunchFailure> {
        let mut rx = self.inner.changed.subscribe();
        self.request_load(server_exe, params, LoadOptions { timeout, auto_api_key: false })?;
        loop {
            let st = self.state();
            match st.phase.as_str() {
                "ready" => {
                    if let Some(i) = st.info {
                        return Ok(i);
                    }
                }
                "failed" => {
                    if let Some(f) = st.failure {
                        return Err(f);
                    }
                }
                "idle" => return Err(self.inner.failure("stopped", "start was cancelled".into(), None, "")),
                _ => {}
            }
            if rx.changed().await.is_err() {
                return Err(self.inner.failure("stopped", "model manager was dropped".into(), None, ""));
            }
        }
    }
}

/// The background half of [`ModelManager::request_load`].
async fn run_load(inner: Arc<Inner>, job: LoadJob) {
    let LoadJob { generation, previous, exe, args, cmd_line, params, port, timeout, started } = job;
    let superseded = |inner: &Inner| inner.shared.lock().unwrap().generation != generation;

    // 1. Release the previous model completely before allocating the next one.
    if let Some(old) = previous {
        let _ = tokio::task::spawn_blocking(move || kill_and_reap(old)).await;
    }
    if superseded(&inner) {
        return;
    }

    // 2. Start llama-server.
    let mut cmd = quiet_command(&exe);
    cmd.args(&args)
        .current_dir(exe.parent().unwrap_or(Path::new(".")))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Never let the server fetch anything from the network on its own.
        .env("LLAMA_ARG_OFFLINE", "1");
    if let Some(k) = &params.api_key {
        cmd.env("LLAMA_API_KEY", k);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let f = inner.failure("spawn", format!("could not start llama-server: {e}"), None, &cmd_line);
            return inner.fail(generation, f);
        }
    };
    if !crate::procjob::adopt(&child) {
        inner.push_log("[RunLlama] warning: could not tie llama-server to RunLlama; it may keep running if RunLlama crashes");
    }
    if let Some(o) = child.stdout.take() {
        inner.spawn_reader(o, generation);
    }
    if let Some(e) = child.stderr.take() {
        inner.spawn_reader(e, generation);
    }

    let connect_host = if is_loopback(&params.host) || params.host == "0.0.0.0" || params.host == "::" {
        "127.0.0.1".to_string()
    } else {
        params.host.clone()
    };
    let base_url = format!("http://{connect_host}:{port}");
    {
        let mut sh = inner.shared.lock().unwrap();
        if sh.generation != generation {
            drop(sh);
            kill_and_reap(child);
            return;
        }
        let info = ServerInfo {
            pid: child.id(),
            host: params.host.clone(),
            port,
            base_url: base_url.clone(),
            model_path: params.model_path.clone(),
            model_name: sh.state.model_name.clone().unwrap_or_default(),
            server_exe: exe.to_string_lossy().into_owned(),
            command_line: cmd_line.clone(),
            status: "loading".into(),
            load_ms: None,
            n_ctx: None,
            offloaded_layers: None,
            multimodal: params.mmproj_path.is_some() && params.vision != "defer",
            has_api_key: params.api_key.is_some(),
            started_at: crate::db::now(),
            params: sh.state.params.clone().unwrap_or_default(),
        };
        sh.child = Some(child);
        sh.api_key = params.api_key.clone();
        sh.state.info = Some(info);
        if sh.state.stage.as_deref() == Some("stopping_previous") {
            sh.state.stage = Some("starting".into());
        }
        inner.commit(sh);
    }

    // 3. Wait until the model is loaded, the process exits, or the load is cancelled.
    let health = format!("{base_url}/health");
    loop {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let exit = {
            let mut sh = inner.shared.lock().unwrap();
            if sh.generation != generation {
                return;
            }
            match sh.child.as_mut().map(|c| c.try_wait()) {
                Some(Ok(Some(status))) => {
                    sh.child = None;
                    Some(status.code())
                }
                Some(_) => None,
                None => return,
            }
        };
        if let Some(code) = exit {
            // Give the reader threads a moment to drain the pipes.
            tokio::time::sleep(Duration::from_millis(200)).await;
            let oom = looks_like_oom(&inner.log_tail(200));
            let msg = if oom {
                "llama-server ran out of memory while loading the model".to_string()
            } else {
                format!("llama-server exited during load (exit code {code:?})")
            };
            let f = inner.failure(if oom { "oom" } else { "exit" }, msg, code, &cmd_line);
            return inner.fail(generation, f);
        }
        if started.elapsed() > timeout {
            let f = inner.failure("timeout", format!("model did not finish loading within {}s", timeout.as_secs()), None, &cmd_line);
            return inner.fail(generation, f);
        }
        let mut req = inner.http.get(&health).timeout(Duration::from_secs(2));
        if let Some(k) = &params.api_key {
            req = req.bearer_auth(k);
        }
        if let Ok(resp) = req.send().await {
            if resp.status().is_success() {
                break;
            }
        }
    }
    let load_ms = started.elapsed().as_millis() as u64;

    // 4. Ask the server what it actually configured.
    let mut n_ctx = None;
    let mut req = inner.http.get(format!("{base_url}/props")).timeout(Duration::from_secs(5));
    if let Some(k) = &params.api_key {
        req = req.bearer_auth(k);
    }
    if let Ok(resp) = req.send().await {
        if let Ok(v) = resp.json::<serde_json::Value>().await {
            n_ctx = v
                .pointer("/default_generation_settings/n_ctx")
                .and_then(|x| x.as_u64())
                .map(|x| x as u32);
        }
    }
    let offloaded = inner.log.lock().unwrap().iter().rev().find_map(|l| parse_offloaded(l));

    let mut sh = inner.shared.lock().unwrap();
    if sh.generation != generation {
        return;
    }
    if let Some(i) = sh.state.info.as_mut() {
        i.status = "ready".into();
        i.load_ms = Some(load_ms);
        i.n_ctx = n_ctx;
        if offloaded.is_some() {
            i.offloaded_layers = offloaded;
        }
    }
    sh.state.phase = "ready".into();
    sh.state.stage = None;
    let ready = sh.state.info.clone();
    inner.commit(sh);
    if let Some(i) = ready {
        let _ = crate::instances::register(&i, params.api_key.as_deref());
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(c) = self.shared.get_mut().ok().and_then(|sh| sh.child.take()) {
            kill_and_reap(c);
        }
    }
}

/// `load_tensors: offloaded 37/37 layers to GPU` -> `37/37`.
pub fn parse_offloaded(line: &str) -> Option<String> {
    let i = line.find("offloaded ")?;
    let rest = &line[i + "offloaded ".len()..];
    let frac = rest.split_whitespace().next()?;
    let (a, b) = frac.split_once('/')?;
    (a.parse::<u32>().is_ok() && b.parse::<u32>().is_ok() && rest.contains("layers")).then(|| frac.to_string())
}

/// Picks the llama-server to use: explicit path, else the best detected install.
pub fn resolve_server_exe(explicit: Option<&str>, detected: &[crate::backends::LlamaInstall]) -> Option<PathBuf> {
    if let Some(p) = explicit.filter(|p| !p.is_empty()) {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    detected.first().map(|i| PathBuf::from(&i.server_exe))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params() -> LaunchParams {
        LaunchParams {
            model_path: std::env::current_exe().unwrap().to_string_lossy().into_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn default_args_bind_loopback() {
        let a = params().build_args(8123).unwrap();
        let i = a.iter().position(|x| x == "--host").unwrap();
        assert_eq!(a[i + 1], "127.0.0.1");
        assert!(a.windows(2).any(|w| w[0] == "-ngl" && w[1] == "auto"));
    }

    #[test]
    fn vision_modes() {
        let mut p = params();
        p.mmproj_path = Some(p.model_path.clone());
        let has = |p: &LaunchParams, f: &str| p.build_args(1).unwrap().iter().any(|x| x == f);
        for (v, mm, cpu) in [("auto", true, false), ("gpu", true, false), ("cpu", true, true), ("defer", false, false)] {
            p.vision = v.into();
            assert_eq!(has(&p, "--mmproj"), mm, "{v}");
            assert_eq!(has(&p, "--no-mmproj-offload"), cpu, "{v}");
        }
        p.vision = "x".into();
        assert!(p.build_args(1).is_err());
    }

    #[test]
    fn lan_requires_api_key() {
        let mut p = params();
        p.host = "0.0.0.0".into();
        assert!(p.build_args(1).is_err());
        p.api_key = Some("0123456789abcdef0123".into());
        let a = p.build_args(1).unwrap();
        assert!(!a.iter().any(|x| x.contains("0123456789abcdef")), "key must not be on the command line");
    }

    #[test]
    fn reserved_flags_rejected_in_extra_args() {
        let mut p = params();
        p.extra_args = "--host 0.0.0.0".into();
        assert!(p.build_args(1).is_err());
        p.extra_args = "--model-url=http://x/y.gguf".into();
        assert!(p.build_args(1).is_err());
        p.extra_args = "--mlock \"--chat-template-file\" 'a b.jinja'".into();
        let a = p.build_args(1).unwrap();
        assert_eq!(a.last().unwrap(), "a b.jinja");
    }

    #[test]
    fn shell_metacharacters_stay_single_arguments() {
        let mut p = params();
        p.extra_args = "--alias \"x; rm -rf / && echo\"".into();
        let a = p.build_args(1).unwrap();
        assert_eq!(a.last().unwrap(), "x; rm -rf / && echo");
    }

    #[test]
    fn load_stages_come_from_real_log_lines() {
        assert_eq!(stage_of("0.05.946 I load_tensors: loading model tensors, this can take a while... (load_mode = mmap)"), Some("tensors"));
        assert_eq!(stage_of("0.09.422 I cmn  common_init_: warming up the model with an empty run - please wait ..."), Some("warmup"));
        assert_eq!(stage_of("0.09.364 I llama_context: n_ctx                 = 8192"), Some("context"));
        assert_eq!(stage_of("main: server is listening"), None);
    }

    #[tokio::test]
    async fn invalid_request_leaves_state_untouched() {
        let m = ModelManager::new();
        let mut p = params();
        p.model_path = "Z:/definitely/missing.gguf".into();
        let exe = std::env::current_exe().unwrap();
        let opts = LoadOptions { timeout: Duration::from_secs(1), auto_api_key: false };
        assert_eq!(m.request_load(&exe, p, opts).unwrap_err().kind, "invalid");
        let st = m.state();
        assert_eq!(st.phase, "idle");
        assert_eq!(st.seq, 0);
        assert!(!m.stop());
    }

    #[test]
    fn oom_and_offload_parsing() {
        assert!(looks_like_oom(&["ggml_backend_cuda_buffer_type_alloc_buffer: allocating 5000.00 MiB on device 0: cudaMalloc failed: out of memory".into()]));
        assert!(!looks_like_oom(&["main: server is listening".into()]));
        assert_eq!(parse_offloaded("load_tensors: offloaded 37/37 layers to GPU").as_deref(), Some("37/37"));
    }
}
