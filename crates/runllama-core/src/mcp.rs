//! Model Context Protocol client (stdio transport).
//!
//! Only servers the user adds are started, and only when used. The program is
//! started directly with an argument list, never through a shell, so nothing
//! in a name or argument is interpreted as a command. Batch files are refused
//! because Windows runs them through `cmd.exe`, which re-parses arguments. A
//! tool can be called only after the user has allowed it (see `allowed`).

use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};

const PROTOCOL: &str = "2025-06-18";
const TIMEOUT: Duration = Duration::from_secs(30);
const MAX_LINE: usize = 8 << 20;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ServerConfig {
    pub id: String,
    pub name: String,
    /// Program to run: an absolute path, or a program name found on PATH.
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Tool names the user allowed the agent to call.
    #[serde(default)]
    pub allowed: Vec<String>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
}

/// Checks a configuration before it is saved or started. Codes are stable for the UI.
pub fn validate(c: &ServerConfig) -> std::result::Result<(), &'static str> {
    let name = c.name.trim();
    if name.is_empty() || name.chars().count() > 64 {
        return Err("mcp_bad_name");
    }
    let cmd = c.command.trim();
    if cmd.is_empty() || cmd.contains('\0') || cmd.len() > 1024 {
        return Err("mcp_bad_command");
    }
    let lower = cmd.to_lowercase();
    if [".bat", ".cmd", ".ps1", ".vbs", ".lnk"].iter().any(|e| lower.ends_with(e)) {
        return Err("mcp_script_refused");
    }
    let p = Path::new(cmd);
    if (cmd.contains('/') || cmd.contains('\\')) && !(p.is_absolute() && p.is_file()) {
        return Err("mcp_command_not_found");
    }
    if c.args.len() > 64 || c.args.iter().any(|a| a.contains('\0') || a.len() > 4096) {
        return Err("mcp_bad_args");
    }
    Ok(())
}

/// Name the model sees: `mcp_<server>_<tool>`, letters, digits, `_` and `-` only, at most 64 chars.
pub fn exposed_name(server: &str, tool: &str) -> String {
    let clean = |s: &str| s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect::<String>();
    let mut n = format!("mcp_{}_{}", clean(server), clean(tool));
    n.truncate(64);
    n
}

pub struct Client {
    child: Child,
    stdin: ChildStdin,
    out: BufReader<ChildStdout>,
    next: u64,
    pub server_info: Value,
}

impl Client {
    pub async fn start(c: &ServerConfig) -> Result<Self> {
        validate(c).map_err(|e| Error::Invalid(e.into()))?;
        let mut cmd = tokio::process::Command::new(c.command.trim());
        cmd.args(&c.args).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        let mut child = cmd.spawn().map_err(|e| Error::Invalid(format!("mcp_start_failed: {e}")))?;
        let stdin = child.stdin.take().ok_or_else(|| Error::Invalid("mcp_start_failed: no stdin".into()))?;
        let out = BufReader::new(child.stdout.take().ok_or_else(|| Error::Invalid("mcp_start_failed: no stdout".into()))?);
        let mut cl = Client { child, stdin, out, next: 1, server_info: Value::Null };
        let init = cl
            .request("initialize", json!({ "protocolVersion": PROTOCOL, "capabilities": {}, "clientInfo": { "name": "RunLlama", "version": env!("CARGO_PKG_VERSION") } }))
            .await?;
        cl.server_info = init.get("serverInfo").cloned().unwrap_or(Value::Null);
        cl.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await?;
        Ok(cl)
    }

