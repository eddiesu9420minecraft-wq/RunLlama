//! Llama-architecture forward pass on the CPU (f32 activations).
//!
//! Matches llama.cpp's `llama` graph: RMSNorm, normal (adjacent-pair) RoPE,
//! grouped-query attention with a causal KV cache, SwiGLU feed-forward and
//! an untied or tied output head. One token is processed at a time; that is
//! slower than llama.cpp's batched prompt processing but keeps the code small
//! enough to check line by line against the reference.

use super::gguf::{Gguf, TensorInfo, Value};
use super::{qdot, quant};
use super::tokenizer::Tokenizer;
use crate::{Error, Result};
use serde::Serialize;
use std::path::Path;
use std::time::Instant;

#[derive(Debug, Clone, Serialize)]
pub struct Config {
    pub arch: String,
    pub n_vocab: usize,
    pub n_embd: usize,
    pub n_layer: usize,
    pub n_head: usize,
    pub n_head_kv: usize,
    pub head_dim: usize,
    pub n_ff: usize,
    pub n_rot: usize,
    pub rope_base: f32,
    pub eps: f32,
    pub n_ctx_train: usize,
}

struct Layer {
    attn_norm: Vec<f32>,
    q: TensorInfo,
    k: TensorInfo,
    v: TensorInfo,
    o: TensorInfo,
    ffn_norm: Vec<f32>,
    gate: TensorInfo,
    up: TensorInfo,
    down: TensorInfo,
}

pub struct Model {
    g: Gguf,
    pub cfg: Config,
    pub tok: Tokenizer,
    embd: TensorInfo,
    layers: Vec<Layer>,
    out_norm: Vec<f32>,
    output: TensorInfo,
    threads: usize,
}

