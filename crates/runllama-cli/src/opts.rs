//! Inference options shared by run, load, serve, benchmark and autotune.
//!
//! Every option is optional. What is not given comes from the launch profile
//! the desktop app saved for that model (the same database), then from the
//! defaults. `--save-profile` writes the result back, so the GUI and the CLI
//! keep one set of settings per model.

use clap::Args;
use runllama_core::chat::Sampling;
use runllama_core::db::{Db, ModelRow};
use runllama_core::hardware::Monitor;
use runllama_core::server::LaunchParams;

#[derive(Args, Clone, Default, Debug)]
pub struct LaunchOpts {
    /// GPU layers: auto, all, or a number
    #[arg(long, visible_alias = "gpu-layers", help_heading = "Inference")]
    pub ngl: Option<String>,
    /// Context size in tokens (0 = model default)
    #[arg(long, short = 'c', visible_alias = "context", help_heading = "Inference")]
    pub ctx: Option<u32>,
    /// Device: auto, cpu, or e.g. CUDA0 / Vulkan0,Vulkan1
    #[arg(long, help_heading = "Inference")]
    pub device: Option<String>,
    /// CPU threads (-1 = auto)
    #[arg(long, short = 't', allow_negative_numbers = true, help_heading = "Inference")]
    pub threads: Option<i32>,
    /// KV cache type for both K and V (f16, q8_0, q4_0, ...)
    #[arg(long, visible_alias = "kv-cache", help_heading = "Inference")]
    pub kv: Option<String>,
    /// KV cache type for K only (overrides --kv)
    #[arg(long, help_heading = "Inference")]
    pub kv_k: Option<String>,
    /// KV cache type for V only (overrides --kv)
    #[arg(long, help_heading = "Inference")]
    pub kv_v: Option<String>,
    /// Flash attention: auto, on, off
    #[arg(long, visible_alias = "fa", help_heading = "Inference")]
    pub flash_attn: Option<String>,
    /// Logical batch size
    #[arg(long, help_heading = "Inference")]
    pub batch: Option<u32>,
    /// Micro-batch size (prompt processing; also sets the compute buffer size)
    #[arg(long, help_heading = "Inference")]
    pub ubatch: Option<u32>,
    /// Parallel request slots
    #[arg(long, help_heading = "Inference")]
    pub parallel: Option<u32>,
    /// Free VRAM in MiB that --ngl auto keeps (llama.cpp default: 1024)
    #[arg(long, help_heading = "Inference")]
    pub vram_margin: Option<u32>,
    /// Keep all MoE expert weights on the CPU
    #[arg(long, help_heading = "Inference")]
    pub cpu_moe: bool,
    /// Keep MoE expert weights of the first N layers on the CPU
    #[arg(long, help_heading = "Inference")]
    pub n_cpu_moe: Option<u32>,
    /// Multi-GPU split, e.g. 3,1
    #[arg(long, help_heading = "Inference")]
    pub tensor_split: Option<String>,
    /// Main GPU index
    #[arg(long, help_heading = "Inference")]
    pub main_gpu: Option<u32>,
    /// Lock the model in RAM
    #[arg(long, help_heading = "Inference")]
    pub mlock: bool,
    /// Do not memory-map the model file
    #[arg(long, help_heading = "Inference")]
    pub no_mmap: bool,
    /// Vision projector: auto, gpu, cpu, or off
    #[arg(long, help_heading = "Inference")]
    pub vision: Option<String>,
    /// Extra llama-server arguments (quoted string)
    #[arg(long, allow_hyphen_values = true, help_heading = "Inference")]
    pub extra: Option<String>,
    /// Ignore the launch profile saved for this model (by the app or the CLI)
    #[arg(long, help_heading = "Inference")]
    pub no_profile: bool,
    /// Save these settings as the model's launch profile (shared with the app)
    #[arg(long, help_heading = "Inference")]
    pub save_profile: bool,
}

#[derive(Args, Clone, Default, Debug)]
pub struct SamplingOpts {
    /// Sampling temperature
    #[arg(long, visible_alias = "temperature", help_heading = "Sampling")]
    pub temp: Option<f32>,
    #[arg(long, help_heading = "Sampling")]
    pub top_p: Option<f32>,
    #[arg(long, help_heading = "Sampling")]
    pub top_k: Option<i32>,
    #[arg(long, help_heading = "Sampling")]
    pub min_p: Option<f32>,
    #[arg(long, help_heading = "Sampling")]
    pub repeat_penalty: Option<f32>,
    /// Random seed (-1 = random)
    #[arg(long, allow_negative_numbers = true, help_heading = "Sampling")]
    pub seed: Option<i64>,
    /// Maximum tokens per answer (-1 = no limit)
    #[arg(long, short = 'n', allow_negative_numbers = true, help_heading = "Sampling")]
    pub max_tokens: Option<i32>,
}

