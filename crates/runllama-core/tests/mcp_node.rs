//! MCP client against a small stdio server written for Node.js. Skipped when
//! `node` is not installed.

use runllama_core::mcp::{Client, ServerConfig};
use serde_json::json;

const SERVER: &str = r#"
const rl = require('readline').createInterface({ input: process.stdin });
const send = (m) => process.stdout.write(JSON.stringify(m) + '\n');
let asked = false;
rl.on('line', (line) => {
  const m = JSON.parse(line);
  if (m.method === 'initialize') {
    // Ask the client for something it does not offer before answering.
    send({ jsonrpc: '2.0', id: 'srv-1', method: 'roots/list', params: {} });
    send({ jsonrpc: '2.0', id: m.id, result: { protocolVersion: '2025-06-18', capabilities: { tools: {} }, serverInfo: { name: 'test-mcp', version: '1.0' } } });
  } else if (m.id === 'srv-1') {
    asked = true; // the client's error reply
  } else if (m.method === 'tools/list') {
    if (!m.params || !m.params.cursor) send({ jsonrpc: '2.0', id: m.id, result: { tools: [{ name: 'add', description: 'Add two numbers', inputSchema: { type: 'object', properties: { a: { type: 'number' }, b: { type: 'number' } } } }], nextCursor: 'p2' } });
    else send({ jsonrpc: '2.0', id: m.id, result: { tools: [{ name: 'fail', description: 'Always fails', inputSchema: { type: 'object' } }, { name: 'asked', inputSchema: { type: 'object' } }] } });
  } else if (m.method === 'tools/call') {
    const a = m.params.arguments || {};
    if (m.params.name === 'add') send({ jsonrpc: '2.0', id: m.id, result: { content: [{ type: 'text', text: String(a.a + a.b) }] } });
    else if (m.params.name === 'asked') send({ jsonrpc: '2.0', id: m.id, result: { content: [{ type: 'text', text: String(asked) }] } });
    else send({ jsonrpc: '2.0', id: m.id, result: { content: [{ type: 'text', text: 'it broke' }], isError: true } });
  }
});
"#;

fn node() -> Option<String> {
    for c in ["C:\\Program Files\\nodejs\\node.exe", "/usr/bin/node", "/usr/local/bin/node", "/opt/homebrew/bin/node"] {
        if std::path::Path::new(c).is_file() {
            return Some(c.to_string());
        }
    }
    None
}

#[tokio::test]
async fn talks_to_a_stdio_server() {
    let Some(node) = node() else {
        eprintln!("node not installed; skipped");
        return;
    };
    let dir = std::env::temp_dir().join(format!("runllama-mcp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("server.js");
    std::fs::write(&script, SERVER).unwrap();
    let cfg = ServerConfig { id: "t".into(), name: "test".into(), command: node, args: vec![script.to_string_lossy().into_owned()], enabled: true, allowed: vec![] };

    let mut c = Client::start(&cfg).await.unwrap();
    assert_eq!(c.server_info["name"], "test-mcp");
    let tools = c.list_tools().await.unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["add", "fail", "asked"], "both pages read");
    assert_eq!(c.call("add", json!({ "a": 2, "b": 3 })).await.unwrap(), "5");
    assert_eq!(c.call("fail", json!({})).await.unwrap_err(), "it broke");
    assert_eq!(c.call("asked", json!({})).await.unwrap(), "true", "server request was answered");
    c.stop().await;
    let _ = std::fs::remove_dir_all(&dir);
}