pub struct Session {
    k: Vec<f32>,
    v: Vec<f32>,
    pub pos: usize,
    ctx: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct GenStats {
    pub prompt_tokens: usize,
    pub gen_tokens: usize,
    pub prompt_ms: f64,
    pub gen_ms: f64,
}

impl GenStats {
    pub fn pp_tps(&self) -> f64 {
        self.prompt_tokens as f64 / (self.prompt_ms / 1000.0).max(1e-9)
    }
    pub fn tg_tps(&self) -> f64 {
        self.gen_tokens as f64 / (self.gen_ms / 1000.0).max(1e-9)
    }
}

fn need(g: &Gguf, name: &str) -> Result<TensorInfo> {
    g.tensors.get(name).cloned().ok_or_else(|| Error::Gguf(format!("tensor {name} is missing")))
}

fn shape(t: &TensorInfo, want: &[usize]) -> Result<()> {
    let mut d = t.dims.clone();
    while d.len() > want.len() && d.last() == Some(&1) {
        d.pop();
    }
    if d != want {
        return Err(Error::Gguf(format!("tensor {} has shape {:?}, expected {:?}", t.name, t.dims, want)));
    }
    Ok(())
}

fn vec_f32(g: &Gguf, t: &TensorInfo) -> Vec<f32> {
    let mut v = vec![0f32; t.elements()];
    quant::dequant(t.ty, g.bytes(t), &mut v);
    v
}

impl Model {
    pub fn load(path: &Path, threads: usize) -> Result<Self> {
        let g = Gguf::open(path)?;
        let arch = g.get("general.architecture").and_then(Value::as_str).unwrap_or("").to_string();
        if arch != "llama" {
            return Err(Error::Invalid(format!("architecture '{arch}' is not supported by the Rust engine yet (only 'llama')")));
        }
        let u = |k: &str| g.get(&format!("{arch}.{k}")).and_then(Value::as_u64).map(|v| v as usize);
        let f = |k: &str| g.get(&format!("{arch}.{k}")).and_then(Value::as_f32);
        let missing = |k: &str| Error::Gguf(format!("{arch}.{k} is missing"));
        let n_embd = u("embedding_length").ok_or_else(|| missing("embedding_length"))?;
        let n_layer = u("block_count").ok_or_else(|| missing("block_count"))?;
        let n_head = u("attention.head_count").ok_or_else(|| missing("attention.head_count"))?;
        let n_head_kv = u("attention.head_count_kv").unwrap_or(n_head);
        let n_ff = u("feed_forward_length").ok_or_else(|| missing("feed_forward_length"))?;
        if n_head == 0 || n_head_kv == 0 || n_head % n_head_kv != 0 || n_layer == 0 || n_layer > 1024 {
            return Err(Error::Gguf(format!("unusable head or layer counts ({n_head}/{n_head_kv}, {n_layer} layers)")));
        }
        let head_dim = u("attention.key_length").unwrap_or(n_embd / n_head);
        if head_dim == 0 || head_dim % 2 != 0 || u("attention.value_length").is_some_and(|v| v != head_dim) {
            return Err(Error::Gguf("unusable head size".into()));
        }
        let n_rot = u("rope.dimension_count").unwrap_or(head_dim);
        if n_rot > head_dim || n_rot % 2 != 0 {
            return Err(Error::Gguf("unusable RoPE size".into()));
        }
        if g.get(&format!("{arch}.rope.scaling.type")).and_then(Value::as_str).is_some_and(|s| s != "none") {
            return Err(Error::Invalid("RoPE scaling is not supported by the Rust engine yet".into()));
        }
        let tok = Tokenizer::from_gguf(&g)?;
        let embd = need(&g, "token_embd.weight")?;
        let n_vocab = *embd.dims.get(1).unwrap_or(&0);
        shape(&embd, &[n_embd, n_vocab])?;
        if n_vocab != tok.vocab_size() {
            return Err(Error::Gguf(format!("embedding has {n_vocab} rows but the tokenizer has {} tokens", tok.vocab_size())));
        }
        let (qd, kvd) = (n_head * head_dim, n_head_kv * head_dim);
        let mut layers = Vec::with_capacity(n_layer);
        for i in 0..n_layer {
            let t = |n: &str| need(&g, &format!("blk.{i}.{n}.weight"));
            let l = Layer {
                attn_norm: { let t = t("attn_norm")?; shape(&t, &[n_embd])?; vec_f32(&g, &t) },
                q: t("attn_q")?,
                k: t("attn_k")?,
                v: t("attn_v")?,
                o: t("attn_output")?,
                ffn_norm: { let t = t("ffn_norm")?; shape(&t, &[n_embd])?; vec_f32(&g, &t) },
                gate: t("ffn_gate")?,
                up: t("ffn_up")?,
                down: t("ffn_down")?,
            };
            shape(&l.q, &[n_embd, qd])?;
            shape(&l.k, &[n_embd, kvd])?;
            shape(&l.v, &[n_embd, kvd])?;
            shape(&l.o, &[qd, n_embd])?;
            shape(&l.gate, &[n_embd, n_ff])?;
            shape(&l.up, &[n_embd, n_ff])?;
            shape(&l.down, &[n_ff, n_embd])?;
            layers.push(l);
        }
        let on = need(&g, "output_norm.weight")?;
        shape(&on, &[n_embd])?;
        let out_norm = vec_f32(&g, &on);
        let output = match g.tensors.get("output.weight") {
            Some(t) => t.clone(),
            None => embd.clone(),
        };
        shape(&output, &[n_embd, n_vocab])?;
        let rope_base = f("rope.freq_base").unwrap_or(10000.0);
        let eps = f("attention.layer_norm_rms_epsilon").unwrap_or(1e-5);
        let n_ctx_train = u("context_length").unwrap_or(2048);
        let cfg = Config {
            arch: arch.clone(),
            n_vocab,
            n_embd,
            n_layer,
            n_head,
            n_head_kv,
            head_dim,
            n_ff,
            n_rot,
            rope_base,
            eps,
            n_ctx_train,
        };
        Ok(Model { g, cfg, tok, embd, layers, out_norm, output, threads: threads.max(1) })
    }

