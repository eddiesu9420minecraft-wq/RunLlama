//! End-to-end tests of the gateway over real HTTP, against a small stand-in
//! for llama-server. Tests with a real model are in docs/API_MANAGEMENT_TEST_*.md.

use super::keys::{KeySpec, KeyStore};
use super::limits::Limits;
use super::*;
use crate::db::Db;
use std::sync::atomic::AtomicUsize;

const INTERNAL: &str = "internal-upstream-key";

#[derive(Default)]
struct Fake {
    seen_auth: Mutex<Vec<String>>,
    seen_bodies: Mutex<Vec<Value>>,
    running: AtomicUsize,
    max_running: AtomicUsize,
}

async fn fake_upstream(fake: Arc<Fake>, delay_ms: u64) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (s, _) = l.accept().await.unwrap();
            let fake = fake.clone();
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req: Request<Incoming>| {
                    let fake = fake.clone();
                    async move {
                        let auth = req.headers().get(AUTHORIZATION).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                        fake.seen_auth.lock().unwrap().push(auth);
                        let body = req.into_body().collect().await.unwrap().to_bytes();
                        let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                        fake.seen_bodies.lock().unwrap().push(v.clone());
                        let n = fake.running.fetch_add(1, Ordering::SeqCst) + 1;
                        fake.max_running.fetch_max(n, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                        fake.running.fetch_sub(1, Ordering::SeqCst);
                        let r = if v["stream"] == json!(true) {
                            let mut s = String::from("data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n");
                            s += "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n";
                            s += "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"timings\":{\"prompt_n\":5,\"predicted_n\":3,\"predicted_ms\":30.0}}\n\n";
                            if v.pointer("/stream_options/include_usage") == Some(&json!(true)) {
                                s += "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3,\"total_tokens\":8}}\n\n";
                            }
                            s += "data: [DONE]\n\n";
                            full(StatusCode::OK, "text/event-stream", s)
                        } else {
                            json_response(
                                StatusCode::OK,
                                &json!({"choices":[{"message":{"role":"assistant","content":"Hello"}}],
                                    "usage":{"prompt_tokens":5,"completion_tokens":3,"total_tokens":8},
                                    "timings":{"prompt_n":5,"predicted_n":3,"predicted_ms":30.0}}),
                            )
                        };
                        Ok::<_, Infallible>(r)
                    }
                });
                let _ = hyper::server::conn::http1::Builder::new().serve_connection(hyper_util::rt::TokioIo::new(s), svc).await;
            });
        }
    });
    format!("http://{addr}")
}

struct Env {
    gw: Gateway,
    url: String,
    fake: Arc<Fake>,
    loaded: Arc<Mutex<Vec<Upstream>>>,
    http: reqwest::Client,
    _dir: std::path::PathBuf,
}

async fn env(delay_ms: u64) -> Env {
    let dir = std::env::temp_dir().join(format!("rl-gw-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = Arc::new(Db::open(&dir.join("t.db")).unwrap());
    let fake = Arc::new(Fake::default());
    let base = fake_upstream(fake.clone(), delay_ms).await;
    let loaded = Arc::new(Mutex::new(vec![
        Upstream { id: "main-model".into(), path: "D:/m/main-model.gguf".into(), base_url: base.clone(), api_key: Some(INTERNAL.into()) },
        Upstream { id: "extra".into(), path: "D:/m/extra.gguf".into(), base_url: base, api_key: Some(INTERNAL.into()) },
    ]));
    let l2 = loaded.clone();
    let gw = Gateway::new(KeyStore::open(db).unwrap(), Arc::new(move || l2.lock().unwrap().clone()));
    let st = gw.start(&GatewayConfig { port: 0, lan: false, autostart: false }).unwrap();
    assert!(st.running && st.host == "127.0.0.1");
    Env { url: st.base_url.clone(), gw, fake, loaded, http: reqwest::Client::builder().no_proxy().build().unwrap(), _dir: dir }
}

impl Env {
    fn key(&self, name: &str, limits: Limits, models: Vec<String>) -> (String, String) {
        let k = self.gw.keys().create(&KeySpec { name: name.into(), limits, models, expires_at: None }).unwrap();
        (k.key.id, k.secret)
    }

    async fn chat(&self, key: Option<&str>, body: Value) -> (u16, Value, Option<String>) {
        let mut rq = self.http.post(format!("{}/chat/completions", self.url)).json(&body);
        if let Some(k) = key {
            rq = rq.bearer_auth(k);
        }
        let r = rq.send().await.unwrap();
        let status = r.status().as_u16();
        let retry = r.headers().get("retry-after").map(|v| v.to_str().unwrap().to_string());
        let text = r.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::String(text)), retry)
    }
}

fn hello() -> Value {
    json!({"model":"whatever","messages":[{"role":"user","content":"hi"}]})
}

