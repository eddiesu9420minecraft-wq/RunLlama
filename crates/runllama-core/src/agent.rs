//! Tool-using agent loop over llama-server's OpenAI-compatible API.
//!
//! The model asks for tools through `tool_calls`; each call is run by a
//! [`ToolHost`] and its result goes back as a `tool` message, until the model
//! answers without calling a tool or the step limit is reached. Built-in tools
//! are local and read-only. Tool output is data for the model: document text
//! is wrapped as untrusted, and every result is cut to [`MAX_RESULT_CHARS`].

use crate::db::Db;
use crate::fileengine::{self, wrap_untrusted};
use crate::{Error, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::Notify;

pub const MAX_RESULT_CHARS: usize = 8000;
pub const MAX_STEPS_LIMIT: usize = 16;

pub type ToolFuture<'a> = Pin<Box<dyn Future<Output = std::result::Result<String, String>> + Send + 'a>>;

/// Something that offers tools to the model.
pub trait ToolHost: Send + Sync {
    /// OpenAI `tools` entries.
    fn specs(&self) -> Vec<Value>;
    fn call<'a>(&'a self, name: &'a str, args: Value) -> ToolFuture<'a>;
}

#[derive(Debug, Clone, Serialize)]
pub struct Step {
    /// `tool_call`, `tool_result`, `tool_error` or `answer`.
    pub kind: String,
    pub name: Option<String>,
    pub args: Option<Value>,
    pub text: String,
    pub ms: f64,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct AgentOutput {
    pub content: String,
    pub reasoning: String,
    pub steps: Vec<Step>,
    pub cancelled: bool,
    /// The step limit was reached and the model was asked to answer without tools.
    pub hit_step_limit: bool,
}

fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push_str("\n[... cut: result too long]");
    out
}

#[allow(clippy::too_many_arguments)]
pub async fn run(
    http: &reqwest::Client,
    base_url: &str,
    api_key: Option<&str>,
    mut messages: Vec<Value>,
    sampling: &crate::chat::Sampling,
    tools: &dyn ToolHost,
    max_steps: usize,
    cancel: Arc<Notify>,
    mut on_step: impl FnMut(&Step),
) -> Result<AgentOutput> {
    let specs = tools.specs();
    let mut out = AgentOutput::default();
    let max_steps = max_steps.clamp(1, MAX_STEPS_LIMIT);
    let mut step = 0;
    loop {
        let final_round = step >= max_steps;
        let mut body = crate::chat::build_body(&messages, sampling);
        body["stream"] = json!(false);
        if let Some(o) = body.as_object_mut() {
            o.remove("stream_options");
        }
        if !specs.is_empty() {
            body["tools"] = json!(specs);
            body["tool_choice"] = json!(if final_round { "none" } else { "auto" });
        }
        let mut req = http.post(format!("{base_url}/v1/chat/completions")).json(&body);
        if let Some(k) = api_key {
            req = req.bearer_auth(k);
        }
        let resp = tokio::select! {
            r = req.send() => r?,
            _ = cancel.notified() => { out.cancelled = true; return Ok(out); }
        };
        let status = resp.status();
        let v: Value = tokio::select! {
            r = resp.json() => r?,
            _ = cancel.notified() => { out.cancelled = true; return Ok(out); }
        };
        if !status.is_success() {
            let msg = v.pointer("/error/message").and_then(Value::as_str).unwrap_or("request failed");
            return Err(Error::Backend(format!("llama-server returned {status}: {msg}")));
        }
        let msg = v.pointer("/choices/0/message").cloned().unwrap_or(Value::Null);
        let content = msg.get("content").and_then(Value::as_str).unwrap_or("").to_string();
        let reasoning = msg.get("reasoning_content").and_then(Value::as_str).unwrap_or("").to_string();
        let calls: Vec<Value> = msg.get("tool_calls").and_then(Value::as_array).cloned().unwrap_or_default();
        if !reasoning.is_empty() {
            if !out.reasoning.is_empty() {
                out.reasoning.push_str("\n\n");
            }
            out.reasoning.push_str(&reasoning);
        }
        if calls.is_empty() || final_round {
            out.content = content;
            out.hit_step_limit = final_round && step > 0;
            let s = Step { kind: "answer".into(), name: None, args: None, text: out.content.clone(), ms: 0.0 };
            on_step(&s);
            out.steps.push(s);
            return Ok(out);
        }
        step += 1;
        messages.push(json!({ "role": "assistant", "content": content, "tool_calls": calls }));
        for c in &calls {
            let id = c.get("id").and_then(Value::as_str).unwrap_or("call").to_string();
            let name = c.pointer("/function/name").and_then(Value::as_str).unwrap_or("").to_string();
            let raw = c.pointer("/function/arguments").cloned().unwrap_or(json!({}));
            // Arguments come as a JSON string in the OpenAI format.
            let args = match &raw {
                Value::String(s) => serde_json::from_str(s).unwrap_or(json!({ "_unparsed": s })),
                other => other.clone(),
            };
            let s = Step { kind: "tool_call".into(), name: Some(name.clone()), args: Some(args.clone()), text: String::new(), ms: 0.0 };
            on_step(&s);
            out.steps.push(s);
            let t0 = Instant::now();
            let res = tokio::select! {
                r = tools.call(&name, args) => r,
                _ = cancel.notified() => { out.cancelled = true; return Ok(out); }
            };
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            let (kind, text) = match res {
                Ok(t) => ("tool_result", cut(&t, MAX_RESULT_CHARS)),
                Err(e) => ("tool_error", cut(&format!("Error: {e}"), 2000)),
            };
            let s = Step { kind: kind.into(), name: Some(name.clone()), args: None, text: text.clone(), ms };
            on_step(&s);
            out.steps.push(s);
            messages.push(json!({ "role": "tool", "tool_call_id": id, "name": name, "content": text }));
        }
    }
}

// ---- built-in tools ------------------------------------------------------------

fn spec(name: &str, description: &str, params: Value) -> Value {
    json!({ "type": "function", "function": { "name": name, "description": description, "parameters": params } })
}

/// Local, read-only tools: arithmetic, the time, and the documents attached to this run.
pub struct Builtin {
    pub db: Arc<Db>,
    /// File Engine owner and the attachment ids the agent may read.
    pub owner: String,
    pub docs: Vec<String>,
}

impl Builtin {
    pub fn specs(&self) -> Vec<Value> {
        let mut v = vec![
            spec("calculate", "Evaluate an arithmetic expression exactly. Supports + - * / % ^, parentheses, sqrt, abs, ln, log10, sin, cos, tan, pi, e.", json!({ "type": "object", "properties": { "expression": { "type": "string" } }, "required": ["expression"] })),
            spec("current_time", "The current local date, time and time zone of this computer.", json!({ "type": "object", "properties": {} })),
        ];
        if !self.docs.is_empty() {
            v.push(spec("search_documents", "Keyword search in the documents the user attached. Returns matching passages with source labels (file, page, lines).", json!({ "type": "object", "properties": { "query": { "type": "string" }, "limit": { "type": "integer", "description": "1-8, default 5" } }, "required": ["query"] })));
            v.push(spec("read_document", "Read lines of an attached document. For PDFs give the page.", json!({ "type": "object", "properties": { "name": { "type": "string", "description": "File name as shown in sources" }, "page": { "type": "integer" }, "from_line": { "type": "integer" }, "to_line": { "type": "integer" } }, "required": ["name"] })));
        }
        v
    }

    pub fn has(&self, name: &str) -> bool {
        self.specs().iter().any(|s| s.pointer("/function/name").and_then(Value::as_str) == Some(name))
    }

    pub fn call(&self, name: &str, args: &Value) -> std::result::Result<String, String> {
        let s = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string);
        let n = |k: &str| args.get(k).and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())));
        match name {
            "calculate" => {
                let e = s("expression").ok_or("missing expression")?;
                let v = calc(&e)?;
                Ok(format_number(v))
            }
            "current_time" => Ok(chrono::Local::now().format("%Y-%m-%d %H:%M:%S %:z (%A)").to_string()),
            "search_documents" => {
                let q = s("query").ok_or("missing query")?;
                let limit = n("limit").unwrap_or(5).clamp(1, 8) as usize;
                let hits = self.db.fe_search(&self.owner, Some(&self.docs), &q, limit).map_err(|e| e.to_string())?;
                if hits.is_empty() {
                    return Ok("No passage matched. Try other keywords, or read_document from line 1.".into());
                }
                Ok(hits.iter().map(|h| wrap_untrusted(&h.source(), &cut(&h.text, 1500))).collect::<Vec<_>>().join("\n\n"))
            }
            "read_document" => {
                let want = s("name").ok_or("missing name")?.to_lowercase();
                let docs = self.db.fe_list(&self.owner, Some(&self.docs)).map_err(|e| e.to_string())?;
                // Accept a full source label ("a.pdf p.3 L1-9") as well as the bare name.
                let d = docs
                    .iter()
                    .find(|d| d.name.to_lowercase() == want)
                    .or_else(|| docs.iter().find(|d| want.starts_with(&d.name.to_lowercase())))
                    .ok_or_else(|| format!("no attached document named {want}; attached: {}", docs.iter().map(|d| d.name.as_str()).collect::<Vec<_>>().join(", ")))?;
                let from = n("from_line").unwrap_or(1) as u32;
                let to = n("to_line").map(|v| v as u32).unwrap_or(from + 80);
                let page = n("page").map(|p| p as u32).or(if d.pages.is_some() { Some(1) } else { None });
                let ex = self.db.fe_read(&self.owner, &d.id, page, from, to).map_err(|e| e.to_string())?;
                let label = fileengine::source_label(&d.name, page, ex.line_start, ex.line_end);
                let mut t = wrap_untrusted(&label, &ex.text);
                if ex.truncated {
                    t.push_str("\n(Cut to fit; read again from the next line.)");
                }
                t.push_str(&format!("\nThe document has {} lines{}.", ex.last_line, page.map(|p| format!(" on page {p} of {}", d.pages.unwrap_or(0))).unwrap_or_default()));
                Ok(t)
            }
            other => Err(format!("unknown tool {other}")),
        }
    }
}

