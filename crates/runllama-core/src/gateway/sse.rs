//! Token counting for responses passing through the gateway.

use bytes::Bytes;
use serde_json::Value;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Metrics {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    /// From llama-server's `timings`: tokens generated and the time it took.
    pub gen_tokens: u64,
    pub gen_ms: f64,
}

fn u(v: &Value, p: &str) -> Option<u64> {
    v.pointer(p).and_then(|x| x.as_u64())
}

/// Reads `usage` (OpenAI) and `timings` (llama-server) from a response or chunk.
/// Without `usage`, llama-server's own counts in `timings` are used.
pub fn metrics_of(v: &Value) -> Metrics {
    let mut m = Metrics::default();
    if let (Some(n), Some(ms)) = (u(v, "/timings/predicted_n"), v.pointer("/timings/predicted_ms").and_then(|x| x.as_f64())) {
        m.gen_tokens = n;
        m.gen_ms = ms;
    }
    if v.get("usage").is_some_and(|x| x.is_object()) {
        m.prompt_tokens = u(v, "/usage/prompt_tokens").unwrap_or(0);
        m.completion_tokens = u(v, "/usage/completion_tokens").unwrap_or(0);
    } else if v.get("timings").is_some() {
        m.prompt_tokens = u(v, "/timings/prompt_n").unwrap_or(0);
        m.completion_tokens = m.gen_tokens;
    }
    m
}

/// Splits a server-sent event stream into events, reads the token counts,
/// and passes the events on unchanged, except the usage-only chunk when the
/// gateway asked for it on the client's behalf.
pub struct SseMeter {
    buf: Vec<u8>,
    strip_usage_chunk: bool,
    usage: Option<(u64, u64)>,
    timings: Option<Metrics>,
    /// Content chunks seen, the last-resort completion count.
    chunks: u64,
}

fn event_end(buf: &[u8]) -> Option<usize> {
    let mut i = 0;
    while i + 1 < buf.len() {
        if buf[i] == b'\n' {
            if buf[i + 1] == b'\n' {
                return Some(i + 2);
            }
            if buf[i + 1] == b'\r' && buf.get(i + 2) == Some(&b'\n') {
                return Some(i + 3);
            }
        }
        i += 1;
    }
    None
}

impl SseMeter {
    pub fn new(strip_usage_chunk: bool) -> Self {
        Self { buf: Vec::new(), strip_usage_chunk, usage: None, timings: None, chunks: 0 }
    }

    /// Takes bytes from upstream and returns the bytes to send on (whole events only).
    pub fn feed(&mut self, data: &[u8]) -> Bytes {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        while let Some(end) = event_end(&self.buf) {
            let ev: Vec<u8> = self.buf.drain(..end).collect();
            if self.inspect(&ev) {
                out.extend_from_slice(&ev);
            }
        }
        Bytes::from(out)
    }

    /// Whatever is left when the stream ends.
    pub fn flush(&mut self) -> Bytes {
        let ev = std::mem::take(&mut self.buf);
        if ev.is_empty() || !self.inspect(&ev) {
            return Bytes::new();
        }
        Bytes::from(ev)
    }

    /// Reads one event; false when it must not be forwarded.
    fn inspect(&mut self, ev: &[u8]) -> bool {
        let text = String::from_utf8_lossy(ev);
        let mut keep = true;
        for line in text.lines() {
            let Some(data) = line.strip_prefix("data:") else { continue };
            let data = data.trim();
            if data.is_empty() || data == "[DONE]" {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
            let has_choices = v.get("choices").and_then(|c| c.as_array()).is_some_and(|c| !c.is_empty());
            if has_choices {
                self.chunks += 1;
            }
            if v.get("timings").is_some() {
                self.timings = Some(metrics_of(&v));
            }
            if v.get("usage").is_some_and(|x| x.is_object()) {
                let m = metrics_of(&v);
                self.usage = Some((m.prompt_tokens, m.completion_tokens));
                if self.strip_usage_chunk && !has_choices {
                    keep = false;
                }
            }
        }
        keep
    }

    pub fn metrics(&self) -> Metrics {
        let mut m = self.timings.unwrap_or_default();
        match self.usage {
            Some((p, c)) => {
                m.prompt_tokens = p;
                m.completion_tokens = c;
            }
            None if self.timings.is_none() => {
                // Neither usage nor timings: one token per content chunk.
                m.completion_tokens = self.chunks;
            }
            None => {}
        }
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_usage_and_timings() {
        let v: Value = serde_json::from_str(
            r#"{"choices":[],"usage":{"prompt_tokens":12,"completion_tokens":34,"total_tokens":46},
                "timings":{"prompt_n":3,"predicted_n":34,"predicted_ms":500.0}}"#,
        )
        .unwrap();
        assert_eq!(metrics_of(&v), Metrics { prompt_tokens: 12, completion_tokens: 34, gen_tokens: 34, gen_ms: 500.0 });
        // Embeddings: usage without completion tokens.
        let e: Value = serde_json::from_str(r#"{"data":[],"usage":{"prompt_tokens":7,"total_tokens":7}}"#).unwrap();
        assert_eq!(metrics_of(&e).prompt_tokens, 7);
        // Only timings: llama-server's own counts.
        let t: Value = serde_json::from_str(r#"{"timings":{"prompt_n":5,"predicted_n":9,"predicted_ms":90.0}}"#).unwrap();
        assert_eq!(metrics_of(&t), Metrics { prompt_tokens: 5, completion_tokens: 9, gen_tokens: 9, gen_ms: 90.0 });
    }

    #[test]
    fn stream_split_across_chunks_and_usage_chunk_stripped() {
        let stream = "data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n\
                      data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"timings\":{\"prompt_n\":4,\"predicted_n\":2,\"predicted_ms\":20.0}}\n\n\
                      data: {\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2}}\n\n\
                      data: [DONE]\n\n";
        for strip in [false, true] {
            let mut m = SseMeter::new(strip);
            let mut out = Vec::new();
            // Feed in awkward 7-byte pieces.
            for piece in stream.as_bytes().chunks(7) {
                out.extend_from_slice(&m.feed(piece));
            }
            out.extend_from_slice(&m.flush());
            let out = String::from_utf8(out).unwrap();
            assert_eq!(out.contains("\"usage\""), !strip);
            assert!(out.ends_with("data: [DONE]\n\n"));
            assert!(out.contains("\"content\":\"Hi\""));
            assert_eq!(m.metrics(), Metrics { prompt_tokens: 10, completion_tokens: 2, gen_tokens: 2, gen_ms: 20.0 });
        }
    }

    #[test]
    fn falls_back_to_chunk_count() {
        let mut m = SseMeter::new(false);
        m.feed(b"data: {\"choices\":[{\"delta\":{\"content\":\"a\"}}]}\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"b\"}}]}\n\n");
        assert_eq!(m.metrics().completion_tokens, 2);
    }
}
