//! RunLlama's own OpenAI-compatible API server.
//!
//! ```text
//!   client ──(RunLlama API key)──▶ gateway :8790 ──(internal key)──▶ llama-server (127.0.0.1, random port)
//! ```
//!
//! The gateway checks the caller's API key, model permission, quotas and rate
//! limits, forwards the request to the llama-server that already has the
//! model loaded, and counts the tokens in the response. Every key shares the
//! same loaded model: keys never reach llama-server, which keeps its own
//! random internal key.

pub mod keys;
pub mod limits;
mod sse;

use bytes::Bytes;
use futures_util::Stream;
use http_body_util::{combinators::UnsyncBoxBody, BodyExt, Full, Limited, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::header::{HeaderMap, HeaderValue, AUTHORIZATION, CACHE_CONTROL, CONTENT_TYPE, RETRY_AFTER};
use hyper::{Method, Request, Response, StatusCode};
use keys::{allows_model, ApiKey, AuthError, KeyStore, Outcome};
use limits::{check_quota, ApiError, Window};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

pub use keys::SCHEMA;

pub const DEFAULT_PORT: u16 = 8790;
/// Request bodies can carry base64 images; anything larger is refused.
const MAX_BODY: usize = 64 * 1024 * 1024;
/// POST endpoints that are forwarded to llama-server.
const FORWARDED: &[&str] = &["/v1/chat/completions", "/v1/completions", "/v1/embeddings"];

type BoxErr = Box<dyn std::error::Error + Send + Sync>;
pub type Body = UnsyncBoxBody<Bytes, BoxErr>;

/// A loaded model the gateway can forward to.
#[derive(Debug, Clone)]
pub struct Upstream {
    /// Name clients use in `model` (the file name without `.gguf`).
    pub id: String,
    pub path: String,
    pub base_url: String,
    /// llama-server's internal key. Never shown to API clients.
    pub api_key: Option<String>,
}

/// The id of a model file: its name without the `.gguf` extension.
pub fn model_id(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    name.strip_suffix(".gguf").or_else(|| name.strip_suffix(".GGUF")).unwrap_or(name).to_string()
}

/// Returns the models that are loaded and ready now; the main model first.
pub type Resolver = Arc<dyn Fn() -> Vec<Upstream> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GatewayConfig {
    pub port: u16,
    /// Listen on every network interface (0.0.0.0) instead of 127.0.0.1 only.
    pub lan: bool,
    /// Start the API server when RunLlama starts.
    pub autostart: bool,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self { port: DEFAULT_PORT, lan: false, autostart: false }
    }
}