impl SamplingOpts {
    pub fn to_sampling(&self) -> Sampling {
        let d = Sampling::default();
        Sampling {
            temperature: self.temp.unwrap_or(d.temperature),
            top_p: self.top_p.unwrap_or(d.top_p),
            top_k: self.top_k.unwrap_or(d.top_k),
            min_p: self.min_p.unwrap_or(d.min_p),
            repeat_penalty: self.repeat_penalty.unwrap_or(d.repeat_penalty),
            seed: self.seed.unwrap_or(d.seed),
            max_tokens: self.max_tokens.unwrap_or(d.max_tokens),
        }
    }
}

/// The saved launch profile of a model, if any (without credentials).
fn saved_profile(db: &Db, model_path: &str) -> Option<LaunchParams> {
    db.launch_profile(model_path).ok().flatten().and_then(|j| serde_json::from_str(&j).ok())
}

/// Applies the options on top of `base`.
pub fn apply(mut p: LaunchParams, o: &LaunchOpts) -> LaunchParams {
    if let Some(v) = &o.ngl {
        p.gpu_layers = v.clone();
    }
    if let Some(v) = o.ctx {
        p.ctx_size = v;
    }
    if let Some(v) = &o.device {
        p.device = v.clone();
    }
    if let Some(v) = o.threads {
        p.threads = v;
    }
    if let Some(v) = &o.kv {
        p.cache_type_k = v.clone();
        p.cache_type_v = v.clone();
    }
    if let Some(v) = &o.kv_k {
        p.cache_type_k = v.clone();
    }
    if let Some(v) = &o.kv_v {
        p.cache_type_v = v.clone();
    }
    if let Some(v) = &o.flash_attn {
        p.flash_attn = v.clone();
    }
    if let Some(v) = o.ubatch {
        p.ubatch_size = v.max(1);
        p.batch_size = p.batch_size.max(p.ubatch_size);
    }
    if let Some(v) = o.batch {
        p.batch_size = v.max(1);
    }
    if let Some(v) = o.parallel {
        p.parallel = v.max(1);
    }
    if o.vram_margin.is_some() {
        p.fit_target_mib = o.vram_margin;
    }
    if o.cpu_moe {
        p.cpu_moe = true;
    }
    if let Some(v) = o.n_cpu_moe {
        p.n_cpu_moe = v;
    }
    if let Some(v) = &o.tensor_split {
        p.tensor_split = v.clone();
    }
    if o.main_gpu.is_some() {
        p.main_gpu = o.main_gpu;
    }
    if o.mlock {
        p.mlock = true;
    }
    if o.no_mmap {
        p.no_mmap = true;
    }
    if let Some(v) = &o.extra {
        p.extra_args = v.clone();
    }
    p
}

/// Launch parameters for `model`: saved profile (unless `--no-profile`),
/// then the options. `defer_vision`: allow leaving the vision projector out
/// when it would take VRAM the model needs (chat and benchmarks; not an API
/// server, where images can arrive at any time).
pub fn params_for(db: &Db, model: &ModelRow, o: &LaunchOpts, defer_vision: bool, exe: Option<&std::path::Path>) -> LaunchParams {
    let base = if o.no_profile { None } else { saved_profile(db, &model.path) }.unwrap_or_default();
    let mut p = apply(base, o);
    p.model_path = model.path.clone();
    p.api_key = None;
    p.host = "127.0.0.1".into();
    p.port = 0;
    if p.mmproj_path.as_deref().map_or(true, |m| !std::path::Path::new(m).is_file()) {
        p.mmproj_path = model.mmproj_path.clone();
    }
    if o.save_profile {
        let mut saved = p.clone();
        saved.api_key = None;
        if let Ok(j) = serde_json::to_string(&saved) {
            let _ = db.save_launch_profile(&model.path, &j);
        }
    }
    match o.vision.as_deref() {
        Some("off") => {
            p.mmproj_path = None;
            return p;
        }
        Some(v @ ("gpu" | "cpu")) => {
            p.vision = v.into();
            return p;
        }
        _ => {}
    }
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
        crate::out::note!("Vision projector not loaded: it would take VRAM the model needs (text speed first).");
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_override_only_what_is_given() {
        let base = LaunchParams { ctx_size: 4096, gpu_layers: "20".into(), cache_type_k: "q8_0".into(), cache_type_v: "q8_0".into(), ..Default::default() };
        let p = apply(base.clone(), &LaunchOpts::default());
        assert_eq!(p, base);
        let o = LaunchOpts { ctx: Some(16384), kv: Some("q4_0".into()), kv_v: Some("f16".into()), flash_attn: Some("on".into()), ubatch: Some(1024), ..Default::default() };
        let p = apply(base, &o);
        assert_eq!(p.ctx_size, 16384);
        assert_eq!(p.gpu_layers, "20");
        assert_eq!((p.cache_type_k.as_str(), p.cache_type_v.as_str()), ("q4_0", "f16"));
        assert_eq!(p.flash_attn, "on");
        assert_eq!((p.ubatch_size, p.batch_size), (1024, 2048));
    }

    #[test]
    fn sampling_defaults_match_the_app() {
        let s = SamplingOpts { temp: Some(0.0), max_tokens: Some(16), ..Default::default() }.to_sampling();
        assert_eq!(s.temperature, 0.0);
        assert_eq!(s.max_tokens, 16);
        assert_eq!(s.top_k, Sampling::default().top_k);
    }
}