    pub fn session(&self, ctx: usize) -> Session {
        let ctx = ctx.clamp(1, self.cfg.n_ctx_train.max(1));
        let n = self.cfg.n_layer * ctx * self.cfg.n_head_kv * self.cfg.head_dim;
        Session { k: vec![0.0; n], v: vec![0.0; n], pos: 0, ctx }
    }

    /// `out = W x` where W is stored as `out.len()` rows of `x.len()` values.
    fn matvec(&self, w: &TensorInfo, x: &[f32], out: &mut [f32]) {
        let cols = x.len();
        let (be, bb) = quant::block(w.ty).expect("checked at load");
        let row_bytes = cols / be * bb;
        let data = self.g.bytes(w);
        let act = qdot::quantize_for(w.ty, x);
        let act = &act;
        let work = |rows: &mut [f32], first: usize| {
            let mut scratch = Vec::new();
            for (i, o) in rows.iter_mut().enumerate() {
                let r = first + i;
                *o = qdot::dot_row(w.ty, &data[r * row_bytes..(r + 1) * row_bytes], act, &mut scratch);
            }
        };
        let threads = if out.len() * cols < 1 << 18 { 1 } else { self.threads };
        if threads == 1 {
            work(out, 0);
            return;
        }
        let chunk = out.len().div_ceil(threads);
        std::thread::scope(|s| {
            for (ci, rows) in out.chunks_mut(chunk).enumerate() {
                s.spawn(move || work(rows, ci * chunk));
            }
        });
    }

    /// Runs one token at `sess.pos` and returns the logits.
    pub fn forward(&self, sess: &mut Session, token: u32) -> Result<Vec<f32>> {
        let c = &self.cfg;
        if sess.pos >= sess.ctx {
            return Err(Error::Invalid("context is full".into()));
        }
        if token as usize >= c.n_vocab {
            return Err(Error::Invalid(format!("token {token} is outside the vocabulary")));
        }
        let (e, hd) = (c.n_embd, c.head_dim);
        let (qd, kvd) = (c.n_head * hd, c.n_head_kv * hd);
        let pos = sess.pos;

        let mut x = vec![0f32; e];
        let row = quant::byte_size(self.embd.ty, e, e).unwrap();
        quant::dequant(self.embd.ty, &self.g.bytes(&self.embd)[token as usize * row..(token as usize + 1) * row], &mut x);

        let mut xn = vec![0f32; e];
        let (mut q, mut k, mut v) = (vec![0f32; qd], vec![0f32; kvd], vec![0f32; kvd]);
        let mut att = vec![0f32; qd];
        let mut tmp = vec![0f32; e];
        let (mut g, mut u) = (vec![0f32; c.n_ff], vec![0f32; c.n_ff]);
        let mut scores = vec![0f32; pos + 1];
        let scale = 1.0 / (hd as f32).sqrt();
        let group = c.n_head / c.n_head_kv;

        for (li, l) in self.layers.iter().enumerate() {
            rms_norm(&x, &l.attn_norm, c.eps, &mut xn);
            self.matvec(&l.q, &xn, &mut q);
            self.matvec(&l.k, &xn, &mut k);
            self.matvec(&l.v, &xn, &mut v);
            rope(&mut q, c.n_head, hd, c.n_rot, pos, c.rope_base);
            rope(&mut k, c.n_head_kv, hd, c.n_rot, pos, c.rope_base);

            let base = li * sess.ctx * kvd;
            sess.k[base + pos * kvd..base + (pos + 1) * kvd].copy_from_slice(&k);
            sess.v[base + pos * kvd..base + (pos + 1) * kvd].copy_from_slice(&v);
            for h in 0..c.n_head {
                let kh = h / group;
                let qh = &q[h * hd..(h + 1) * hd];
                for (t, s) in scores.iter_mut().enumerate() {
                    let kt = &sess.k[base + t * kvd + kh * hd..base + t * kvd + (kh + 1) * hd];
                    *s = dot(qh, kt) * scale;
                }
                softmax(&mut scores);
                let out = &mut att[h * hd..(h + 1) * hd];
                out.fill(0.0);
                for (t, p) in scores.iter().enumerate() {
                    let vt = &sess.v[base + t * kvd + kh * hd..base + t * kvd + (kh + 1) * hd];
                    for (o, vv) in out.iter_mut().zip(vt) {
                        *o += p * vv;
                    }
                }
            }
            self.matvec(&l.o, &att, &mut tmp);
            for (a, b) in x.iter_mut().zip(&tmp) {
                *a += b;
            }

            rms_norm(&x, &l.ffn_norm, c.eps, &mut xn);
            self.matvec(&l.gate, &xn, &mut g);
            self.matvec(&l.up, &xn, &mut u);
            for (gv, uv) in g.iter_mut().zip(&u) {
                *gv = *gv / (1.0 + (-*gv).exp()) * uv;
            }
            self.matvec(&l.down, &g, &mut tmp);
            for (a, b) in x.iter_mut().zip(&tmp) {
                *a += b;
            }
        }
        rms_norm(&x, &self.out_norm, c.eps, &mut xn);
        let mut logits = vec![0f32; c.n_vocab];
        self.matvec(&self.output, &xn, &mut logits);
        sess.pos += 1;
        Ok(logits)
    }

