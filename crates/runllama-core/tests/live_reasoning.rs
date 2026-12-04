//! Live test against a real model. Skipped unless both variables are set:
//!   RUNLLAMA_TEST_SERVER = path to llama-server
//!   RUNLLAMA_TEST_THINKING_MODEL = path to a GGUF that reasons (e.g. Qwen3.5)
//! Run: cargo test -p runllama-core --test live_reasoning -- --ignored --nocapture

use runllama_core::chat::{self, ChatEvent, Sampling};
use runllama_core::server::{LaunchParams, ModelManager};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

async fn ask(mgr: &ModelManager, extra: &str) -> (String, String, String, usize) {
    let exe = std::env::var("RUNLLAMA_TEST_SERVER").unwrap();
    let model = std::env::var("RUNLLAMA_TEST_THINKING_MODEL").unwrap();
    let params = LaunchParams { model_path: model, ctx_size: 4096, extra_args: extra.into(), ..Default::default() };
    let info = mgr.start(exe.as_ref(), params, Duration::from_secs(300)).await.expect("model loads");
    let msgs = [json!({"role": "user", "content": "What is 17 + 25? Reply with the number only."})];
    let sampling = Sampling { max_tokens: 1500, temperature: 0.0, ..Default::default() };
    let mut raw_content = String::new();
    let mut reasoning_events = 0;
    let out = chat::stream_chat(mgr.http(), &info.base_url, None, &msgs, &sampling, Arc::new(Notify::new()), |ev| match ev {
        ChatEvent::Content { text } => raw_content.push_str(&text),
        ChatEvent::Reasoning { .. } => reasoning_events += 1,
    })
    .await
    .expect("chat works");
    mgr.stop();
    (raw_content, out.content, out.reasoning, reasoning_events)
}

#[tokio::test]
#[ignore]
async fn reasoning_is_separated_with_and_without_server_parsing() {
    let mgr = ModelManager::new();

    // Default: llama-server extracts reasoning into reasoning_content.
    let (raw, content, reasoning, events) = ask(&mgr, "").await;
    println!("[server parsing] reasoning events {events}, raw content {:?}", &raw[..raw.len().min(80)]);
    println!("[server parsing] content {:?} | reasoning {} chars", content, reasoning.len());
    assert!(!raw.contains("<think>") && !raw.contains("</think>"));
    assert!(content.contains("42"));

    // --reasoning-format none: the model's tags arrive inline in content.
    let (raw, content, reasoning, events) = ask(&mgr, "--reasoning-format none").await;
    println!("[inline tags] reasoning events {events}, raw content starts {:?}", &raw[..raw.len().min(80)]);
    println!("[inline tags] content {:?} | reasoning {} chars", content, reasoning.len());
    assert!(raw.contains("</think>"), "server should have sent the tags inline");
    assert!(!content.contains("<think>") && !content.contains("</think>"), "tags must not reach the answer");
    assert!(content.contains("42"));
    assert!(!reasoning.is_empty());
}
