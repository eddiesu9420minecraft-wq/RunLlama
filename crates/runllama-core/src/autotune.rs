//! AutoTune: loads one model with a few launch settings that do not change
//! what the model computes, measures each with real requests, and reports the
//! numbers. Nothing here is estimated: every value comes from llama-server's
//! own timings or from hardware counters sampled while the trial ran.
//!
//! Never varied: quantisation, context size, KV cache type, the model file.
//! Those change output quality or capacity, which is the user's decision.

use crate::bench::{HardwareUsage, HwSampler};
use crate::chat::{self, ChatStats, Sampling};
use crate::server::{LaunchParams, ModelManager};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TuneConfig {
    /// Approximate prompt length for the prompt-processing measurement.
    pub prompt_tokens: u32,
    /// Tokens generated per generation run.
    pub gen_tokens: i32,
    /// Generation runs per trial (averaged).
    pub gen_runs: u32,
    /// At most this many trials (the current settings are always first).
    pub max_trials: u32,
}

impl Default for TuneConfig {
    fn default() -> Self {
        // 400 tokens x 3 runs: shorter runs vary by several percent between
        // runs on a laptop, which is as large as the differences measured.
        Self { prompt_tokens: 1024, gen_tokens: 400, gen_runs: 3, max_trials: 6 }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TuneTrial {
    pub label: String,
    /// What differs from the current settings, as `key=value` pairs.
    pub changes: Vec<String>,
    pub params: LaunchParams,
    pub load_ms: Option<u64>,
    /// Bytes read on the model's drive while loading (whole volume, so other
    /// programs count too). Near zero when the file was already in the OS cache.
    pub load_disk_read: Option<u64>,
    pub offloaded_layers: Option<String>,
    pub prompt_tokens: Option<u64>,
    pub pp_tps: Option<f64>,
    pub tg_tps: Option<f64>,
    pub ttft_ms: Option<f64>,
    pub hardware: HardwareUsage,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TuneResult {
    pub model_path: String,
    pub started_at: String,
    pub config: TuneConfig,
    pub trials: Vec<TuneTrial>,
    /// Index of the trial with the highest generation speed, if any succeeded.
    pub best: Option<usize>,
    pub cancelled: bool,
    /// `vault://benchmarks/...` file the result was written to.
    pub saved_to: Option<String>,
}

/// Launch settings to try. The first is always the current one. Ordered by
/// how much they changed generation speed in our measurements (see
/// docs/PERF_PROJECT40.md), so a small `max` still covers the useful ones.
///
/// `logical` is the number of logical CPUs (0 = unknown).
pub fn candidates(base: &LaunchParams, physical_cores: usize, logical: usize, max: usize) -> Vec<(String, Vec<String>, LaunchParams)> {
    let mut out: Vec<(String, Vec<String>, LaunchParams)> = vec![("current".into(), vec![], base.clone())];
    let mut push = |label: &str, change: Vec<String>, p: LaunchParams| {
        if !out.iter().any(|(_, _, q)| *q == p) {
            out.push((label.into(), change, p));
        }
    };
    // Threads. With MoE experts in system RAM the CPU does most of the work
    // per token; physical cores + 2 (one SMT sibling each for two cores)
    // measured fastest on a 6-core Zen 4 laptop, all logical CPUs slowest.
    if physical_cores > 0 {
        let mut ts = vec![physical_cores, physical_cores + 2];
        ts.retain(|&t| logical == 0 || t <= logical);
        for t in ts {
            if base.threads != t as i32 {
                push(&format!("threads-{t}"), vec![format!("threads={t}")], LaunchParams { threads: t as i32, ..base.clone() });
            }
        }
    }
    // More of the model on the GPU: when llama.cpp fits layers itself, keep a
    // smaller free-VRAM margin and a smaller micro-batch (smaller compute
    // buffer), which leaves room for one or two more layers of weights.
    // Prompt processing of long prompts can get slower; both are measured.
    if base.gpu_layers == "auto" && base.fit_target_mib.unwrap_or(1024) > 512 {
        let ub = base.ubatch_size.min(256);
        let mut ch = vec!["vram_margin=512 MiB".to_string()];
        if ub != base.ubatch_size {
            ch.push(format!("ubatch={ub}"));
        }
        push("more-on-gpu", ch, LaunchParams { fit_target_mib: Some(512), ubatch_size: ub, ..base.clone() });
    }
    // Flash attention: both explicit settings (auto picks one of them).
    for fa in ["on", "off"] {
        if base.flash_attn != fa {
            push(&format!("fa-{fa}"), vec![format!("flash_attn={fa}")], LaunchParams { flash_attn: fa.into(), ..base.clone() });
        }
    }
    // Micro-batch size: affects prompt speed and compute buffer size.
    for ub in [1024u32, 2048] {
        if base.ubatch_size != ub {
            let b = base.batch_size.max(ub);
            let mut ch = vec![format!("ubatch={ub}")];
            if b != base.batch_size {
                ch.push(format!("batch={b}"));
            }
            push(&format!("ubatch-{ub}"), ch, LaunchParams { ubatch_size: ub, batch_size: b, ..base.clone() });
        }
    }
    out.truncate(max.max(1));
    out
}

/// After the single-change trials: the two fastest changes that each beat the
/// current settings by more than run-to-run noise (2%), applied together, if
/// they touch different settings. `None` when there is nothing to combine.
pub fn combination(base: &LaunchParams, trials: &[TuneTrial]) -> Option<(String, Vec<String>, LaunchParams)> {
    let cur = trials.first().filter(|t| t.error.is_none())?.tg_tps?;
    let mut good: Vec<&TuneTrial> = trials.iter().skip(1).filter(|t| t.error.is_none() && t.tg_tps.is_some_and(|v| v > cur * 1.02)).collect();
    good.sort_by(|a, b| b.tg_tps.unwrap_or(0.0).total_cmp(&a.tg_tps.unwrap_or(0.0)));
    let (a, b) = (good.first()?, good.get(1)?);
    let mut p = base.clone();
    for t in [a, b] {
        let q = &t.params;
        if q.threads != base.threads { p.threads = q.threads; }
        if q.fit_target_mib != base.fit_target_mib { p.fit_target_mib = q.fit_target_mib; }
        if q.flash_attn != base.flash_attn { p.flash_attn = q.flash_attn.clone(); }
        if q.ubatch_size != base.ubatch_size || q.batch_size != base.batch_size {
            if p.ubatch_size != base.ubatch_size { return None; } // both change the micro-batch
            p.ubatch_size = q.ubatch_size;
            p.batch_size = q.batch_size;
        }
    }
    let changes: Vec<String> = a.changes.iter().chain(b.changes.iter()).cloned().collect();
    let p = LaunchParams { api_key: base.api_key.clone(), port: base.port, host: base.host.clone(), ..p };
    (changes.len() > 1).then(|| (format!("{}+{}", a.label, b.label), changes, p))
}

/// Writes a result to `vault://benchmarks/<kind>-<time>.json` and returns the path.
pub fn save_to_storage(kind: &str, value: &impl Serialize) -> Option<std::path::PathBuf> {
    let dir = crate::paths::data_dir().join("benchmarks");
    std::fs::create_dir_all(&dir).ok()?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let mut path = dir.join(format!("{kind}-{stamp}.json"));
    let mut n = 1;
    while path.exists() {
        n += 1;
        path = dir.join(format!("{kind}-{stamp}-{n}.json"));
    }
    std::fs::write(&path, serde_json::to_vec_pretty(value).ok()?).ok()?;
    Some(path)
}

/// Bytes read so far on the drive holding `path` (Windows: per volume).
pub fn volume_read_bytes(path: &Path) -> Option<u64> {
    let disks = sysinfo::Disks::new_with_refreshed_list();
    let p = path.to_string_lossy().to_lowercase();
    disks
        .list()
        .iter()
        .filter(|d| p.starts_with(&d.mount_point().to_string_lossy().to_lowercase()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| d.usage().total_read_bytes)
}

/// A prompt of roughly `tokens` tokens (English prose, ~4 characters each).
pub fn long_prompt(tokens: u32, nonce: &str) -> String {
    let para = crate::bench::DEFAULT_PROMPT;
    let mut s = format!("[autotune {nonce}] Summarise the following text in one sentence.\n\n");
    while s.len() < tokens as usize * 4 {
        s.push_str(para);
        s.push('\n');
    }
    s
}

fn avg(v: &[f64]) -> Option<f64> {
    (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
}

/// Loads `params` in `mgr` and measures it. The model stays loaded afterwards.
pub async fn run_trial(
    mgr: &ModelManager,
    server_exe: &Path,
    label: String,
    changes: Vec<String>,
    params: LaunchParams,
    cfg: &TuneConfig,
    cancel: Arc<Notify>,
) -> TuneTrial {
    let mut t = TuneTrial { label, changes, params: LaunchParams { api_key: None, ..params.clone() }, ..Default::default() };
    let model = Path::new(&params.model_path).to_path_buf();
    let read0 = volume_read_bytes(&model);
    let info = match mgr.start(server_exe, params, Duration::from_secs(1800)).await {
        Ok(i) => i,
        Err(f) => {
            t.error = Some(format!("{}: {}", f.kind, f.message));
            return t;
        }
    };
    t.load_disk_read = match (read0, volume_read_bytes(&model)) {
        (Some(a), Some(b)) => Some(b.saturating_sub(a)),
        _ => None,
    };
    t.load_ms = info.load_ms;
    t.offloaded_layers = info.offloaded_layers.clone();
    let key = mgr.api_key();
    let sampler = HwSampler::start(info.pid);
    let nonce = format!("{}", crate::db::now());

    // Prompt processing: a long prompt, one token out. The nonce defeats the prompt cache.
    let samp_pp = Sampling { temperature: 0.0, seed: 1, max_tokens: 1, ..Default::default() };
    let n_ctx = info.n_ctx.unwrap_or(4096);
    let want = cfg.prompt_tokens.min(n_ctx.saturating_sub(cfg.gen_tokens.max(1) as u32 + 64)).max(64);
    let msgs = [json!({"role": "user", "content": long_prompt(want, &nonce)})];
    let mut pp: Option<ChatStats> = None;
    match chat::stream_chat(mgr.http(), &info.base_url, key.as_deref(), &msgs, &samp_pp, cancel.clone(), |_| {}).await {
        Ok(o) if !o.cancelled => pp = Some(o.stats),
        Ok(_) => t.error = Some("cancelled".into()),
        Err(e) => t.error = Some(e.to_string()),
    }

    // Generation: short prompt, fixed seed, averaged over a few runs.
    let mut tg = Vec::new();
    let mut ttft = Vec::new();
    if t.error.is_none() {
        let samp = Sampling { temperature: 0.7, seed: 42, max_tokens: cfg.gen_tokens, ..Default::default() };
        for i in 0..cfg.gen_runs.max(1) {
            let msgs = [json!({"role": "user", "content": format!("[autotune {nonce} run {i}] {}", crate::bench::DEFAULT_PROMPT)})];
            match chat::stream_chat(mgr.http(), &info.base_url, key.as_deref(), &msgs, &samp, cancel.clone(), |_| {}).await {
                Ok(o) if o.cancelled => {
                    t.error = Some("cancelled".into());
                    break;
                }
                Ok(o) => {
                    if let Some(v) = o.stats.gen_tps {
                        tg.push(v);
                    }
                    if let Some(v) = o.stats.ttft_ms {
                        ttft.push(v);
                    }
                }
                Err(e) => {
                    t.error = Some(e.to_string());
                    break;
                }
            }
        }
    }
    t.hardware = sampler.finish().0;
    if let Some(p) = pp {
        t.prompt_tokens = p.prompt_tokens;
        t.pp_tps = p.prompt_tps;
    }
    t.tg_tps = avg(&tg);
    t.ttft_ms = avg(&ttft);
    t
}

/// Highest generation speed wins; prompt speed breaks near-ties (within 1%).
pub fn pick_best(trials: &[TuneTrial]) -> Option<usize> {
    let ok: Vec<(usize, f64, f64)> = trials
        .iter()
        .enumerate()
        .filter(|(_, t)| t.error.is_none())
        .filter_map(|(i, t)| Some((i, t.tg_tps?, t.pp_tps.unwrap_or(0.0))))
        .collect();
    let top = ok.iter().map(|x| x.1).fold(f64::MIN, f64::max);
    ok.iter().filter(|x| x.1 >= top * 0.99).max_by(|a, b| a.2.total_cmp(&b.2)).map(|x| x.0)
}

/// Runs all trials one after another in `mgr` (the main model slot, so no
/// other model shares the GPU while measuring). Progress is reported after
/// each trial; `cancel` stops the current request. The model is unloaded at
/// the end; applying the best settings is the caller's (the user's) choice.
pub async fn run(
    mgr: &ModelManager,
    server_exe: &Path,
    base: LaunchParams,
    cfg: TuneConfig,
    physical_cores: usize,
    cancel: Arc<Notify>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
    mut progress: impl FnMut(usize, usize, &TuneTrial),
) -> TuneResult {
    let mut res = TuneResult { model_path: base.model_path.clone(), started_at: crate::db::now(), config: cfg.clone(), ..Default::default() };
    let logical = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0);
    let list = candidates(&base, physical_cores, logical, cfg.max_trials as usize);
    let total = list.len();
    let started = Instant::now();
    for (i, (label, changes, p)) in list.into_iter().enumerate() {
        if cancelled.load(std::sync::atomic::Ordering::Relaxed) {
            res.cancelled = true;
            break;
        }
        let t = run_trial(mgr, server_exe, label, changes, p, &cfg, cancel.clone()).await;
        progress(i + 1, total, &t);
        res.trials.push(t);
    }
    if !res.cancelled && !cancelled.load(std::sync::atomic::Ordering::Relaxed) {
        if let Some((label, changes, p)) = combination(&base, &res.trials) {
            let t = run_trial(mgr, server_exe, label, changes, p, &cfg, cancel.clone()).await;
            progress(total + 1, total + 1, &t);
            res.trials.push(t);
        }
    }
    mgr.stop();
    let _ = started.elapsed();
    res.best = pick_best(&res.trials);
    res.saved_to = save_to_storage("autotune", &res).and_then(|p| crate::storage::to_uri(&crate::paths::data_dir(), &p));
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_never_touch_quality_settings() {
        let base = LaunchParams { model_path: "m.gguf".into(), gpu_layers: "all".into(), flash_attn: "auto".into(), ubatch_size: 512, batch_size: 2048, threads: -1, ctx_size: 8192, cache_type_k: "f16".into(), cache_type_v: "f16".into(), ..Default::default() };
        let c = candidates(&base, 6, 12, 10);
        assert_eq!(c[0].0, "current");
        let labels: Vec<&str> = c.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(labels, vec!["current", "threads-6", "threads-8", "fa-on", "fa-off", "ubatch-1024", "ubatch-2048"]);
        // llama.cpp fits the layers: the VRAM margin candidate is offered.
        let auto = LaunchParams { gpu_layers: "auto".into(), ..base.clone() };
        let c = candidates(&auto, 6, 12, 10);
        let m = c.iter().find(|x| x.0 == "more-on-gpu").unwrap();
        assert_eq!((m.2.fit_target_mib, m.2.ubatch_size, m.2.ctx_size), (Some(512), 256, 8192));
        // Never more threads than logical CPUs.
        assert!(candidates(&base, 4, 4, 10).iter().all(|x| x.0 != "threads-6"));
        for (_, _, p) in &c {
            assert_eq!((p.ctx_size, p.cache_type_k.as_str(), p.cache_type_v.as_str(), p.model_path.as_str()), (8192, "f16", "f16", "m.gguf"));
            assert!(p.batch_size >= p.ubatch_size);
        }
        assert_eq!(candidates(&base, 8, 16, 3).len(), 3);
    }

    #[test]
    fn best_is_fastest_generation_with_prompt_tiebreak() {
        let t = |tg: f64, pp: f64, err: bool| TuneTrial { tg_tps: Some(tg), pp_tps: Some(pp), error: err.then(|| "x".into()), ..Default::default() };
        assert_eq!(pick_best(&[t(20.0, 500.0, false), t(25.0, 400.0, false), t(30.0, 900.0, true)]), Some(1));
        // Within 1%: the faster prompt wins.
        assert_eq!(pick_best(&[t(25.0, 400.0, false), t(24.9, 800.0, false)]), Some(1));
        assert_eq!(pick_best(&[t(25.0, 400.0, true)]), None);
    }

    #[test]
    fn combines_the_two_best_different_changes() {
        let base = LaunchParams { model_path: "m.gguf".into(), gpu_layers: "auto".into(), ubatch_size: 512, batch_size: 2048, threads: -1, ..Default::default() };
        let c = candidates(&base, 6, 12, 10);
        let trial = |label: &str, tg: f64| {
            let (l, ch, p) = c.iter().find(|x| x.0 == label).unwrap().clone();
            TuneTrial { label: l, changes: ch, params: p, tg_tps: Some(tg), ..Default::default() }
        };
        let trials = vec![trial("current", 26.0), trial("threads-6", 26.1), trial("threads-8", 28.5), trial("more-on-gpu", 27.5), trial("fa-on", 26.2)];
        let (label, changes, p) = combination(&base, &trials).unwrap();
        assert_eq!(label, "threads-8+more-on-gpu");
        assert_eq!((p.threads, p.fit_target_mib, p.ubatch_size), (8, Some(512), 256));
        assert_eq!(changes, vec!["threads=8", "vram_margin=512 MiB", "ubatch=256"]);
        // Only one change beats noise: nothing to combine.
        let trials = vec![trial("current", 26.0), trial("threads-8", 28.5), trial("more-on-gpu", 26.3)];
        assert!(combination(&base, &trials).is_none());
    }

    #[test]
    fn long_prompt_reaches_its_size() {
        let p = long_prompt(1000, "n");
        assert!(p.len() >= 4000 && p.starts_with("[autotune n]"));
    }
}

/// Physical CPU cores (0 when unknown).
pub fn physical_cores() -> usize {
    sysinfo::System::new().physical_core_count().unwrap_or(0)
}