    /// Teacher-forced scoring: feeds `prompt` then `forced`, and for each
    /// forced position returns the top `k` (token, log-probability) pairs the
    /// model predicted there, plus the forced token's own log-probability.
    pub fn score(&self, prompt: &[u32], forced: &[u32], k: usize) -> Result<Vec<(Vec<(u32, f32)>, f32)>> {
        if prompt.is_empty() {
            return Err(Error::Invalid("empty prompt".into()));
        }
        let mut sess = self.session(prompt.len() + forced.len());
        let mut logits = Vec::new();
        for &t in prompt {
            logits = self.forward(&mut sess, t)?;
        }
        let mut out = Vec::with_capacity(forced.len());
        for (i, &f) in forced.iter().enumerate() {
            let lp = log_softmax(&logits);
            let mut idx: Vec<u32> = (0..lp.len() as u32).collect();
            idx.sort_by(|a, b| lp[*b as usize].total_cmp(&lp[*a as usize]));
            let top = idx.iter().take(k).map(|t| (*t, lp[*t as usize])).collect();
            out.push((top, *lp.get(f as usize).unwrap_or(&f32::NEG_INFINITY)));
            if i + 1 < forced.len() {
                logits = self.forward(&mut sess, f)?;
            }
        }
        Ok(out)
    }