#[tokio::test(flavor = "multi_thread")]
async fn authenticates_and_forwards_with_the_internal_key() {
    let e = env(0).await;
    let (_, a) = e.key("a", Limits::default(), vec![]);
    let (_, b) = e.key("b", Limits::default(), vec![]);

    let (s, v, _) = e.chat(None, hello()).await;
    assert_eq!(s, 401);
    assert_eq!(v["error"]["code"], "invalid_api_key");
    assert_eq!(e.chat(Some("sk-rl-nope"), hello()).await.0, 401);
    assert_eq!(e.gw.status().auth_failures, 2);
    // Nothing reached the model.
    assert!(e.fake.seen_auth.lock().unwrap().is_empty());

    for k in [&a, &b] {
        let (s, v, _) = e.chat(Some(k), hello()).await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(v["choices"][0]["message"]["content"], "Hello");
    }
    // llama-server only ever sees its own internal key, never a client key.
    let seen = e.fake.seen_auth.lock().unwrap().clone();
    assert_eq!(seen, vec![format!("Bearer {INTERNAL}"); 2]);

    // /v1/models lists the loaded models.
    let r: Value = e.http.get(format!("{}/models", e.url)).bearer_auth(&a).send().await.unwrap().json().await.unwrap();
    let ids: Vec<&str> = r["data"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert_eq!(ids, vec!["main-model", "extra"]);
    // Unknown paths are refused in the OpenAI format.
    let r = e.http.post(format!("{}/files", e.url)).bearer_auth(&a).body("{}").send().await.unwrap();
    assert_eq!(r.status().as_u16(), 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn reset_disable_revoke_take_effect_on_the_next_request() {
    let e = env(0).await;
    let (id, old) = e.key("k", Limits::default(), vec![]);
    assert_eq!(e.chat(Some(&old), hello()).await.0, 200);
    let new = e.gw.keys().reset(&id).unwrap().secret;
    let (s, v, _) = e.chat(Some(&old), hello()).await;
    assert_eq!((s, v["error"]["code"].as_str()), (401, Some("invalid_api_key")));
    assert_eq!(e.chat(Some(&new), hello()).await.0, 200);

    e.gw.keys().set_enabled(&id, false).unwrap();
    let (s, v, _) = e.chat(Some(&new), hello()).await;
    assert_eq!((s, v["error"]["code"].as_str()), (401, Some("api_key_disabled")));
    e.gw.keys().set_enabled(&id, true).unwrap();
    assert_eq!(e.chat(Some(&new), hello()).await.0, 200);

    let mut spec = KeySpec { name: "k".into(), ..Default::default() };
    spec.expires_at = Some(now_unix() - 1);
    e.gw.keys().update(&id, &spec).unwrap();
    let (s, v, _) = e.chat(Some(&new), hello()).await;
    assert_eq!((s, v["error"]["code"].as_str()), (401, Some("api_key_expired")));

    e.gw.keys().revoke(&id).unwrap();
    assert_eq!(e.chat(Some(&new), hello()).await.0, 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn model_permissions_route_and_refuse() {
    let e = env(0).await;
    let (_, only_extra) = e.key("x", Limits::default(), vec!["D:/m/extra.gguf".into()]);
    // Asking for the main model by name is refused...
    let (s, v, _) = e.chat(Some(&only_extra), json!({"model":"main-model","messages":[]})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (403, Some("model_not_allowed")));
    // ...an unknown name goes to the first model the key may use.
    assert_eq!(e.chat(Some(&only_extra), hello()).await.0, 200);
    let r: Value = e.http.get(format!("{}/models", e.url)).bearer_auth(&only_extra).send().await.unwrap().json().await.unwrap();
    assert_eq!(r["data"].as_array().unwrap().len(), 1);
    // No model loaded at all.
    e.loaded.lock().unwrap().clear();
    let (s, v, _) = e.chat(Some(&only_extra), hello()).await;
    assert_eq!((s, v["error"]["code"].as_str()), (503, Some("model_not_loaded")));
}

#[tokio::test(flavor = "multi_thread")]
async fn quotas_and_usage() {
    let e = env(0).await;
    // Each request uses 8 tokens (5 in, 3 out).
    let (id, k) = e.key("q", Limits { daily_tokens: Some(16), ..Default::default() }, vec![]);
    assert_eq!(e.chat(Some(&k), hello()).await.0, 200);
    assert_eq!(e.chat(Some(&k), hello()).await.0, 200);
    let (s, v, _) = e.chat(Some(&k), hello()).await;
    assert_eq!(s, 429);
    assert_eq!(v["error"]["type"], "insufficient_quota");
    assert_eq!(v["error"]["code"], "insufficient_quota");
    assert!(v["error"]["message"].is_string());
    assert_eq!(e.fake.seen_auth.lock().unwrap().len(), 2);

    let st = e.gw.keys().stats(Some(&id), 30).unwrap();
    assert_eq!((st.total.requests, st.total.ok, st.total.rejected), (3, 2, 1));
    assert_eq!((st.total.prompt_tokens, st.total.completion_tokens), (10, 6));
    assert!((st.avg_tps.unwrap() - 100.0).abs() < 1e-9);

    // Manual reset lets the key work again.
    e.gw.keys().reset_usage(&id, false).unwrap();
    assert_eq!(e.chat(Some(&k), hello()).await.0, 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn streaming_is_counted_and_usage_chunk_hidden() {
    let e = env(0).await;
    let (id, k) = e.key("s", Limits::default(), vec![]);
    let r = e.http.post(format!("{}/chat/completions", e.url)).bearer_auth(&k).json(&json!({"messages":[],"stream":true})).send().await.unwrap();
    assert_eq!(r.headers()["content-type"], "text/event-stream");
    let text = r.text().await.unwrap();
    assert!(text.contains("Hel") && text.ends_with("data: [DONE]\n\n"));
    assert!(!text.contains("\"usage\""), "client did not ask for usage: {text}");
    // The gateway asked llama-server for usage on the client's behalf.
    assert_eq!(e.fake.seen_bodies.lock().unwrap()[0].pointer("/stream_options/include_usage"), Some(&json!(true)));
    // A client that asks for usage gets it.
    let text = e.http.post(format!("{}/chat/completions", e.url)).bearer_auth(&k)
        .json(&json!({"messages":[],"stream":true,"stream_options":{"include_usage":true}})).send().await.unwrap().text().await.unwrap();
    assert!(text.contains("\"usage\""));
    // Recording happens when the body ends; give it a moment.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let st = e.gw.keys().stats(Some(&id), 30).unwrap();
    assert_eq!((st.total.ok, st.total.prompt_tokens, st.total.completion_tokens), (2, 10, 6));
    assert_eq!(e.gw.status().inflight, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn rpm_tpm_and_concurrency() {
    let e = env(0).await;
    let (_, rpm) = e.key("rpm", Limits { rpm: Some(2), ..Default::default() }, vec![]);
    assert_eq!(e.chat(Some(&rpm), hello()).await.0, 200);
    assert_eq!(e.chat(Some(&rpm), hello()).await.0, 200);
    let (s, v, retry) = e.chat(Some(&rpm), hello()).await;
    assert_eq!((s, v["error"]["code"].as_str()), (429, Some("rate_limit_exceeded")));
    assert!(retry.unwrap().parse::<u64>().unwrap() >= 1);

    let (_, tpm) = e.key("tpm", Limits { tpm: Some(10), ..Default::default() }, vec![]);
    assert_eq!(e.chat(Some(&tpm), hello()).await.0, 200); // 8 tokens
    assert_eq!(e.chat(Some(&tpm), hello()).await.0, 200); // 16 > 10 only known afterwards
    let (s, v, _) = e.chat(Some(&tpm), hello()).await;
    assert_eq!((s, v["error"]["type"].as_str()), (429, Some("tokens")));
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_requests_share_one_upstream() {
    let e = env(300).await;
    let (_, a) = e.key("a", Limits { max_concurrent: Some(2), ..Default::default() }, vec![]);
    let (_, b) = e.key("b", Limits::default(), vec![]);
    let mut tasks = Vec::new();
    for i in 0..6 {
        let k = if i < 3 { a.clone() } else { b.clone() };
        let http = e.http.clone();
        let url = e.url.clone();
        tasks.push(tokio::spawn(async move {
            http.post(format!("{url}/chat/completions")).bearer_auth(k).json(&hello()).send().await.unwrap().status().as_u16()
        }));
    }
    let mut codes = Vec::new();
    for t in tasks {
        codes.push(t.await.unwrap());
    }
    // Key a: two run, the third is refused; key b: all three run.
    assert_eq!(codes[..3].iter().filter(|c| **c == 429).count(), 1, "{codes:?}");
    assert!(codes[3..].iter().all(|c| *c == 200), "{codes:?}");
    assert_eq!(e.fake.max_running.load(Ordering::SeqCst), 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_and_restart_on_a_fixed_port() {
    let e = env(0).await;
    let (_, k) = e.key("k", Limits::default(), vec![]);
    let port = e.gw.status().port;
    e.gw.stop().await;
    assert!(!e.gw.status().running);
    assert!(e.http.get(format!("http://127.0.0.1:{port}/health")).send().await.is_err());
    let st = e.gw.start(&GatewayConfig { port, lan: false, autostart: false }).unwrap();
    assert_eq!(st.port, port);
    // Starting again with the same settings is a no-op; other settings need a restart.
    assert!(e.gw.start(&GatewayConfig { port, lan: false, autostart: true }).unwrap().running);
    assert!(e.gw.start(&GatewayConfig { port: port.wrapping_add(1).max(1025), lan: false, autostart: false }).is_err());
    let st = e.gw.restart(&GatewayConfig { port, lan: false, autostart: false }).await.unwrap();
    assert!(st.running);
    assert_eq!(e.chat(Some(&k), hello()).await.0, 200);
    // A port in use is reported, not ignored.
    let other = Gateway::new(e.gw.keys().clone(), Arc::new(Vec::new));
    assert!(other.start(&GatewayConfig { port, lan: false, autostart: false }).is_err());
}

#[test]
fn model_ids() {
    assert_eq!(model_id("D:\\llama\\models\\Qwen3-4B-Q4_K_M.gguf"), "Qwen3-4B-Q4_K_M");
    assert_eq!(model_id("/m/a.b"), "a.b");
}