impl GatewayConfig {
    pub fn host(&self) -> &'static str {
        if self.lan {
            "0.0.0.0"
        } else {
            "127.0.0.1"
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GatewayStatus {
    pub running: bool,
    pub host: String,
    pub port: u16,
    /// Base URL for clients on this computer, e.g. `http://127.0.0.1:8790/v1`.
    pub base_url: String,
    pub lan: bool,
    pub started_at: Option<String>,
    pub inflight: u32,
    /// Requests refused for a missing or wrong key since the server started.
    pub auth_failures: u64,
    /// Ids of the models clients can use now.
    pub models: Vec<String>,
}

struct Running {
    cfg: GatewayConfig,
    port: u16,
    started_at: String,
    task: tokio::task::JoinHandle<()>,
}

struct Inner {
    keys: KeyStore,
    resolver: Resolver,
    windows: Mutex<HashMap<String, Window>>,
    http: reqwest::Client,
    running: Mutex<Option<Running>>,
    auth_failures: AtomicU64,
    inflight: AtomicU32,
}

/// The API server. Cheap to clone; clones share the server and the keys.
#[derive(Clone)]
pub struct Gateway {
    inner: Arc<Inner>,
}

impl Gateway {
    pub fn new(keys: KeyStore, resolver: Resolver) -> Self {
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .pool_idle_timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            inner: Arc::new(Inner {
                keys,
                resolver,
                windows: Default::default(),
                http,
                running: Mutex::new(None),
                auth_failures: AtomicU64::new(0),
                inflight: AtomicU32::new(0),
            }),
        }
    }

    pub fn keys(&self) -> &KeyStore {
        &self.inner.keys
    }

    pub fn status(&self) -> GatewayStatus {
        let r = self.inner.running.lock().unwrap();
        let models = (self.inner.resolver)().into_iter().map(|u| u.id).collect();
        let (running, cfg, port, started_at) = match r.as_ref() {
            Some(r) if !r.task.is_finished() => (true, r.cfg.clone(), r.port, Some(r.started_at.clone())),
            _ => (false, GatewayConfig::default(), 0, None),
        };
        GatewayStatus {
            running,
            host: if running { cfg.host().to_string() } else { String::new() },
            port,
            base_url: if running { format!("http://127.0.0.1:{port}/v1") } else { String::new() },
            lan: cfg.lan,
            started_at,
            inflight: self.inner.inflight.load(Ordering::Relaxed),
            auth_failures: self.inner.auth_failures.load(Ordering::Relaxed),
            models,
        }
    }

    /// Starts listening. Does nothing if it already runs with this config.
    /// Must be called from within a Tokio runtime.
    pub fn start(&self, cfg: &GatewayConfig) -> crate::Result<GatewayStatus> {
        let same = {
            let r = self.inner.running.lock().unwrap();
            r.as_ref().filter(|r| !r.task.is_finished()).map(|r| r.cfg.port == cfg.port && r.cfg.lan == cfg.lan)
        };
        match same {
            Some(true) => return Ok(self.status()),
            Some(false) => return Err(crate::Error::Invalid("the API server is already running; restart it to apply new settings".into())),
            None => {}
        }
        let std_listener = std::net::TcpListener::bind((cfg.host(), cfg.port)).map_err(|e| {
            crate::Error::Invalid(format!("cannot listen on {}:{}: {e}", cfg.host(), cfg.port))
        })?;
        std_listener.set_nonblocking(true)?;
        let port = std_listener.local_addr()?.port();
        let listener = tokio::net::TcpListener::from_std(std_listener)?;
        self.inner.auth_failures.store(0, Ordering::Relaxed);
        self.inner.windows.lock().unwrap().clear();
        let task = tokio::spawn(serve(listener, self.inner.clone()));
        *self.inner.running.lock().unwrap() = Some(Running { cfg: cfg.clone(), port, started_at: crate::db::now(), task });
        Ok(self.status())
    }

    /// Stops listening and closes open connections (requests in progress are
    /// cut off and counted with the tokens seen so far).
    pub async fn stop(&self) {
        let r = self.inner.running.lock().unwrap().take();
        if let Some(r) = r {
            r.task.abort();
            let _ = r.task.await;
        }
    }

    pub async fn restart(&self, cfg: &GatewayConfig) -> crate::Result<GatewayStatus> {
        self.stop().await;
        self.start(cfg)
    }
}

async fn serve(listener: tokio::net::TcpListener, inner: Arc<Inner>) {
    // Dropping the set (when this task is aborted) aborts every connection.
    let mut conns = tokio::task::JoinSet::new();
    loop {
        let stream = match listener.accept().await {
            Ok((s, _)) => s,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let _ = stream.set_nodelay(true);
        let inner = inner.clone();
        conns.spawn(async move {
            let svc = hyper::service::service_fn(move |req| handle(inner.clone(), req));
            // A client that never finishes its headers is dropped after 30 s.
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(hyper_util::rt::TokioTimer::new())
                .header_read_timeout(Duration::from_secs(30))
                .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                .await;
        });
        while conns.try_join_next().is_some() {}
    }
}

fn full(status: StatusCode, content_type: &'static str, body: impl Into<Bytes>) -> Response<Body> {
    let mut r = Response::new(Full::new(body.into()).map_err(|e| match e {}).boxed_unsync());
    *r.status_mut() = status;
    r.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    r
}

fn json_response(status: StatusCode, v: &Value) -> Response<Body> {
    full(status, "application/json", v.to_string())
}

pub fn error_response(e: &ApiError) -> Response<Body> {
    let mut r = json_response(StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), &e.body());
    if let Some(s) = e.retry_after {
        r.headers_mut().insert(RETRY_AFTER, HeaderValue::from(s));
    }
    r
}

fn auth_error(e: AuthError) -> ApiError {
    let (code, msg) = match e {
        AuthError::Missing => ("invalid_api_key", "You didn't provide an API key. Send it as 'Authorization: Bearer <key>'."),
        AuthError::Invalid => ("invalid_api_key", "Incorrect API key provided."),
        AuthError::Disabled => ("api_key_disabled", "This API key is disabled."),
        AuthError::Revoked => ("invalid_api_key", "This API key has been revoked."),
        AuthError::Expired => ("api_key_expired", "This API key has expired."),
    };
    ApiError::new(401, "invalid_request_error", code, msg)
}

/// The caller's key from `Authorization: Bearer`, `x-api-key` or `api-key`.
fn bearer(h: &HeaderMap) -> Option<&str> {
    if let Some(v) = h.get(AUTHORIZATION).and_then(|v| v.to_str().ok()) {
        let v = v.trim();
        if v.len() > 7 && v[..7].eq_ignore_ascii_case("bearer ") {
            return Some(v[7..].trim());
        }
    }
    ["x-api-key", "api-key"].iter().find_map(|n| h.get(*n).and_then(|v| v.to_str().ok()))
}

fn now_unix() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Picks the model for a request: the one named in `model` if it is loaded,
/// otherwise the first loaded model the key may use (the main model first).
/// llama-server answers with whatever it has loaded, so clients that send a
/// fixed name such as `gpt-4o-mini` still work.
pub fn pick<'a>(ups: &'a [Upstream], requested: Option<&str>, key: &ApiKey) -> Result<&'a Upstream, ApiError> {
    if ups.is_empty() {
        return Err(ApiError::new(503, "server_error", "model_not_loaded", "No model is loaded in RunLlama."));
    }
    if let Some(name) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        let hit = ups.iter().find(|u| {
            u.id.eq_ignore_ascii_case(name)
                || u.path.eq_ignore_ascii_case(name)
                || u.path.rsplit(['/', '\\']).next().is_some_and(|f| f.eq_ignore_ascii_case(name))
        });
        if let Some(u) = hit {
            return if allows_model(key, &u.path) {
                Ok(u)
            } else {
                Err(ApiError::new(403, "invalid_request_error", "model_not_allowed", format!("This API key does not have access to the model '{}'.", u.id)))
            };
        }
    }
    ups.iter()
        .find(|u| allows_model(key, &u.path))
        .ok_or_else(|| ApiError::new(403, "invalid_request_error", "model_not_allowed", "This API key does not have access to any loaded model."))
}