fn format_number(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{v:.12}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Arithmetic only: no names besides the listed functions and constants, no assignment.
pub fn calc(expr: &str) -> std::result::Result<f64, String> {
    if expr.len() > 2000 {
        return Err("expression too long".into());
    }
    let toks: Vec<char> = expr.chars().filter(|c| !c.is_whitespace()).collect();
    let mut p = Calc { t: &toks, i: 0, depth: 0 };
    let v = p.sum()?;
    if p.i != toks.len() {
        return Err(format!("unexpected '{}'", toks[p.i]));
    }
    if !v.is_finite() {
        return Err("result is not a finite number".into());
    }
    Ok(v)
}

struct Calc<'a> {
    t: &'a [char],
    i: usize,
    depth: u32,
}

impl Calc<'_> {
    fn peek(&self) -> Option<char> {
        self.t.get(self.i).copied()
    }
    fn sum(&mut self) -> std::result::Result<f64, String> {
        let mut v = self.prod()?;
        while let Some(c @ ('+' | '-')) = self.peek() {
            self.i += 1;
            let r = self.prod()?;
            v = if c == '+' { v + r } else { v - r };
        }
        Ok(v)
    }
    fn prod(&mut self) -> std::result::Result<f64, String> {
        let mut v = self.unary()?;
        while let Some(c @ ('*' | '/' | '%' | '×' | '÷')) = self.peek() {
            self.i += 1;
            let r = self.unary()?;
            v = match c {
                '*' | '×' => v * r,
                '%' => {
                    if r == 0.0 {
                        return Err("modulo by zero".into());
                    }
                    v % r
                }
                _ => {
                    if r == 0.0 {
                        return Err("division by zero".into());
                    }
                    v / r
                }
            };
        }
        Ok(v)
    }
    fn unary(&mut self) -> std::result::Result<f64, String> {
        match self.peek() {
            Some('-') => {
                self.i += 1;
                Ok(-self.unary()?)
            }
            Some('+') => {
                self.i += 1;
                self.unary()
            }
            _ => self.power(),
        }
    }
    fn power(&mut self) -> std::result::Result<f64, String> {
        let b = self.atom()?;
        if self.peek() == Some('^') {
            self.i += 1;
            let e = self.unary()?; // right-associative
            return Ok(b.powf(e));
        }
        Ok(b)
    }
    fn atom(&mut self) -> std::result::Result<f64, String> {
        self.depth += 1;
        if self.depth > 200 {
            return Err("expression nested too deeply".into());
        }
        let r = self.atom_inner();
        self.depth -= 1;
        r
    }
    fn atom_inner(&mut self) -> std::result::Result<f64, String> {
        match self.peek() {
            Some('(') => {
                self.i += 1;
                let v = self.sum()?;
                if self.peek() != Some(')') {
                    return Err("missing )".into());
                }
                self.i += 1;
                Ok(v)
            }
            Some(c) if c.is_ascii_digit() || c == '.' => {
                let st = self.i;
                while matches!(self.peek(), Some(c) if c.is_ascii_digit() || c == '.' || c == ',' || c == '_') {
                    self.i += 1;
                }
                if matches!(self.peek(), Some('e' | 'E')) && matches!(self.t.get(self.i + 1), Some(c) if c.is_ascii_digit() || *c == '-' || *c == '+') {
                    self.i += 2;
                    while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
                        self.i += 1;
                    }
                }
                let s: String = self.t[st..self.i].iter().filter(|c| **c != ',' && **c != '_').collect();
                s.parse::<f64>().map_err(|_| format!("bad number {s}"))
            }
            Some(c) if c.is_ascii_alphabetic() => {
                let st = self.i;
                while matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric()) {
                    self.i += 1;
                }
                let name: String = self.t[st..self.i].iter().collect::<String>().to_lowercase();
                match name.as_str() {
                    "pi" => return Ok(std::f64::consts::PI),
                    "e" => return Ok(std::f64::consts::E),
                    _ => {}
                }
                if self.peek() != Some('(') {
                    return Err(format!("unknown name {name}"));
                }
                let x = self.atom()?;
                Ok(match name.as_str() {
                    "sqrt" => x.sqrt(),
                    "abs" => x.abs(),
                    "ln" => x.ln(),
                    "log" | "log10" => x.log10(),
                    "sin" => x.sin(),
                    "cos" => x.cos(),
                    "tan" => x.tan(),
                    "exp" => x.exp(),
                    "round" => x.round(),
                    "floor" => x.floor(),
                    "ceil" => x.ceil(),
                    _ => return Err(format!("unknown function {name}")),
                })
            }
            Some(c) => Err(format!("unexpected '{c}'")),
            None => Err("expression ended early".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculator() {
        assert_eq!(calc("1234*5678").unwrap(), 7006652.0);
        assert_eq!(calc("2^3^2").unwrap(), 512.0);
        assert_eq!(calc("-2^2").unwrap(), -4.0);
        assert_eq!(calc("(1+2)*3 - 4/2").unwrap(), 7.0);
        assert_eq!(calc("1,000,000 * 3").unwrap(), 3_000_000.0);
        assert!((calc("sqrt(2)*sqrt(2)").unwrap() - 2.0).abs() < 1e-12);
        assert_eq!(calc("10 % 4").unwrap(), 2.0);
        assert_eq!(calc("1.5e3 + 1").unwrap(), 1501.0);
        assert!(calc("1/0").is_err());
        assert!(calc("system(1)").is_err());
        assert!(calc("2 +").is_err());
        assert!(calc(&"(".repeat(1000)).is_err());
        assert_eq!(format_number(calc("1/4").unwrap()), "0.25");
        assert_eq!(format_number(7006652.0), "7006652");
    }

    #[test]
    fn builtin_tools_without_documents() {
        let db = Arc::new(Db::open(std::path::Path::new(":memory:")).unwrap());
        let b = Builtin { db, owner: "app".into(), docs: vec![] };
        let names: Vec<String> = b.specs().iter().map(|s| s["function"]["name"].as_str().unwrap().to_string()).collect();
        assert_eq!(names, vec!["calculate", "current_time"]);
        assert_eq!(b.call("calculate", &json!({ "expression": "6*7" })).unwrap(), "42");
        assert!(b.call("read_document", &json!({ "name": "x" })).is_err() || !b.has("read_document"));
        assert!(b.call("delete_files", &json!({})).is_err());
    }
}
