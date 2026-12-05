//! Memory planning. Everything here is an *estimate* derived from GGUF
//! metadata and current free memory. It is used to suggest settings and is
//! never presented as a measurement.

use crate::db::ModelRow;
use serde::{Deserialize, Serialize};

const MIB: u64 = 1024 * 1024;
/// Compute buffers, CUDA context, scratch space. Rough allowance.
const OVERHEAD_BYTES: u64 = 450 * MIB;
/// Head-room kept free so the desktop compositor does not push us into shared memory.
const RESERVE_BYTES: u64 = 350 * MIB;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Advice {
    /// Always true: these numbers are computed, not measured.
    pub is_estimate: bool,
    pub model_bytes: u64,
    pub mmproj_bytes: u64,
    pub layers_total: u32,
    pub per_layer_bytes: u64,
    pub kv_bytes: u64,
    pub overhead_bytes: u64,
    pub reserve_bytes: u64,
    pub vram_free: u64,
    pub vram_total: u64,
    pub ram_available: u64,
    pub ctx_size: u32,
    pub kv_type: String,
    pub suggested_gpu_layers: u32,
    pub fits_fully: bool,
    /// Bytes expected in system RAM with the suggested layer split.
    pub ram_needed: u64,
    /// Machine-readable hints: `full_gpu`, `partial_offload`, `cpu_only`,
    /// `reduce_ctx`, `quantize_kv`, `exceeds_memory`, `moe_cpu_experts`, `missing_metadata`.
    pub notes: Vec<String>,
    /// Smaller context that would allow full offload, if any.
    pub alt_ctx_full_offload: Option<u32>,
    /// Layers that fit if the KV cache is quantised to q8_0.
    pub alt_layers_kv_q8: Option<u32>,
}

/// Bytes per KV cache element for a llama.cpp cache type.
pub fn kv_bytes_per_elem(kv_type: &str) -> f64 {
    match kv_type {
        "f32" => 4.0,
        "f16" | "bf16" => 2.0,
        "q8_0" => 34.0 / 32.0,
        "q5_0" | "q5_1" => 22.0 / 32.0,
        "q4_0" | "q4_1" | "iq4_nl" => 18.0 / 32.0,
        _ => 2.0,
    }
}

/// KV cache size: `ctx * layers * (K + V)` where K and V each hold
/// `head_count_kv * head_dim` elements per token.
pub fn kv_cache_bytes(model: &ModelRow, ctx: u32, kv_type_k: &str, kv_type_v: &str) -> Option<u64> {
    let layers = model.block_count?;
    let embd = model.embd?;
    let heads = model.head_count.filter(|h| *h > 0)?;
    let heads_kv = model.head_count_kv.unwrap_or(heads);
    // Head dimension: stated by the model when it differs from embd / heads.
    let k_dim = model.key_length.unwrap_or(embd / heads) * heads_kv;
    let v_dim = model.value_length.unwrap_or(embd / heads) * heads_kv;
    let per_token = k_dim as f64 * kv_bytes_per_elem(kv_type_k) + v_dim as f64 * kv_bytes_per_elem(kv_type_v);
    Some((ctx as f64 * layers as f64 * per_token) as u64)
}

fn layers_that_fit(budget: i128, per_layer: u64, total: u32) -> u32 {
    if budget <= 0 || per_layer == 0 {
        return 0;
    }
    ((budget / per_layer as i128) as u64).min(total as u64) as u32
}

