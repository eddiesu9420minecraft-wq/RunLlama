// Real-model verification of the RunLlama API server (API management).
// Drives the real app over CDP (WebView2 remote debugging, no real mouse or
// keyboard) and sends real HTTP requests to the gateway.
// Usage: node verify.mjs <cdpPort> <modelPath> <llamaServerExe> <outDir>
import { writeFileSync, readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { execSync } from "node:child_process";

const [cdpPort, MODEL, SERVER_EXE, OUT, DATA] = process.argv.slice(2);
const PORT = 8790;
const BASE = `http://127.0.0.1:${PORT}/v1`;
const results = [];
const secrets = new Set();
const log = (...a) => console.log(new Date().toISOString().slice(11, 19), ...a);
function check(name, ok, detail = "") {
  results.push({ name, ok: !!ok, detail });
  log(ok ? "PASS" : "FAIL", name, detail);
}

// ---- CDP --------------------------------------------------------------------
const targets = await (await fetch(`http://127.0.0.1:${cdpPort}/json`)).json();
const page = targets.find((t) => t.type === "page");
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((r) => ws.addEventListener("open", r, { once: true }));
let seq = 0;
const pending = new Map();
ws.addEventListener("message", (m) => {
  const d = JSON.parse(m.data);
  if (d.id && pending.has(d.id)) { pending.get(d.id)(d); pending.delete(d.id); }
});
const cdp = (method, params = {}) => new Promise((res) => { const id = ++seq; pending.set(id, res); ws.send(JSON.stringify({ id, method, params })); });
async function ev(expr) {
  const r = await cdp("Runtime.evaluate", { expression: `(async () => { ${expr} })()`, awaitPromise: true, returnByValue: true });
  if (r.result?.exceptionDetails) throw new Error(JSON.stringify(r.result.exceptionDetails).slice(0, 600));
  return r.result?.result?.value;
}
const invoke = (cmd, args = {}) => ev(`return await window.__TAURI_INTERNALS__.invoke(${JSON.stringify(cmd)}, ${JSON.stringify(args)});`);
async function shot(name) {
  const r = await cdp("Page.captureScreenshot", { format: "png" });
  writeFileSync(join(OUT, `${name}.png`), Buffer.from(r.result.data, "base64"));
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// ---- HTTP -------------------------------------------------------------------
async function chat(key, body = {}, path = "/chat/completions") {
  const t0 = performance.now();
  const headers = { "Content-Type": "application/json" };
  if (key) headers.Authorization = `Bearer ${key}`;
  const r = await fetch(BASE + path, {
    method: "POST", headers,
    body: JSON.stringify({ model: "gpt-4o-mini", messages: [{ role: "user", content: "Say hello in five words." }], max_tokens: 24, temperature: 0, ...body }),
  });
  const text = await r.text();
  let json = null;
  try { json = JSON.parse(text); } catch {}
  return { status: r.status, json, text, retry: r.headers.get("retry-after"), ctype: r.headers.get("content-type"), ms: performance.now() - t0 };
}
const usageOf = (r) => (r.json?.usage ? r.json.usage.prompt_tokens + r.json.usage.completion_tokens : 0);

try {
  // ---- setup ------------------------------------------------------------------
  await invoke("settings_set", { key: "llama_server_exe", value: SERVER_EXE });
  await invoke("model_import", { path: MODEL });
  const params = await invoke("profile_get", { modelPath: MODEL });
  params.ctx_size = 4096;
  params.parallel = 4;
  log("loading model…");
  await invoke("server_start", { params });
  let st;
  for (let i = 0; i < 240; i++) {
    st = await invoke("model_state");
    if (st.phase === "ready" || st.phase === "failed") break;
    await sleep(1000);
  }
  check("model loads", st.phase === "ready", st.phase === "ready" ? `${st.info.model_name}, load ${st.info.load_ms} ms, GPU ${st.info.offloaded_layers}` : JSON.stringify(st.failure));
  const pid = st.info.pid;
  const internalPort = st.info.port;

  // ---- server lifecycle -------------------------------------------------------
  let ov = await invoke("api_overview");
  check("API server is off by default", !ov.status.running && ov.config.port === PORT && !ov.config.lan && !ov.config.autostart, JSON.stringify(ov.config));
  ov = await invoke("api_server_start");
  check("API server starts on 127.0.0.1:8790", ov.status.running && ov.status.host === "127.0.0.1" && ov.status.port === PORT, `${ov.status.host}:${ov.status.port}, models ${ov.status.models}`);
  const netstat = execSync("netstat -ano -p TCP").toString().split(/\r?\n/).filter((l) => l.includes(`:${PORT} `) && l.includes("LISTENING"));
  check("listens on loopback only", netstat.length > 0 && netstat.every((l) => l.includes(`127.0.0.1:${PORT}`)), netstat.map((l) => l.trim().replace(/\s+/g, " ")).join(" | "));
  const health = await fetch(`http://127.0.0.1:${PORT}/health`).then((r) => r.status);
  check("/health answers without a key", health === 200);

  // ---- create a key through the UI ----------------------------------------
  await ev(`document.querySelector('[aria-label="API 管理"], [aria-label="API Management"]').click(); return 1;`);
  await sleep(600);
  await ev(`[...document.querySelectorAll('button')].find(b => /新增金鑰|New key/.test(b.textContent)).click(); return 1;`);
  await sleep(300);
  await ev(`const i = document.querySelector('.drawer input.input');
    const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set;
    set.call(i, 'UI 建立的金鑰'); i.dispatchEvent(new Event('input', { bubbles: true })); return 1;`);
  await sleep(200);
  await shot("01-new-key-drawer");
  await ev(`[...document.querySelectorAll('.drawer-foot button')].find(b => /新增金鑰|New key/.test(b.textContent)).click(); return 1;`);
  await sleep(600);
  const uiSecret = await ev(`return document.querySelector('[data-testid="issued-secret"]')?.textContent ?? null;`);
  await shot("02-key-shown-once");
  check("UI creates a key and shows it once", !!uiSecret && uiSecret.startsWith("sk-rl-") && uiSecret.length === 70, uiSecret ? `${uiSecret.slice(0, 10)}…` : "no dialog");
  secrets.add(uiSecret);
  await ev(`[...document.querySelectorAll('.dialog button')].find(b => /完成|Done/.test(b.textContent)).click(); return 1;`);
  await sleep(400);
  const shownAfter = await ev(`return document.body.innerText.includes(${JSON.stringify(uiSecret)});`);
  check("full key is not shown again after closing", !shownAfter);
  const listed = await invoke("api_keys_list");
  check("key list never contains the secret or its hash", !JSON.stringify(listed).includes(uiSecret.slice(6)) && !JSON.stringify(listed).includes("hash"));

  // ---- multi-key authentication ------------------------------------------
  const mk = async (name, limits = {}, models = []) => {
    const r = await invoke("api_key_create", { spec: { name, expires_at: null, models, limits } });
    secrets.add(r.secret);
    return r;
  };
  const A = await mk("App A");
  const B = await mk("App B");
  const rUi = await chat(uiSecret);
  const rA = await chat(A.secret);
  const rB = await chat(B.secret);
  check("three keys all get answers", [rUi, rA, rB].every((r) => r.status === 200 && r.json.choices?.[0]?.message?.content), [rUi, rA, rB].map((r) => `${r.status} ${JSON.stringify(r.json?.choices?.[0]?.message?.content ?? r.text).slice(0, 40)}`).join(" | "));
  const noKey = await chat(null);
  check("no key → 401 OpenAI error", noKey.status === 401 && noKey.json?.error?.code === "invalid_api_key" && typeof noKey.json.error.message === "string" && noKey.json.error.type === "invalid_request_error", noKey.text);
  const badKey = await chat("sk-rl-" + "0".repeat(64));
  check("wrong key → 401", badKey.status === 401, badKey.text);
  const internalKey = await invoke("server_api_key");
  const viaInternal = await chat(internalKey);
  check("llama-server's internal key is not accepted by the API server", viaInternal.status === 401);
  const models = await fetch(BASE + "/models", { headers: { Authorization: `Bearer ${A.secret}` } }).then((r) => r.json());
  check("/v1/models lists the loaded model", models.data?.length === 1 && MODEL.includes(models.data[0].id), JSON.stringify(models));

  // ---- reset -----------------------------------------------------------------
  const A2 = await invoke("api_key_reset", { id: A.key.id });
  secrets.add(A2.secret);
  const oldA = await chat(A.secret);
  const newA = await chat(A2.secret);
  check("after reset the old key → 401 immediately", oldA.status === 401, oldA.text);
  check("after reset the new key works", newA.status === 200);
  check("reset does not affect other keys", (await chat(B.secret)).status === 200);

  // ---- disable / enable / revoke / expiry ----------------------------------
  await invoke("api_key_set_enabled", { id: B.key.id, enabled: false });
  const dis = await chat(B.secret);
  check("disabled key → 401 api_key_disabled", dis.status === 401 && dis.json?.error?.code === "api_key_disabled", dis.text);
  await invoke("api_key_set_enabled", { id: B.key.id, enabled: true });
  check("re-enabled key works", (await chat(B.secret)).status === 200);
  const E = await mk("Expired");
  await invoke("api_key_update", { id: E.key.id, spec: { name: "Expired", expires_at: Math.floor(Date.now() / 1000) - 5, models: [], limits: {} } });
  const ex = await chat(E.secret);
  check("expired key → 401 api_key_expired", ex.status === 401 && ex.json?.error?.code === "api_key_expired", ex.text);
  await invoke("api_key_revoke", { id: E.key.id });
  check("revoked key → 401", (await chat(E.secret)).status === 401);
  const resetRevoked = await invoke("api_key_reset", { id: E.key.id }).then(() => "allowed", (e) => String(e));
  check("revoked key cannot be reset", resetRevoked !== "allowed", resetRevoked);

  // ---- model permission ------------------------------------------------------
  const P = await mk("Other model only", {}, ["D:/nowhere/other-model.gguf"]);
  const pr = await chat(P.secret);
  check("key without access to the loaded model → 403 model_not_allowed", pr.status === 403 && pr.json?.error?.code === "model_not_allowed", pr.text);
  const pm = await fetch(BASE + "/models", { headers: { Authorization: `Bearer ${P.secret}` } }).then((r) => r.json());
  check("/v1/models hides models the key cannot use", Array.isArray(pm.data) && pm.data.length === 0);

  // ---- daily token quota -------------------------------------------------------
  const Q = await mk("Quota 80/day", { daily_tokens: 80 });
  const qr = [];
  for (let i = 0; i < 6; i++) { const r = await chat(Q.secret); qr.push(r); if (r.status === 429) break; }
  const used = qr.filter((r) => r.status === 200).reduce((s, r) => s + usageOf(r), 0);
  const last = qr[qr.length - 1];
  check("daily quota → 429 insufficient_quota once used up", last.status === 429 && last.json?.error?.type === "insufficient_quota" && last.json?.error?.code === "insufficient_quota" && typeof last.json.error.message === "string",
    `${qr.map((r) => r.status).join(",")}; tokens used before refusal ${used}; ${last.text}`);
  const qk = (await invoke("api_keys_list")).find((k) => k.id === Q.key.id);
  check("quota counter equals the tokens in the responses", qk.quota.day_tokens === used && qk.quota.total_tokens === used, `counter ${qk.quota.day_tokens}, responses ${used}`);
  await invoke("api_key_reset_usage", { id: Q.key.id, history: false });
  check("manual usage reset lets the key work again", (await chat(Q.secret)).status === 200);
  const T = await mk("Total 1", { total_tokens: 1 });
  const t1 = await chat(T.secret);
  const t2 = await chat(T.secret);
  check("total quota → 429 after it is reached", t1.status === 200 && t2.status === 429 && t2.json.error.code === "insufficient_quota", `${t1.status},${t2.status}`);

  // ---- RPM / TPM -----------------------------------------------------------------
  const R = await mk("RPM 3", { rpm: 3 });
  const rr = [];
  for (let i = 0; i < 4; i++) rr.push(await chat(R.secret, { max_tokens: 4 }));
  const r4 = rr[3];
  check("RPM 3 → 4th request 429 rate_limit_exceeded with Retry-After", rr.slice(0, 3).every((r) => r.status === 200) && r4.status === 429 && r4.json?.error?.code === "rate_limit_exceeded" && Number(r4.retry) >= 1,
    `${rr.map((r) => r.status).join(",")}; Retry-After ${r4.retry}; ${r4.text}`);
  const TP = await mk("TPM 50", { tpm: 50 });
  const tp = [];
  for (let i = 0; i < 5; i++) { const r = await chat(TP.secret); tp.push(r); if (r.status === 429) break; }
  const tl = tp[tp.length - 1];
  check("TPM 50 → 429 type tokens once the minute's tokens reach 50", tl.status === 429 && tl.json?.error?.type === "tokens", `${tp.map((r) => `${r.status}/${usageOf(r)}`).join(",")}; ${tl.text}`);

  // ---- concurrency -------------------------------------------------------------------
  const C = await mk("Max 2 concurrent", { max_concurrent: 2 });
  const conc = await Promise.all([0, 1, 2, 3].map(() => chat(C.secret, { max_tokens: 96 })));
  const cc = conc.map((r) => r.status).sort();
  check("max 2 concurrent → 2 answered, 2 refused with 429", cc.join(",") === "200,200,429,429", conc.map((r) => `${r.status} ${Math.round(r.ms)}ms`).join(" | "));
  const D = await mk("Parallel load");
  const t0 = performance.now();
  const par = await Promise.all([...Array(8)].map((_, i) => chat(i % 2 ? D.secret : B.secret, { max_tokens: 64, messages: [{ role: "user", content: `Count from 1 to 10. (${i})` }] })));
  const wall = performance.now() - t0;
  check("8 parallel requests from 2 keys all succeed", par.every((r) => r.status === 200), `${par.map((r) => r.status).join(",")}; wall ${Math.round(wall)} ms; per-request ${par.map((r) => Math.round(r.ms)).join("/")}`);
  const st2 = await invoke("model_state");
  check("still one llama-server, same process, same model (no reload per key)", st2.phase === "ready" && st2.info.pid === pid && st2.info.port === internalPort, `pid ${pid} → ${st2.info.pid}`);
  const procs = execSync('tasklist /FI "IMAGENAME eq llama-server.exe" /FO CSV /NH').toString().trim().split(/\r?\n/).filter((l) => l.includes("llama-server"));
  log("llama-server processes on this machine:", procs.length, procs.join(" "));

  // ---- streaming -----------------------------------------------------------------
  const S = await mk("Streaming");
  const ns = await chat(S.secret, { max_tokens: 20 });
  const sr = await chat(S.secret, { max_tokens: 20, stream: true });
  const events = sr.text.split("\n\n").filter((e) => e.startsWith("data:"));
  check("streaming passes SSE through", sr.status === 200 && sr.ctype?.startsWith("text/event-stream") && sr.text.trim().endsWith("data: [DONE]") && events.length > 3, `${events.length} events`);
  check("usage chunk not added when the client did not ask", !sr.text.includes('"usage"'));
  const su = await chat(S.secret, { max_tokens: 20, stream: true, stream_options: { include_usage: true } });
  const usageEv = su.text.split("\n\n").find((e) => e.includes('"usage"'));
  check("usage chunk present when the client asked", !!usageEv, usageEv?.slice(0, 160));
  await sleep(300);
  const sst = await invoke("api_stats", { id: S.key.id, days: 30 });
  const streamUsage = JSON.parse(usageEv.slice(5)).usage;
  const expectOut = ns.json.usage.completion_tokens + 2 * streamUsage.completion_tokens;
  check("stream tokens are counted (3 requests)", sst.total.ok === 3 && sst.total.completion_tokens === expectOut, `ok ${sst.total.ok}, out ${sst.total.completion_tokens} (expected ${expectOut}), in ${sst.total.prompt_tokens}`);

  // ---- statistics ----------------------------------------------------------------
  const bs = await invoke("api_stats", { id: B.key.id, days: 30 });
  check("per-key stats: requests, success/error rate, speed, latency, daily and monthly rows",
    bs.total.requests > 0 && bs.success_rate != null && bs.avg_tps > 0 && bs.avg_latency_ms > 0 && bs.daily.length === 1 && bs.monthly.length === 1,
    `requests ${bs.total.requests}, ok ${bs.total.ok}, err ${bs.total.errors}, rejected ${bs.total.rejected}, in ${bs.total.prompt_tokens}, out ${bs.total.completion_tokens}, ${bs.avg_tps?.toFixed(1)} tok/s, ${Math.round(bs.avg_latency_ms)} ms, success ${(bs.success_rate * 100).toFixed(1)}%`);
  const qs = await invoke("api_stats", { id: Q.key.id, days: 30 });
  check("refused requests are counted separately", qs.total.rejected >= 1 && qs.success_rate === 1, `rejected ${qs.total.rejected}`);
  const all = await invoke("api_stats", { id: null, days: 30 });
  log("all keys:", JSON.stringify(all.total), "tps", all.avg_tps?.toFixed(1), "latency", Math.round(all.avg_latency_ms));
  await ev(`location.reload(); return 1;`).catch(() => {});
  await sleep(2500);
  await ev(`document.querySelector('[aria-label="API 管理"], [aria-label="API Management"]').click(); return 1;`);
  await sleep(1500);
  await shot("03-api-management-page");
  await ev(`document.querySelector('.page').scrollTo(0, 99999); return 1;`);
  await sleep(400);
  await shot("04-statistics");

  // ---- stop / start / restart ---------------------------------------------------
  ov = await invoke("api_server_stop");
  const down = await fetch(BASE + "/models").then(() => "answered", () => "refused");
  check("stopped API server refuses connections; model stays loaded", !ov.status.running && down === "refused" && (await invoke("model_state")).phase === "ready", down);
  ov = await invoke("api_server_start");
  check("start again on the same port", ov.status.running && ov.status.port === PORT && (await chat(B.secret)).status === 200);
  ov = await invoke("api_server_restart");
  check("restart", ov.status.running && (await chat(B.secret)).status === 200);
  await invoke("api_config_set", { config: { port: PORT, lan: true, autostart: false } });
  ov = await invoke("api_server_restart");
  const ns2 = execSync("netstat -ano -p TCP").toString().split(/\r?\n/).filter((l) => l.includes(`:${PORT} `) && l.includes("LISTENING"));
  check("LAN option listens on 0.0.0.0", ov.status.lan && ns2.some((l) => l.includes(`0.0.0.0:${PORT}`)), ns2.map((l) => l.trim().replace(/\s+/g, " ")).join(" | "));
  await shot("05-lan-warning");
  await invoke("api_config_set", { config: { port: PORT, lan: false, autostart: false } });
  ov = await invoke("api_server_restart");
  check("back to loopback", !ov.status.lan && ov.status.host === "127.0.0.1");

  // ---- another process changes the database (stands in for the CLI) ------------
  {
    const X = await mk("Changed by another process");
    check("key works before the outside change", (await chat(X.secret)).status === 200);
    const { DatabaseSync } = await import("node:sqlite");
    const other = new DatabaseSync(join(DATA, "runllama.db"));
    other.exec("PRAGMA busy_timeout = 5000");
    other.prepare("UPDATE api_keys SET status='revoked' WHERE id=?").run(X.key.id);
    const after = await chat(X.secret);
    check("revoked from another process → 401 on the next request (no restart)", after.status === 401, after.text);
    other.close();
  }

  // ---- no secret in logs or files ------------------------------------------------
  const lines = (await invoke("server_log")).join("\n");
  const leakLog = [...secrets].filter((s) => lines.includes(s) || lines.includes(s.slice(6)));
  check("no API key in the llama-server log", leakLog.length === 0, `${lines.split("\n").length} lines checked`);
  const leakFiles = [];
  const walk = (d) => {
    for (const f of readdirSync(d)) {
      const p = join(d, f);
      const s = statSync(p);
      if (s.isDirectory()) walk(p);
      else if (s.size < 200e6) {
        const txt = readFileSync(p).toString("latin1");
        for (const k of secrets) if (txt.includes(k.slice(6))) leakFiles.push(p);
      }
    }
  };
  walk(DATA);
  check("no API key in any file under the data folder (DB, WAL, logs)", leakFiles.length === 0, leakFiles.join(", ") || `${secrets.size} keys checked`);
} catch (e) {
  check("script error", false, String(e?.stack ?? e));
} finally {
  writeFileSync(join(OUT, "results.json"), JSON.stringify(results, null, 2));
  const failed = results.filter((r) => !r.ok);
  log(`${results.length - failed.length}/${results.length} passed`);
  ws.close();
  process.exit(failed.length ? 1 : 0);
}
