//! Experimental pure-Rust inference engine (CPU only).
//!
//! Correctness first: the output is compared token by token with llama.cpp
//! on the same GGUF file. Supported today: architecture `llama`, the
//! SentencePiece tokenizer, and F32/F16/BF16/Q4_0/Q4_1/Q5_0/Q5_1/Q8_0/
//! Q4_K/Q5_K/Q6_K weights. llama.cpp stays the engine the app uses.

pub mod gguf;
pub mod llama;
pub mod qdot;
pub mod quant;
pub mod tokenizer;

pub use llama::{GenStats, Model};