pub fn advise(
    model: &ModelRow,
    mmproj_bytes: u64,
    ctx: u32,
    kv_type: &str,
    vram_free: u64,
    vram_total: u64,
    ram_available: u64,
) -> Advice {
    let mut notes = Vec::new();
    let ctx = if ctx == 0 { model.ctx_train.unwrap_or(4096).min(u32::MAX as u64) as u32 } else { ctx };
    let layers_total = model.block_count.map(|b| b as u32 + 1).unwrap_or(0);
    if layers_total == 0 {
        notes.push("missing_metadata".to_string());
    }
    let per_layer = if layers_total > 0 { model.size_bytes / layers_total as u64 } else { model.size_bytes };
    let kv = kv_cache_bytes(model, ctx, kv_type, kv_type).unwrap_or(0);
    let fixed = OVERHEAD_BYTES + RESERVE_BYTES + mmproj_bytes;

    let budget = vram_free as i128 - fixed as i128 - kv as i128;
    let total = layers_total.max(1);
    let suggested = layers_that_fit(budget, per_layer, total);
    let fits_fully = suggested >= total && vram_free > 0;

    let mut alt_ctx = None;
    let mut alt_q8 = None;
    if vram_free == 0 {
        notes.push("cpu_only".into());
    } else if fits_fully {
        notes.push("full_gpu".into());
    } else {
        notes.push(if suggested == 0 { "cpu_only".into() } else { "partial_offload".into() });
        // Would a smaller context allow full offload?
        for cand in [32768u32, 16384, 8192, 4096, 2048] {
            if cand >= ctx {
                continue;
            }
            let kv_c = kv_cache_bytes(model, cand, kv_type, kv_type).unwrap_or(0);
            let b = vram_free as i128 - fixed as i128 - kv_c as i128;
            if layers_that_fit(b, per_layer, total) >= total {
                alt_ctx = Some(cand);
                notes.push("reduce_ctx".into());
                break;
            }
        }
        if kv_type != "q8_0" && kv > 0 {
            let kv_q8 = kv_cache_bytes(model, ctx, "q8_0", "q8_0").unwrap_or(0);
            let b = vram_free as i128 - fixed as i128 - kv_q8 as i128;
            let l = layers_that_fit(b, per_layer, total);
            if l > suggested {
                alt_q8 = Some(l);
                notes.push("quantize_kv".into());
            }
        }
        if model.expert_count.unwrap_or(0) > 1 {
            notes.push("moe_cpu_experts".into());
        }
    }

    let on_gpu = per_layer.saturating_mul(suggested.min(total) as u64).min(model.size_bytes);
    let ram_needed = model.size_bytes - on_gpu + if suggested == 0 { kv } else { 0 };
    if ram_needed > ram_available.saturating_add(0) && ram_available > 0 {
        notes.push("exceeds_memory".into());
    }

    Advice {
        is_estimate: true,
        model_bytes: model.size_bytes,
        mmproj_bytes,
        layers_total,
        per_layer_bytes: per_layer,
        kv_bytes: kv,
        overhead_bytes: OVERHEAD_BYTES,
        reserve_bytes: RESERVE_BYTES,
        vram_free,
        vram_total,
        ram_available,
        ctx_size: ctx,
        kv_type: kv_type.to_string(),
        suggested_gpu_layers: suggested,
        fits_fully,
        ram_needed,
        notes,
        alt_ctx_full_offload: alt_ctx,
        alt_layers_kv_q8: alt_q8,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(size_gb: f64) -> ModelRow {
        ModelRow {
            path: "m.gguf".into(),
            file_name: "m.gguf".into(),
            name: None,
            arch: Some("qwen3".into()),
            quant: Some("Q4_K_M".into()),
            size_bytes: (size_gb * 1024.0 * 1024.0 * 1024.0) as u64,
            size_label: None,
            license: None,
            ctx_train: Some(32768),
            block_count: Some(36),
            embd: Some(2560),
            head_count: Some(32),
            head_count_kv: Some(8),
            key_length: Some(128),
            value_length: Some(128),
            expert_count: None,
            is_mmproj: false,
            has_chat_template: true,
            mtime: 0,
            added_at: String::new(),
            mmproj_path: None,
            measured_tps: None,
        }
    }

    #[test]
    fn small_model_fits_6gb() {
        let a = advise(&model(2.3), 0, 8192, "f16", 5000 * MIB, 6140 * MIB, 20_000 * MIB);
        assert!(a.fits_fully);
        assert_eq!(a.suggested_gpu_layers, 37);
        // Matches llama.cpp's own report for Qwen3-4B at 8192 ctx: 1152 MiB.
        assert_eq!(a.kv_bytes, 1152 * MIB);
    }

    #[test]
    fn large_model_is_partially_offloaded_never_refused() {
        let a = advise(&model(18.0), 0, 8192, "f16", 5000 * MIB, 6140 * MIB, 24_000 * MIB);
        assert!(!a.fits_fully);
        assert!(a.suggested_gpu_layers > 0 && a.suggested_gpu_layers < 37);
        assert!(a.notes.contains(&"partial_offload".to_string()));
    }

    #[test]
    fn no_gpu_means_cpu_only() {
        let a = advise(&model(2.3), 0, 4096, "f16", 0, 0, 16_000 * MIB);
        assert_eq!(a.suggested_gpu_layers, 0);
        assert!(a.notes.contains(&"cpu_only".to_string()));
    }
}

/// Free VRAM, total VRAM and available RAM as a new load will see them.
/// Memory held by the process `running_pid` (the model about to be replaced)
/// counts as free.
pub fn memory_for_load(snap: &crate::hardware::Snapshot) -> (u64, u64, u64) {
    let (mut free, total) = snap
        .primary_gpu()
        .map(|g| match (g.driver_total, g.driver_used) {
            // Prefer the driver's own accounting: it is what llama.cpp will see.
            (Some(total), Some(used)) => (total.saturating_sub(used), total),
            _ => (g.dedicated_total.saturating_sub(g.dedicated_used.unwrap_or(0)), g.dedicated_total),
        })
        .unwrap_or((0, 0));
    if let Some(p) = &snap.process {
        free = (free + p.gpu_dedicated.unwrap_or(0)).min(total);
    }
    let ram = snap.ram_available + snap.process.as_ref().map(|p| p.rss).unwrap_or(0);
    (free, total, ram)
}

fn file_len(p: Option<&String>) -> u64 {
    p.and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len()).unwrap_or(0)
}

/// Turns `vision = auto` into `gpu` or `defer` (other values are kept).
///
/// The projector needs about 1 GiB of VRAM once loaded (weights plus its
/// compute buffer). When the model does not fit in VRAM anyway, llama.cpp's
/// automatic fit pays for that by moving MoE expert weights to the CPU, which
/// slows every generated token (measured: Qwen3.6-35B-A3B Q2_K_XL on a 6 GB
/// RTX 4050, 27.7 -> 24.9 tok/s). In that case the projector is left out
/// until an image is actually sent.
pub fn resolve_vision(p: &mut crate::server::LaunchParams, model: Option<&ModelRow>, free: u64, total: u64, ram: u64) {
    if p.vision != "auto" {
        return;
    }
    if p.mmproj_path.is_none() || p.device == "cpu" || total == 0 {
        // Nothing to place, or no GPU reading: previous behaviour.
        p.vision = "gpu".into();
        return;
    }
    let mmproj = file_len(p.mmproj_path.as_ref());
    let fits = match model {
        Some(m) => advise(m, mmproj, p.ctx_size, &p.cache_type_k, free, total, ram).fits_fully,
        None => file_len(Some(&p.model_path)) + mmproj + OVERHEAD_BYTES + RESERVE_BYTES <= free,
    };
    p.vision = if fits { "gpu" } else { "defer" }.into();
}
