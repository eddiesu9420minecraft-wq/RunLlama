//! Extra models loaded next to the main one.
//!
//! The main model keeps its own [`ModelManager`] (chat, API page, benchmarks
//! all use it). The pool holds up to [`MAX_EXTRA`] more, each its own
//! llama-server process on its own port, so a text model and a vision model,
//! or a large and a small model, can stay loaded together.
//!
//! Every load is checked against a memory budget first: the estimate for the
//! new model must fit in what is free *now* (VRAM plus available RAM, minus
//! reserves). llama.cpp's own `-ngl auto` fit then decides the GPU/CPU split
//! from the VRAM that is actually free when it starts.

use crate::server::{LaunchFailure, LaunchParams, LoadOptions, LoadRequest, ModelManager, ModelState};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub const MAX_EXTRA: usize = 3;
/// Kept free on the GPU for the display, the driver and other programs.
pub const VRAM_RESERVE: u64 = 512 * 1024 * 1024;
/// Kept free in system RAM so Windows and other programs do not start paging.
pub const RAM_RESERVE: u64 = 2 * 1024 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct Budget {
    /// Always true: the need is computed from file sizes and model metadata.
    pub is_estimate: bool,
    /// Weights + projector + KV cache + compute buffers.
    pub need: u64,
    pub vram_free: u64,
    pub ram_available: u64,
    /// What a new model may use: free VRAM and RAM minus the reserves.
    pub available: u64,
    pub ok: bool,
}

/// Compares an estimated need with the memory that is free right now.
pub fn budget(need: u64, vram_free: u64, ram_available: u64) -> Budget {
    let available = vram_free.saturating_sub(VRAM_RESERVE) + ram_available.saturating_sub(RAM_RESERVE);
    Budget { is_estimate: true, need, vram_free, ram_available, available, ok: need <= available }
}

type Sink = Arc<dyn Fn(Vec<ModelState>) + Send + Sync>;

#[derive(Clone, Default)]
pub struct ModelPool {
    slots: Arc<Mutex<BTreeMap<String, ModelManager>>>,
    sink: Arc<Mutex<Option<Sink>>>,
}

impl ModelPool {
    pub fn new() -> Self {
        Self::default()
    }

    /// Called with the full list after any extra model changes state.
    pub fn set_sink(&self, f: impl Fn(Vec<ModelState>) + Send + Sync + 'static) {
        *self.sink.lock().unwrap() = Some(Arc::new(f));
    }

    fn publish(&self) {
        let sink = self.sink.lock().unwrap().clone();
        if let Some(s) = sink {
            s(self.states());
        }
    }

    /// States of all extra models, in model path order. Idle slots are dropped.
    pub fn states(&self) -> Vec<ModelState> {
        let mut slots = self.slots.lock().unwrap();
        let mut out = Vec::new();
        slots.retain(|_, m| {
            let st = m.state();
            if st.phase == "idle" {
                return false;
            }
            out.push(st);
            true
        });
        out
    }

    pub fn get(&self, model_path: &str) -> Option<ModelManager> {
        self.slots.lock().unwrap().get(model_path).cloned()
    }

    /// True while any extra model is starting or stopping.
    pub fn busy(&self) -> bool {
        self.states().iter().any(|s| s.phase == "loading" || s.phase == "unloading")
    }

    /// Starts an extra model. The caller has already checked the budget.
    /// Must be called from within a Tokio runtime.
    pub fn load(&self, server_exe: &Path, params: LaunchParams, opts: LoadOptions) -> Result<LoadRequest, LaunchFailure> {
        let refuse = |kind: &str, message: String| LaunchFailure {
            kind: kind.into(),
            message,
            exit_code: None,
            command_line: String::new(),
            log_tail: vec![],
        };
        let mgr = {
            let mut slots = self.slots.lock().unwrap();
            slots.retain(|_, m| m.state().phase != "idle");
            match slots.get(&params.model_path) {
                Some(m) => m.clone(),
                None => {
                    if slots.len() >= MAX_EXTRA {
                        return Err(refuse("pool_full", format!("at most {MAX_EXTRA} extra models can be loaded")));
                    }
                    let m = ModelManager::new();
                    let me = self.clone();
                    m.set_state_sink(move |_| me.publish());
                    slots.insert(params.model_path.clone(), m.clone());
                    m
                }
            }
        };
        let r = mgr.request_load(server_exe, params, opts);
        self.publish();
        r
    }

    /// Unloads one extra model and returns once its process has exited.
    pub fn stop(&self, model_path: &str) -> bool {
        let m = self.slots.lock().unwrap().remove(model_path);
        let stopped = m.map(|m| m.stop()).unwrap_or(false);
        self.publish();
        stopped
    }

    pub fn stop_all(&self) {
        let all: Vec<ModelManager> = std::mem::take(&mut *self.slots.lock().unwrap()).into_values().collect();
        for m in all {
            m.stop();
        }
        self.publish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn budget_counts_both_memories_minus_reserves() {
        // 6 GiB GPU with 3 GiB free, 10 GiB RAM available.
        let b = budget(10 * GIB, 3 * GIB, 10 * GIB);
        assert_eq!(b.available, 3 * GIB - VRAM_RESERVE + 8 * GIB);
        assert!(b.ok);
        assert!(!budget(11 * GIB, 3 * GIB, 10 * GIB).ok);
        // Nothing free at all: never negative.
        let z = budget(1, 100, 100);
        assert_eq!(z.available, 0);
        assert!(!z.ok);
    }

    #[test]
    fn refuses_bad_requests_without_keeping_a_slot() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let pool = ModelPool::new();
            // A missing server exe is refused before a slot does anything.
            let p = LaunchParams { model_path: "x.gguf".into(), ..Default::default() };
            let err = pool.load(Path::new("Z:/nope/llama-server.exe"), p, LoadOptions { timeout: std::time::Duration::from_secs(1), auto_api_key: true }).unwrap_err();
            assert_eq!(err.kind, "invalid");
            // The failed slot is not kept as a loaded model.
            assert!(pool.states().is_empty());
            assert!(!pool.stop("x.gguf"));
        });
    }
}