    async fn send(&mut self, v: &Value) -> Result<()> {
        let mut line = serde_json::to_vec(v)?;
        line.push(b'\n');
        self.stdin.write_all(&line).await?;
        self.stdin.flush().await?;
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next;
        self.next += 1;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).await?;
        let wait = async {
            loop {
                let mut line = String::new();
                let n = self.out.read_line(&mut line).await?;
                if n == 0 {
                    return Err(Error::Invalid("mcp_server_exited".into()));
                }
                if line.len() > MAX_LINE {
                    return Err(Error::Invalid("mcp_message_too_large".into()));
                }
                let Ok(v) = serde_json::from_str::<Value>(line.trim()) else { continue };
                if v.get("method").is_some() {
                    // A request from the server (sampling, roots, ...): not offered.
                    if let Some(rid) = v.get("id") {
                        let rid = rid.clone();
                        self.send(&json!({ "jsonrpc": "2.0", "id": rid, "error": { "code": -32601, "message": "not supported by RunLlama" } })).await?;
                    }
                    continue;
                }
                if v.get("id").and_then(Value::as_u64) == Some(id) {
                    if let Some(e) = v.get("error") {
                        return Err(Error::Backend(format!("MCP error: {}", e.get("message").and_then(Value::as_str).unwrap_or("unknown"))));
                    }
                    return Ok(v.get("result").cloned().unwrap_or(Value::Null));
                }
            }
        };
        tokio::time::timeout(TIMEOUT, wait).await.map_err(|_| Error::Invalid("mcp_timeout".into()))?
    }

    pub async fn list_tools(&mut self) -> Result<Vec<Tool>> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..20 {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let r = self.request("tools/list", params).await?;
            for t in r.get("tools").and_then(Value::as_array).cloned().unwrap_or_default() {
                let Some(name) = t.get("name").and_then(Value::as_str) else { continue };
                tools.push(Tool {
                    name: name.to_string(),
                    description: t.get("description").and_then(Value::as_str).unwrap_or("").chars().take(1024).collect(),
                    input_schema: t.get("inputSchema").cloned().unwrap_or(json!({ "type": "object", "properties": {} })),
                });
            }
            cursor = r.get("nextCursor").and_then(Value::as_str).map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }

    /// Calls a tool. Text content is joined; other content types are noted, not passed on.
    pub async fn call(&mut self, name: &str, args: Value) -> std::result::Result<String, String> {
        let r = self.request("tools/call", json!({ "name": name, "arguments": args })).await.map_err(|e| e.to_string())?;
        let mut text = Vec::new();
        for c in r.get("content").and_then(Value::as_array).cloned().unwrap_or_default() {
            match c.get("type").and_then(Value::as_str) {
                Some("text") => text.push(c.get("text").and_then(Value::as_str).unwrap_or("").to_string()),
                Some(t) => text.push(format!("[{t} content not shown]")),
                None => {}
            }
        }
        if text.is_empty() {
            if let Some(s) = r.get("structuredContent") {
                text.push(s.to_string());
            }
        }
        let body = text.join("\n");
        if r.get("isError").and_then(Value::as_bool) == Some(true) {
            return Err(body);
        }
        Ok(body)
    }

    pub async fn stop(mut self) {
        let _ = self.child.kill().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(cmd: &str) -> ServerConfig {
        ServerConfig { id: "x".into(), name: "test".into(), command: cmd.into(), args: vec![], enabled: true, allowed: vec![] }
    }

    #[test]
    fn validation() {
        assert_eq!(validate(&cfg("node")), Ok(()));
        assert_eq!(validate(&cfg("C:\\tools\\run.cmd")), Err("mcp_script_refused"));
        assert_eq!(validate(&cfg("evil.BAT")), Err("mcp_script_refused"));
        assert_eq!(validate(&cfg("relative\\server.exe")), Err("mcp_command_not_found"));
        assert_eq!(validate(&cfg("")), Err("mcp_bad_command"));
        let mut c = cfg("node");
        c.name = " ".into();
        assert_eq!(validate(&c), Err("mcp_bad_name"));
        assert_eq!(exposed_name("My Files", "read file!"), "mcp_My_Files_read_file_");
        assert!(exposed_name(&"a".repeat(100), "b").len() <= 64);
    }
}