async fn handle(inner: Arc<Inner>, req: Request<Incoming>) -> Result<Response<Body>, Infallible> {
    Ok(match route(&inner, req).await {
        Ok(r) => r,
        Err(e) => error_response(&e),
    })
}

async fn route(inner: &Arc<Inner>, req: Request<Incoming>) -> Result<Response<Body>, ApiError> {
    let path = req.uri().path().trim_end_matches('/').to_string();
    let method = req.method().clone();
    if method == Method::GET && (path.is_empty() || path == "/health") {
        return Ok(json_response(StatusCode::OK, &json!({ "status": "ok" })));
    }
    let key = inner.keys.authenticate(bearer(req.headers()), now_unix()).map_err(|e| {
        inner.auth_failures.fetch_add(1, Ordering::Relaxed);
        auth_error(e)
    })?;
    let ups = (inner.resolver)();
    if method == Method::GET && (path == "/v1/models" || path.starts_with("/v1/models/")) {
        let list: Vec<Value> = ups
            .iter()
            .filter(|u| allows_model(&key, &u.path))
            .map(|u| json!({ "id": u.id, "object": "model", "created": 0, "owned_by": "runllama" }))
            .collect();
        if let Some(id) = path.strip_prefix("/v1/models/") {
            return list
                .into_iter()
                .find(|m| m["id"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(id)))
                .map(|m| json_response(StatusCode::OK, &m))
                .ok_or_else(|| ApiError::new(404, "invalid_request_error", "model_not_found", format!("The model '{id}' does not exist or you do not have access to it.")));
        }
        return Ok(json_response(StatusCode::OK, &json!({ "object": "list", "data": list })));
    }
    if method != Method::POST || !FORWARDED.contains(&path.as_str()) {
        return Err(ApiError::new(404, "invalid_request_error", "unknown_url", format!("Unknown request URL: {method} {path}.")));
    }
    let body = Limited::new(req.into_body(), MAX_BODY)
        .collect()
        .await
        .map_err(|_| ApiError::new(413, "invalid_request_error", "request_too_large", "The request body is too large or was cut off."))?
        .to_bytes();
    let mut doc: Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::new(400, "invalid_request_error", "invalid_json", "The request body is not valid JSON."))?;
    let reject = |e: ApiError| {
        let _ = inner.keys.record(&key.id, &Outcome { rejected: true, ..Default::default() });
        e
    };
    let up = pick(&ups, doc.get("model").and_then(|m| m.as_str()), &key).map_err(|e| if e.status == 403 { reject(e) } else { e })?.clone();

    // Quotas, then the per-minute window (which also counts the request as in flight).
    let quota = inner.keys.quota_now(&key.id).unwrap_or_default();
    if let Some(d) = check_quota(&key.limits, &quota) {
        return Err(reject(d.to_error()));
    }
    let admitted = inner.windows.lock().unwrap().entry(key.id.clone()).or_default().try_admit(&key.limits, Instant::now());
    if let Err(d) = admitted {
        return Err(reject(d.to_error()));
    }
    let guard = Admission::new(inner.clone(), key.id.clone());

    // Streaming responses report token usage only when asked; ask on the
    // client's behalf and drop that extra chunk again if it did not ask.
    let streaming = doc.get("stream").and_then(|v| v.as_bool()) == Some(true);
    let mut strip_usage = false;
    if streaming && path != "/v1/embeddings" {
        let asked = doc.pointer("/stream_options/include_usage").and_then(|v| v.as_bool()) == Some(true);
        if !asked {
            strip_usage = true;
            if !doc.get("stream_options").is_some_and(|v| v.is_object()) {
                doc["stream_options"] = json!({});
            }
            doc["stream_options"]["include_usage"] = json!(true);
        }
    }
    let body = if strip_usage { Bytes::from(doc.to_string()) } else { body };

    let mut rq = inner.http.post(format!("{}{}", up.base_url, path)).header(CONTENT_TYPE, "application/json").body(body);
    if let Some(k) = &up.api_key {
        rq = rq.bearer_auth(k);
    }
    let resp = match rq.send().await {
        Ok(r) => r,
        Err(_) => {
            guard.finish(false, sse::Metrics::default());
            return Err(ApiError::new(502, "server_error", "upstream_unavailable", "The model server did not answer."));
        }
    };
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let ctype = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();

    if status.is_success() && ctype.starts_with("text/event-stream") {
        let metered = Metered {
            up: Box::pin(resp.bytes_stream()),
            meter: sse::SseMeter::new(strip_usage),
            guard: Some(guard),
            ended: false,
        };
        let mut r = Response::new(BodyExt::boxed_unsync(StreamBody::new(metered)));
        r.headers_mut().insert(CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
        r.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        return Ok(r);
    }

    let bytes = match resp.bytes().await {
        Ok(b) => b,
        Err(_) => {
            guard.finish(false, sse::Metrics::default());
            return Err(ApiError::new(502, "server_error", "upstream_unavailable", "The model server stopped answering."));
        }
    };
    let m = serde_json::from_slice::<Value>(&bytes).map(|v| sse::metrics_of(&v)).unwrap_or_default();
    guard.finish(status.is_success(), m);
    let mut r = full(status, "application/json", bytes);
    if let Ok(v) = HeaderValue::from_str(&ctype) {
        if !ctype.is_empty() {
            r.headers_mut().insert(CONTENT_TYPE, v);
        }
    }
    Ok(r)
}

