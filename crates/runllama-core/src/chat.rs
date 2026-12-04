//! Streaming chat against a running llama-server (OpenAI-compatible API).
//!
//! Token counts and speeds are taken from the `timings` object llama-server
//! attaches to the final chunk. Time-to-first-token and total wall time are
//! measured here with a monotonic clock.

use crate::{Error, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::Notify;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Sampling {
    pub temperature: f32,
    pub top_p: f32,
    pub top_k: i32,
    pub min_p: f32,
    pub repeat_penalty: f32,
    /// -1 = random.
    pub seed: i64,
    /// -1 = until the model stops or the context is full.
    pub max_tokens: i32,
}

impl Default for Sampling {
    fn default() -> Self {
        Self {
            temperature: 0.7,
            top_p: 0.95,
            top_k: 40,
            min_p: 0.05,
            repeat_penalty: 1.0,
            seed: -1,
            max_tokens: -1,
        }
    }
}

/// Measured statistics of one completion.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChatStats {
    /// Client-side: request sent -> first streamed token (reasoning or content).
    pub ttft_ms: Option<f64>,
    /// Client-side wall time of the whole request.
    pub total_ms: f64,
    /// Server-reported: tokens evaluated for the prompt in this request (cached tokens excluded).
    pub prompt_tokens: Option<u64>,
    pub prompt_ms: Option<f64>,
    pub prompt_tps: Option<f64>,
    /// Server-reported: tokens generated.
    pub gen_tokens: Option<u64>,
    pub gen_ms: Option<f64>,
    pub gen_tps: Option<f64>,
    /// Prompt tokens reused from the server's cache.
    pub cached_tokens: Option<u64>,
    /// Total tokens now held in the context (prompt + generated), from `usage`.
    pub context_tokens: Option<u64>,
    pub finish_reason: Option<String>,
    /// False when the server did not send a `timings` object.
    pub server_timings: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatEvent {
    Content { text: String },
    Reasoning { text: String },
}

#[derive(Debug, Clone, Default)]
pub struct ChatOutput {
    pub content: String,
    pub reasoning: String,
    pub stats: ChatStats,
    pub cancelled: bool,
}

const THINK_OPEN: &str = "<think>";
const THINK_CLOSE: &str = "</think>";

/// Moves reasoning that a model wrote inline into `reasoning`.
///
/// Same rules as `src/lib/think.ts` (final, non-streaming form):
/// `<think>r</think>a`, and `r</think>a` when the template opened the tag in
/// the prompt. The second form is only used when the server did not separate
/// reasoning itself and the tag comes before any code block, so an answer
/// that merely mentions `</think>` is left alone.
pub fn split_think(content: &str, reasoning: &str) -> (String, String) {
    let join = |a: &str, b: &str| match (a.is_empty(), b.is_empty()) {
        (false, false) => format!("{a}
{b}"),
        (true, _) => b.to_string(),
        _ => a.to_string(),
    };
    let lead = content.trim_start();
    if let Some(body) = lead.strip_prefix(THINK_OPEN) {
        return match body.find(THINK_CLOSE) {
            Some(end) => (
                body[end + THINK_CLOSE.len()..].trim_start().to_string(),
                join(reasoning, body[..end].trim()),
            ),
            // Cut off while still thinking (stopped, or max tokens reached).
            None => (String::new(), join(reasoning, body.trim())),
        };
    }
    if reasoning.is_empty() {
        if let Some(end) = content.find(THINK_CLOSE) {
            let before_fence = content.find("```").map_or(true, |f| end < f);
            if before_fence && !content[..end].contains(THINK_OPEN) {
                return (
                    content[end + THINK_CLOSE.len()..].trim_start().to_string(),
                    content[..end].trim().to_string(),
                );
            }
        }
    }
    (content.to_string(), reasoning.to_string())
}

pub fn build_body(messages: &[Value], sampling: &Sampling) -> Value {
    let mut body = json!({
        "messages": messages,
        "stream": true,
        "stream_options": { "include_usage": true },
        "timings_per_token": false,
        "cache_prompt": true,
        "temperature": sampling.temperature,
        "top_p": sampling.top_p,
        "top_k": sampling.top_k,
        "min_p": sampling.min_p,
        "repeat_penalty": sampling.repeat_penalty,
    });
    if sampling.seed >= 0 {
        body["seed"] = json!(sampling.seed);
    }
    if sampling.max_tokens > 0 {
        body["max_tokens"] = json!(sampling.max_tokens);
    }
    body
}

fn apply_timings(stats: &mut ChatStats, t: &Value) {
    let f = |k: &str| t.get(k).and_then(|v| v.as_f64());
    let u = |k: &str| t.get(k).and_then(|v| v.as_u64());
    stats.server_timings = true;
    stats.prompt_tokens = u("prompt_n");
    stats.prompt_ms = f("prompt_ms");
    stats.prompt_tps = f("prompt_per_second");
    stats.gen_tokens = u("predicted_n");
    stats.gen_ms = f("predicted_ms");
    stats.gen_tps = f("predicted_per_second");
    if let Some(c) = u("cache_n") {
        stats.cached_tokens = Some(c);
    }
}

/// Sends a chat completion request and streams deltas to `on_event`.
/// `cancel.notify_one()` aborts the request; the partial output is returned
/// with `cancelled = true`.
pub async fn stream_chat(
    http: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
    messages: &[Value],
    sampling: &Sampling,
    cancel: Arc<Notify>,
    mut on_event: impl FnMut(ChatEvent),
) -> Result<ChatOutput> {
    let body = build_body(messages, sampling);
    let make = || {
        let mut req = http.post(format!("{base_url}/v1/chat/completions")).json(&body);
        if let Some(k) = api_key {
            req = req.bearer_auth(k);
        }
        req
    };
    let started = Instant::now();
    let mut out = ChatOutput::default();

    // A kept-alive connection that llama-server has just closed fails before
    // the request reaches it (measured: no task in the server log). Such a
    // send is retried once on a fresh connection; any reply, even an error
    // status, is never retried.
    let send = async {
        match make().send().await {
            Err(e) if e.is_request() || e.is_connect() => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                make().send().await
            }
            r => r,
        }
    };
    let resp = tokio::select! {
        r = send => r?,
        _ = cancel.notified() => {
            out.cancelled = true;
            out.stats.total_ms = started.elapsed().as_secs_f64() * 1000.0;
            return Ok(out);
        }
    };
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let msg = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.pointer("/error/message").and_then(|m| m.as_str()).map(str::to_string))
            .unwrap_or(text);
        return Err(Error::Backend(format!("llama-server returned {status}: {msg}")));
    }

    let mut stream = resp.bytes_stream();
    let mut buf: Vec<u8> = Vec::new();
    let mut done = false;

    while !done {
        let chunk = tokio::select! {
            c = stream.next() => c,
            _ = cancel.notified() => {
                out.cancelled = true;
                break;
            }
        };
        let Some(chunk) = chunk else { break };
        buf.extend_from_slice(&chunk?);

        while let Some(nl) = buf.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = buf.drain(..=nl).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim();
            let Some(data) = line.strip_prefix("data:") else { continue };
            let data = data.trim();
            if data == "[DONE]" {
                done = true;
                break;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
            if let Some(err) = v.get("error") {
                let msg = err.get("message").and_then(|m| m.as_str()).unwrap_or("unknown error");
                return Err(Error::Backend(msg.to_string()));
            }
            if let Some(choice) = v.pointer("/choices/0") {
                if let Some(delta) = choice.get("delta") {
                    if let Some(t) = delta.get("reasoning_content").and_then(|x| x.as_str()) {
                        if !t.is_empty() {
                            out.stats.ttft_ms.get_or_insert(started.elapsed().as_secs_f64() * 1000.0);
                            out.reasoning.push_str(t);
                            on_event(ChatEvent::Reasoning { text: t.to_string() });
                        }
                    }
                    if let Some(t) = delta.get("content").and_then(|x| x.as_str()) {
                        if !t.is_empty() {
                            out.stats.ttft_ms.get_or_insert(started.elapsed().as_secs_f64() * 1000.0);
                            out.content.push_str(t);
                            on_event(ChatEvent::Content { text: t.to_string() });
                        }
                    }
                }
                if let Some(fr) = choice.get("finish_reason").and_then(|x| x.as_str()) {
                    out.stats.finish_reason = Some(fr.to_string());
                }
            }
            if let Some(t) = v.get("timings").filter(|t| t.is_object()) {
                apply_timings(&mut out.stats, t);
            }
            if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
                out.stats.context_tokens = u.get("total_tokens").and_then(|x| x.as_u64());
                if out.stats.cached_tokens.is_none() {
                    out.stats.cached_tokens = u.pointer("/prompt_tokens_details/cached_tokens").and_then(|x| x.as_u64());
                }
            }
        }
    }
    let (content, reasoning) = split_think(&out.content, &out.reasoning);
    out.content = content;
    out.reasoning = reasoning;
    out.stats.total_ms = started.elapsed().as_secs_f64() * 1000.0;
    if out.cancelled && out.stats.finish_reason.is_none() {
        out.stats.finish_reason = Some("cancelled".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::split_think;

    fn st(c: &str, r: &str) -> (String, String) {
        split_think(c, r)
    }

    #[test]
    fn server_separated_reasoning_is_kept() {
        assert_eq!(st("answer", "why"), ("answer".into(), "why".into()));
        assert_eq!(st("The tag </think> is mentioned", "why"), ("The tag </think> is mentioned".into(), "why".into()));
    }

    #[test]
    fn inline_think_block() {
        assert_eq!(st("<think>a b</think>

Answer", ""), ("Answer".into(), "a b".into()));
        assert_eq!(st("
<think>
plan
</think>Answer", ""), ("Answer".into(), "plan".into()));
    }

    #[test]
    fn opened_in_prompt() {
        assert_eq!(st("plan here</think>Final", ""), ("Final".into(), "plan here".into()));
    }

    #[test]
    fn cut_off_while_thinking() {
        assert_eq!(st("<think>step 1", ""), ("".into(), "step 1".into()));
    }

    #[test]
    fn tag_inside_code_is_content() {
        let c = "Use ```
</think>
``` tags";
        assert_eq!(st(c, ""), (c.into(), "".into()));
    }

    #[test]
    fn multibyte_text_is_safe() {
        assert_eq!(st("<think>先想一下</think>你好", ""), ("你好".into(), "先想一下".into()));
    }
}
