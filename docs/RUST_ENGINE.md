# Rust inference engine (experimental)

Status: **experimental, CLI only** (`runllama engine`). The desktop app keeps using llama.cpp.
Goal of this stage: correctness first, measured against llama.cpp on the same GGUF file.

## What is implemented

| Part | File | Notes |
|---|---|---|
| GGUF reader | `crates/runllama-core/src/engine/gguf.rs` | Full metadata + tensor table; every count, length, dimension and offset is checked against the file size (the file is untrusted). |
| Weight types | `engine/quant.rs` | F32, F16, BF16, Q4_0, Q4_1, Q5_0, Q5_1, Q8_0, Q4_K, Q5_K, Q6_K. Other types are refused with a clear error. |
| Matrix-vector | `engine/qdot.rs` | Like ggml's CPU backend: activations are quantized to Q8_0 / Q8_1 / Q8_K (F16/BF16 rounding for float weights), then integer dot products per block. AVX2 kernel for 32-byte blocks with runtime detection, scalar fallback. |
| Tokenizer | `engine/tokenizer.rs` | SentencePiece (`tokenizer.ggml.model = "llama"`), same merge algorithm as llama.cpp's `llm_tokenizer_spm`, byte fallback. |
| Model | `engine/llama.rs` | Architecture `llama`: RMSNorm, normal RoPE, grouped-query attention, f32 KV cache, SwiGLU, tied or separate output. Greedy generation and teacher-forced scoring. |

CLI:

```
runllama engine <model.gguf> -p "prompt" -n 64 [-t threads] [--json]
runllama engine <model.gguf> --score-prompt 1,2,3 --score-forced 4,5,6   # per-step top-5 log-probs
runllama engine <vocab.gguf> --tokenize -p "text"                        # works with vocab-only files
```

## Correctness (measured 2026-12-04)

Reference: llama.cpp build 12032 (dde879bc4), `llama-server`, greedy.
Models: `llama2.c-stories15M` Q8_0 and Q6_K (25 MB each; the only llama-architecture models on this machine).

**Tokenizer**

- llama.cpp's own tokenizer test set for the SentencePiece vocabulary (`ggml-vocab-llama-spm.gguf.inp/.out`, 47 cases with Unicode, emoji, whitespace runs, byte fallback): **47 / 47 identical**.
- `"Once upon a time, there was a little cat"` on stories15M: identical to `llama-tokenize`.

**Forward pass**

The test runs on llama.cpp's own greedy tokens (teacher forcing): 3 prompts × 96 steps = 288 predictions. At each step it compares the log-probability of llama.cpp's chosen token and checks whether the top-1 matches.

| Comparison | top-1 agrees | mean \|Δ log-prob\| | max |
|---|---|---|---|
| Rust vs llama.cpp CPU (FA off, f32 KV), Q8_0 | 286 / 288 | 0.0105 | 0.151 |
| Rust vs llama.cpp CPU (FA off, f32 KV), Q6_K | 285 / 288 | 0.0121 | 0.102 |
| Rust vs llama.cpp CPU default (FA, f16 KV), Q8_0 | 286 / 288 | 0.0142 | 0.097 |
| Rust vs llama.cpp CPU default, Q6_K | 286 / 288 | 0.0200 | 0.200 |
| *llama.cpp CPU f32 vs llama.cpp CPU default*, Q8_0 | — | 0.0152 | 0.116 |
| *llama.cpp CPU f32 vs llama.cpp GPU (CUDA)*, Q8_0 | — | 0.0145 | 0.095 |
| *llama.cpp CPU 6 threads vs 1 thread* | identical | 0 | 0 |

- The Rust engine differs from llama.cpp by less than llama.cpp's own configurations differ from each other.
- Every top-1 disagreement happens where llama.cpp itself puts the top two tokens within 0.12 log-prob (near ties), e.g. "big box." vs "big box in".
- Over 128 tokens of free greedy generation, Q6_K text is identical to llama.cpp on the GPU (FA off, f32 KV).
- Quantizing activations like ggml (instead of f32 dot products) moved the mean difference only from 0.012 to 0.0105. The remaining difference is the same order as llama.cpp's own CPU / GPU / flash-attention variants.

**Untrusted input**

66 damaged copies of the model (6 truncations, 60 with 1–8 random bytes changed in the header or tensor area): 54 refused with an error, 12 still ran (the change hit weight bytes), **0 crashes**.

## Speed (same machine, CPU, stories15M, 128 tokens)

| | Prompt (tok/s) | Generation (tok/s) |
|---|---|---|
| llama.cpp CPU, 6 threads, Q8_0 | 9524 | 2156 |
| llama.cpp CPU, 6 threads, Q6_K | 9458 | 2409 |
| Rust, Q8_0, first version (dequantize to f32) | 280 | 272 |
| Rust, Q8_0, integer dots + AVX2 | 662 | 622 |
| Rust, Q6_K, integer dots + AVX2 | 613 | 605 |

The Rust engine is about 3.5–4× slower on generation and about 15× slower on the prompt. Known reasons:

- The prompt is processed one token at a time (no batched matrix-matrix product).
- Threads are spawned per large matrix; on a 15M model more threads don't help (1 and 6 threads give the same speed).
- Only the 32-byte integer dot product has a SIMD kernel; the K-quant paths are scalar.
- No mmap: the whole file is read into memory. `memmap2` was not available offline, so this was left for later.

## Not done / not tested

- Other architectures (qwen2/qwen3/qwen35, gemma, phi3, MoE), BPE tokenizers (Llama 3, Qwen), RoPE scaling. Each is refused with a clear message.
- GPU. Sampling other than greedy. Chat templates.
- Models larger than 25 MB were not tested: no llama-architecture model is on this machine, and large downloads are not allowed in nightly mode.
- Q4_0/Q4_1/Q5_0/Q5_1/Q4_K/Q5_K dot products are covered by unit tests and the code follows ggml, but no real model in those types was compared with llama.cpp.