    /// Greedy generation. `on_token` gets each new token's bytes as it is produced.
    pub fn generate(&self, prompt: &str, n_gen: usize, ctx: usize, mut on_token: impl FnMut(u32, &[u8])) -> Result<(Vec<u32>, Vec<u32>, GenStats)> {
        let ids = self.tok.encode(prompt);
        if ids.is_empty() {
            return Err(Error::Invalid("empty prompt".into()));
        }
        let mut sess = self.session(ctx.max(ids.len() + n_gen));
        let mut st = GenStats { prompt_tokens: ids.len(), ..Default::default() };
        let t0 = Instant::now();
        let mut logits = Vec::new();
        for &t in &ids {
            logits = self.forward(&mut sess, t)?;
        }
        st.prompt_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let t1 = Instant::now();
        let mut out = Vec::new();
        for i in 0..n_gen {
            let next = argmax(&logits);
            if Some(next) == self.tok.eos {
                break;
            }
            out.push(next);
            on_token(next, &self.tok.piece_bytes(next));
            if i + 1 < n_gen {
                logits = self.forward(&mut sess, next)?;
            }
        }
        st.gen_ms = t1.elapsed().as_secs_f64() * 1000.0;
        st.gen_tokens = out.len();
        Ok((ids, out, st))
    }
}

#[inline]
pub(crate) fn dot(a: &[f32], b: &[f32]) -> f32 {
    // Eight independent sums let the compiler vectorise.
    let mut acc = [0f32; 8];
    let (ca, cb) = (a.chunks_exact(8), b.chunks_exact(8));
    let (ra, rb) = (ca.remainder(), cb.remainder());
    for (x, y) in ca.zip(cb) {
        for i in 0..8 {
            acc[i] += x[i] * y[i];
        }
    }
    let mut s: f32 = acc.iter().sum();
    for (x, y) in ra.iter().zip(rb) {
        s += x * y;
    }
    s
}

fn rms_norm(x: &[f32], w: &[f32], eps: f32, out: &mut [f32]) {
    let ms = x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32;
    let s = 1.0 / (ms + eps).sqrt();
    for ((o, xv), wv) in out.iter_mut().zip(x).zip(w) {
        *o = xv * s * wv;
    }
}

/// Normal-mode RoPE: rotates adjacent pairs (2i, 2i+1) of each head.
fn rope(x: &mut [f32], heads: usize, hd: usize, n_rot: usize, pos: usize, base: f32) {
    let theta_scale = base.powf(-2.0 / n_rot as f32);
    for h in 0..heads {
        let v = &mut x[h * hd..(h + 1) * hd];
        let mut theta = pos as f32;
        for i in (0..n_rot).step_by(2) {
            let (s, c) = theta.sin_cos();
            let (a, b) = (v[i], v[i + 1]);
            v[i] = a * c - b * s;
            v[i + 1] = a * s + b * c;
            theta *= theta_scale;
        }
    }
}

fn softmax(x: &mut [f32]) {
    let m = x.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
    let mut sum = 0.0;
    for v in x.iter_mut() {
        *v = (*v - m).exp();
        sum += *v;
    }
    for v in x.iter_mut() {
        *v /= sum;
    }
}

pub fn log_softmax(x: &[f32]) -> Vec<f32> {
    let m = x.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
    let lse = m + x.iter().map(|v| ((v - m) as f64).exp()).sum::<f64>().ln() as f32;
    x.iter().map(|v| v - lse).collect()
}

pub fn argmax(x: &[f32]) -> u32 {
    let mut best = 0;
    for (i, v) in x.iter().enumerate() {
        if *v > x[best] {
            best = i;
        }
    }
    best as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rope_at_position_zero_is_identity_and_preserves_length() {
        let mut v = vec![1.0, 2.0, 3.0, 4.0];
        rope(&mut v, 1, 4, 4, 0, 10000.0);
        assert_eq!(v, vec![1.0, 2.0, 3.0, 4.0]);
        rope(&mut v, 1, 4, 4, 7, 10000.0);
        let n: f32 = v.iter().map(|x| x * x).sum();
        assert!((n - 30.0).abs() < 1e-4);
    }

    #[test]
    fn softmax_and_argmax() {
        let mut s = vec![1.0, 3.0, 2.0];
        softmax(&mut s);
        assert!((s.iter().sum::<f32>() - 1.0).abs() < 1e-6);
        assert_eq!(argmax(&s), 1);
    }

    /// Compares with llama.cpp on a real model when one is given, e.g.
    /// `RUNLLAMA_ENGINE_TEST_MODEL=...stories15M.Q8_0.gguf cargo test -- --ignored engine`.
    #[test]
    #[ignore]
    fn engine_tokenizes_like_llama_cpp() {
        let Ok(p) = std::env::var("RUNLLAMA_ENGINE_TEST_MODEL") else { return };
        let m = Model::load(Path::new(&p), 4).unwrap();
        // From llama-tokenize (build 12032) on the stories15M vocabulary.
        assert_eq!(m.tok.encode("Once upon a time, there was a little cat"), vec![1, 9038, 2501, 263, 931, 29892, 727, 471, 263, 2217, 6635]);
    }
}
