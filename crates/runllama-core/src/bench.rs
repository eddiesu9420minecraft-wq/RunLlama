//! Real benchmark: runs actual completions against the loaded model while a
//! sampler records hardware counters. No value in the result is synthesised.

use crate::chat::{self, ChatStats, Sampling};
use crate::hardware::{Monitor, Snapshot};
use crate::server::ServerInfo;
use crate::Result;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::Notify;

pub const DEFAULT_PROMPT: &str = "Write a detailed, well-structured explanation of how a transformer language model generates text, covering tokenization, embeddings, attention, the feed-forward layers and sampling. Use several paragraphs.";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BenchConfig {
    pub prompt: String,
    pub max_tokens: i32,
    pub runs: u32,
    /// One short untimed request first so the first timed run is not paying one-off warm-up costs.
    pub warmup: bool,
}

impl Default for BenchConfig {
    fn default() -> Self {
        Self {
            prompt: DEFAULT_PROMPT.to_string(),
            max_tokens: 256,
            runs: 3,
            warmup: true,
        }
    }
}

/// Peak / average hardware readings observed while the benchmark ran.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HardwareUsage {
    pub samples: u32,
    pub gpu_name: Option<String>,
    pub vram_total: Option<u64>,
    /// Dedicated (physical) VRAM used by the llama-server process, peak.
    pub proc_vram_dedicated_peak: Option<u64>,
    /// Shared GPU memory (system RAM) used by the llama-server process, peak.
    pub proc_vram_shared_peak: Option<u64>,
    /// Adapter-wide dedicated usage (all processes), peak.
    pub gpu_dedicated_peak: Option<u64>,
    pub gpu_shared_peak: Option<u64>,
    pub proc_ram_peak: Option<u64>,
    pub cpu_percent_avg: Option<f32>,
    pub proc_cpu_percent_avg: Option<f32>,
    pub gpu_util_avg: Option<f32>,
    pub gpu_util_peak: Option<f32>,
    pub gpu_temp_peak: Option<f32>,
    pub gpu_power_avg: Option<f32>,
    pub gpu_power_peak: Option<f32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BenchSummary {
    pub runs: u32,
    pub prompt_tps_avg: Option<f64>,
    pub gen_tps_avg: Option<f64>,
    pub gen_tps_min: Option<f64>,
    pub gen_tps_max: Option<f64>,
    pub ttft_ms_avg: Option<f64>,
    pub gen_tokens_total: u64,
    pub total_ms: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchResult {
    pub runllama_version: String,
    pub started_at: String,
    pub model_path: String,
    pub model_name: String,
    pub command_line: String,
    pub load_ms: Option<u64>,
    pub n_ctx: Option<u32>,
    pub offloaded_layers: Option<String>,
    pub config: BenchConfig,
    pub runs: Vec<ChatStats>,
    pub summary: BenchSummary,
    pub hardware: HardwareUsage,
    pub cpu_name: String,
    pub ram_total: u64,
}

#[derive(Default)]
struct Acc {
    n: u32,
    cpu: f32,
    proc_cpu: f32,
    proc_cpu_n: u32,
    util: f32,
    util_n: u32,
    power: f32,
    power_n: u32,
    usage: HardwareUsage,
}

fn max_opt<T: PartialOrd + Copy>(cur: &mut Option<T>, new: Option<T>) {
    if let Some(n) = new {
        if cur.map_or(true, |c| n > c) {
            *cur = Some(n);
        }
    }
}

impl Acc {
    fn add(&mut self, s: &Snapshot) {
        self.n += 1;
        self.cpu += s.cpu_percent;
        if let Some(g) = s.primary_gpu() {
            self.usage.gpu_name = Some(g.name.clone());
            self.usage.vram_total = Some(g.dedicated_total);
            max_opt(&mut self.usage.gpu_dedicated_peak, g.dedicated_used);
            max_opt(&mut self.usage.gpu_shared_peak, g.shared_used);
            max_opt(&mut self.usage.gpu_util_peak, g.util_percent);
            max_opt(&mut self.usage.gpu_temp_peak, g.temp_c);
            max_opt(&mut self.usage.gpu_power_peak, g.power_w);
            if let Some(u) = g.util_percent {
                self.util += u;
                self.util_n += 1;
            }
            if let Some(p) = g.power_w {
                self.power += p;
                self.power_n += 1;
            }
        }
        if let Some(p) = &s.process {
            max_opt(&mut self.usage.proc_vram_dedicated_peak, p.gpu_dedicated);
            max_opt(&mut self.usage.proc_vram_shared_peak, p.gpu_shared);
            max_opt(&mut self.usage.proc_ram_peak, Some(p.rss));
            self.proc_cpu += p.cpu_percent;
            self.proc_cpu_n += 1;
        }
    }

    fn finish(mut self) -> HardwareUsage {
        self.usage.samples = self.n;
        if self.n > 0 {
            self.usage.cpu_percent_avg = Some(self.cpu / self.n as f32);
        }
        if self.proc_cpu_n > 0 {
            self.usage.proc_cpu_percent_avg = Some(self.proc_cpu / self.proc_cpu_n as f32);
        }
        if self.util_n > 0 {
            self.usage.gpu_util_avg = Some(self.util / self.util_n as f32);
        }
        if self.power_n > 0 {
            self.usage.gpu_power_avg = Some(self.power / self.power_n as f32);
        }
        self.usage
    }
}

/// Samples hardware counters for one llama-server process on its own thread
/// (counter reads are blocking calls) until [`HwSampler::finish`].
pub struct HwSampler {
    stop: Arc<AtomicBool>,
    acc: Arc<Mutex<Acc>>,
    base: Arc<Mutex<(String, u64)>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl HwSampler {
    pub fn start(pid: u32) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let acc = Arc::new(Mutex::new(Acc::default()));
        let base = Arc::new(Mutex::new((String::new(), 0u64)));
        let handle = {
            let (stop, acc, base) = (stop.clone(), acc.clone(), base.clone());
            std::thread::spawn(move || {
                let mut mon = Monitor::new();
                std::thread::sleep(Duration::from_millis(200));
                while !stop.load(Ordering::Relaxed) {
                    let snap = mon.snapshot(Some(pid));
                    {
                        let mut b = base.lock().unwrap();
                        b.0 = snap.cpu_name.clone();
                        b.1 = snap.ram_total;
                    }
                    acc.lock().unwrap().add(&snap);
                    std::thread::sleep(Duration::from_millis(400));
                }
            })
        };
        Self { stop, acc, base, handle: Some(handle) }
    }

    /// Stops sampling: (usage, CPU name, RAM total).
    pub fn finish(mut self) -> (HardwareUsage, String, u64) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        let usage = std::mem::take(&mut *self.acc.lock().unwrap()).finish();
        let (cpu, ram) = self.base.lock().unwrap().clone();
        (usage, cpu, ram)
    }
}