/// A request that passed the limits. Finishing (or dropping) it releases the
/// concurrency slot and records the outcome exactly once.
struct Admission {
    inner: Arc<Inner>,
    key_id: String,
    started: Instant,
    done: bool,
}

impl Admission {
    fn new(inner: Arc<Inner>, key_id: String) -> Self {
        inner.inflight.fetch_add(1, Ordering::Relaxed);
        Self { inner, key_id, started: Instant::now(), done: false }
    }

    fn finish(mut self, ok: bool, m: sse::Metrics) {
        self.complete(ok, m);
    }

    fn complete(&mut self, ok: bool, m: sse::Metrics) {
        if std::mem::replace(&mut self.done, true) {
            return;
        }
        let tokens = m.prompt_tokens + m.completion_tokens;
        if let Some(w) = self.inner.windows.lock().unwrap().get_mut(&self.key_id) {
            w.finish(Instant::now(), tokens);
        }
        self.inner.inflight.fetch_sub(1, Ordering::Relaxed);
        let o = Outcome {
            ok,
            rejected: false,
            prompt_tokens: m.prompt_tokens,
            completion_tokens: m.completion_tokens,
            latency_ms: self.started.elapsed().as_millis() as u64,
            gen_tokens: m.gen_tokens,
            gen_ms: m.gen_ms,
        };
        let _ = self.inner.keys.record(&self.key_id, &o);
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        self.complete(false, sse::Metrics::default());
    }
}

/// Passes a streaming response through and counts its tokens.
struct Metered {
    up: Pin<Box<dyn Stream<Item = reqwest::Result<Bytes>> + Send>>,
    meter: sse::SseMeter,
    guard: Option<Admission>,
    ended: bool,
}

impl Metered {
    fn close(&mut self, ok: bool) {
        if let Some(mut g) = self.guard.take() {
            g.complete(ok, self.meter.metrics());
        }
    }
}

impl Stream for Metered {
    type Item = Result<Frame<Bytes>, BoxErr>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        if this.ended {
            return Poll::Ready(None);
        }
        loop {
            match this.up.as_mut().poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Ok(b))) => {
                    let out = this.meter.feed(&b);
                    if !out.is_empty() {
                        return Poll::Ready(Some(Ok(Frame::data(out))));
                    }
                }
                Poll::Ready(Some(Err(e))) => {
                    this.ended = true;
                    this.close(false);
                    return Poll::Ready(Some(Err(Box::new(e))));
                }
                Poll::Ready(None) => {
                    this.ended = true;
                    let rest = this.meter.flush();
                    this.close(true);
                    return Poll::Ready(if rest.is_empty() { None } else { Some(Ok(Frame::data(rest))) });
                }
            }
        }
    }
}

impl Drop for Metered {
    fn drop(&mut self) {
        // The client went away mid-stream: llama-server stops when the
        // connection closes; count what was generated so far.
        self.close(true);
    }
}

#[cfg(test)]
mod tests;