impl Drop for HwSampler {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn avg(v: &[f64]) -> Option<f64> {
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}

pub fn summarize(runs: &[ChatStats]) -> BenchSummary {
    let gen: Vec<f64> = runs.iter().filter_map(|r| r.gen_tps).collect();
    let prompt: Vec<f64> = runs.iter().filter_map(|r| r.prompt_tps).collect();
    let ttft: Vec<f64> = runs.iter().filter_map(|r| r.ttft_ms).collect();
    BenchSummary {
        runs: runs.len() as u32,
        prompt_tps_avg: avg(&prompt),
        gen_tps_avg: avg(&gen),
        gen_tps_min: gen.iter().cloned().reduce(f64::min),
        gen_tps_max: gen.iter().cloned().reduce(f64::max),
        ttft_ms_avg: avg(&ttft),
        gen_tokens_total: runs.iter().filter_map(|r| r.gen_tokens).sum(),
        total_ms: runs.iter().map(|r| r.total_ms).sum(),
    }
}

/// Runs the benchmark against an already loaded server.
/// `progress(run_index, total_runs, stats)` is called after each timed run.
pub async fn run(
    http: &reqwest::Client,
    server: &ServerInfo,
    api_key: Option<&str>,
    config: &BenchConfig,
    cancel: Arc<Notify>,
    mut progress: impl FnMut(u32, u32, &ChatStats),
) -> Result<BenchResult> {
    let started_at = crate::db::now();
    let sampler = HwSampler::start(server.pid);

    let sampling = Sampling {
        temperature: 0.7,
        seed: 42,
        max_tokens: config.max_tokens,
        ..Default::default()
    };
    let mut runs: Vec<ChatStats> = Vec::new();
    let mut error = None;
    let mut cancelled = false;

    if config.warmup {
        let warm = Sampling { max_tokens: 4, ..sampling.clone() };
        let msgs = [json!({"role": "user", "content": "Hi"})];
        match chat::stream_chat(http, &server.base_url, api_key, &msgs, &warm, cancel.clone(), |_| {}).await {
            Ok(o) => cancelled = o.cancelled,
            Err(e) => error = Some(e),
        }
    }

    if error.is_none() && !cancelled {
        for i in 0..config.runs.max(1) {
            // A unique prefix defeats the prompt cache so prompt processing is measured every run.
            let prompt = format!("[benchmark run {} / {}]\n{}", i + 1, started_at, config.prompt);
            let msgs = [json!({"role": "user", "content": prompt})];
            match chat::stream_chat(http, &server.base_url, api_key, &msgs, &sampling, cancel.clone(), |_| {}).await {
                Ok(out) => {
                    if out.cancelled {
                        break;
                    }
                    progress(i + 1, config.runs.max(1), &out.stats);
                    runs.push(out.stats);
                }
                Err(e) => {
                    error = Some(e);
                    break;
                }
            }
        }
    }

    let (hardware, cpu_name, ram_total) = sampler.finish();
    if let Some(e) = error {
        return Err(e);
    }

    let r = BenchResult {
        runllama_version: crate::VERSION.to_string(),
        started_at,
        model_path: server.model_path.clone(),
        model_name: server.model_name.clone(),
        command_line: server.command_line.clone(),
        load_ms: server.load_ms,
        n_ctx: server.n_ctx,
        offloaded_layers: server.offloaded_layers.clone(),
        config: config.clone(),
        summary: summarize(&runs),
        runs,
        hardware,
        cpu_name,
        ram_total,
    };
    // Every measured run is also kept as a file in vault://benchmarks/.
    let _ = crate::autotune::save_to_storage("benchmark", &r);
    Ok(r)
}

fn csv_cell(v: impl ToString) -> String {
    let s = v.to_string();
    if s.contains([',', '"', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

fn opt<T: ToString>(v: Option<T>) -> String {
    v.map(|x| x.to_string()).unwrap_or_default()
}

/// One CSV row per timed run. Empty cells mean "not reported", not zero.
pub fn to_csv(r: &BenchResult) -> String {
    let mut s = String::from(
        "model,run,prompt_tokens,prompt_ms,prompt_tps,gen_tokens,gen_ms,gen_tps,ttft_ms,total_ms,load_ms,n_ctx,offloaded_layers,proc_vram_dedicated_peak_bytes,proc_vram_shared_peak_bytes,proc_ram_peak_bytes,cpu_percent_avg,gpu_util_avg,gpu_temp_peak_c,gpu_power_avg_w\n",
    );
    for (i, run) in r.runs.iter().enumerate() {
        let cells = [
            csv_cell(&r.model_name),
            (i + 1).to_string(),
            opt(run.prompt_tokens),
            opt(run.prompt_ms),
            opt(run.prompt_tps),
            opt(run.gen_tokens),
            opt(run.gen_ms),
            opt(run.gen_tps),
            opt(run.ttft_ms),
            run.total_ms.to_string(),
            opt(r.load_ms),
            opt(r.n_ctx),
            csv_cell(opt(r.offloaded_layers.clone())),
            opt(r.hardware.proc_vram_dedicated_peak),
            opt(r.hardware.proc_vram_shared_peak),
            opt(r.hardware.proc_ram_peak),
            opt(r.hardware.cpu_percent_avg),
            opt(r.hardware.gpu_util_avg),
            opt(r.hardware.gpu_temp_peak),
            opt(r.hardware.gpu_power_avg),
        ];
        s.push_str(&cells.join(","));
        s.push('\n');
    }
    s
}
