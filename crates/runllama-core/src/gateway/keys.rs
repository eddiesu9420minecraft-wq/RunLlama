//! API keys for the RunLlama API server.
//!
//! Only a SHA-256 hash of each key is stored. A key is 256 random bits from
//! the operating system's generator, so a fast hash is enough: there is no
//! password to guess. The full key exists only in the result of
//! [`KeyStore::create`] and [`KeyStore::reset`]; it is never stored, logged or
//! returned again.
//!
//! The store keeps every key in memory (looked up by hash on every request)
//! and writes each change to SQLite before it takes effect, so a reset or a
//! revocation applies to the very next request.
//!
//! Another process (the CLI) may change keys in the same database. SQLite's
//! `PRAGMA data_version` changes whenever another connection commits, so
//! [`KeyStore::sync`] (run before every lookup) reloads the cache then. Quota
//! counters are updated inside an immediate transaction from the stored
//! value, so usage from several processes adds up instead of overwriting.

use super::limits::{Limits, QuotaUsage};
use crate::db::Db;
use crate::{Error, Result};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS api_keys (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    hash TEXT NOT NULL UNIQUE,
    hint TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    created_at TEXT NOT NULL,
    rotated_at TEXT,
    last_used_at TEXT,
    expires_at INTEGER,
    models_json TEXT NOT NULL DEFAULT '[]',
    limits_json TEXT NOT NULL DEFAULT '{}',
    quota_json TEXT NOT NULL DEFAULT '{}'
);
CREATE TABLE IF NOT EXISTS api_usage (
    key_id TEXT NOT NULL,
    day TEXT NOT NULL,
    requests INTEGER NOT NULL DEFAULT 0,
    ok INTEGER NOT NULL DEFAULT 0,
    errors INTEGER NOT NULL DEFAULT 0,
    rejected INTEGER NOT NULL DEFAULT 0,
    prompt_tokens INTEGER NOT NULL DEFAULT 0,
    completion_tokens INTEGER NOT NULL DEFAULT 0,
    latency_ms INTEGER NOT NULL DEFAULT 0,
    gen_tokens INTEGER NOT NULL DEFAULT 0,
    gen_ms REAL NOT NULL DEFAULT 0,
    PRIMARY KEY (key_id, day)
);
"#;

pub const KEY_PREFIX: &str = "sk-rl-";

/// A key as the UI sees it. Never contains the key itself or its hash.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ApiKey {
    pub id: String,
    pub name: String,
    /// First and last characters, e.g. `sk-rl-3f9a…c21e`, to tell keys apart.
    pub hint: String,
    /// `active`, `disabled` (can be enabled again) or `revoked` (permanent).
    pub status: String,
    pub created_at: String,
    pub rotated_at: Option<String>,
    pub last_used_at: Option<String>,
    /// Unix seconds. `None` = never expires.
    pub expires_at: Option<i64>,
    /// Model paths this key may use. Empty = every loaded model.
    pub models: Vec<String>,
    pub limits: Limits,
    pub quota: QuotaUsage,
}

/// What the user sets when creating or editing a key.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct KeySpec {
    pub name: String,
    pub expires_at: Option<i64>,
    pub models: Vec<String>,
    pub limits: Limits,
}

/// Returned once, when a key is created or reset.
#[derive(Debug, Clone, Serialize)]
pub struct IssuedKey {
    pub key: ApiKey,
    /// The full key. Shown to the user once and then forgotten.
    pub secret: String,
}

/// Why authentication failed (all are HTTP 401).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthError {
    Missing,
    Invalid,
    Disabled,
    Revoked,
    Expired,
}

pub fn generate_secret() -> String {
    // Two v4 UUIDs: 244 random bits from the OS generator (getrandom).
    format!("{KEY_PREFIX}{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

pub fn hash_secret(secret: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(secret.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn hint_for(secret: &str) -> String {
    let n = secret.chars().count();
    if n <= 14 {
        return "…".into();
    }
    let head: String = secret.chars().take(KEY_PREFIX.len() + 4).collect();
    let tail: String = secret.chars().skip(n - 4).collect();
    format!("{head}…{tail}")
}

fn validate(spec: &KeySpec) -> Result<KeySpec> {
    let name = spec.name.trim();
    if name.is_empty() {
        return Err(Error::Invalid("the key needs a name".into()));
    }
    if name.chars().count() > 64 {
        return Err(Error::Invalid("the name is longer than 64 characters".into()));
    }
    let mut models: Vec<String> = spec.models.iter().map(|m| m.trim().to_string()).filter(|m| !m.is_empty()).collect();
    models.sort();
    models.dedup();
    Ok(KeySpec { name: name.to_string(), expires_at: spec.expires_at, models, limits: spec.limits.clone().normalized() })
}

/// Checks a key's state at `now_unix` (seconds).
pub fn check_status(key: &ApiKey, now_unix: i64) -> std::result::Result<(), AuthError> {
    match key.status.as_str() {
        "active" => {}
        "disabled" => return Err(AuthError::Disabled),
        _ => return Err(AuthError::Revoked),
    }
    if key.expires_at.is_some_and(|t| now_unix >= t) {
        return Err(AuthError::Expired);
    }
    Ok(())
}

/// True when the key may use the model at `model_path`.
pub fn allows_model(key: &ApiKey, model_path: &str) -> bool {
    key.models.is_empty() || key.models.iter().any(|m| m.eq_ignore_ascii_case(model_path))
}

/// The outcome of one request, for statistics and quotas.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outcome {
    pub ok: bool,
    /// Refused by a quota, rate limit or model permission before reaching the model.
    pub rejected: bool,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub latency_ms: u64,
    /// Tokens and time the model reported for generation (`timings`), for the speed average.
    pub gen_tokens: u64,
    pub gen_ms: f64,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct UsageRow {
    /// `YYYY-MM-DD` for daily rows, `YYYY-MM` for monthly rows.
    pub period: String,
    pub requests: u64,
    pub ok: u64,
    pub errors: u64,
    pub rejected: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub latency_ms: u64,
    pub gen_tokens: u64,
    pub gen_ms: f64,
}

impl UsageRow {
    fn absorb(&mut self, o: &UsageRow) {
        self.requests += o.requests;
        self.ok += o.ok;
        self.errors += o.errors;
        self.rejected += o.rejected;
        self.prompt_tokens += o.prompt_tokens;
        self.completion_tokens += o.completion_tokens;
        self.latency_ms += o.latency_ms;
        self.gen_tokens += o.gen_tokens;
        self.gen_ms += o.gen_ms;
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct KeyStats {
    pub total: UsageRow,
    /// Average generation speed (tokens/s) over requests that reported timings.
    pub avg_tps: Option<f64>,
    /// Average time from request to the end of the response, over answered requests.
    pub avg_latency_ms: Option<f64>,
    /// Answered requests that succeeded, 0–1. `None` before the first request.
    pub success_rate: Option<f64>,
    pub daily: Vec<UsageRow>,
    pub monthly: Vec<UsageRow>,
}

pub fn summarize(rows: Vec<UsageRow>, days: usize) -> KeyStats {
    let mut total = UsageRow::default();
    let mut months: std::collections::BTreeMap<String, UsageRow> = Default::default();
    for r in &rows {
        total.absorb(r);
        let m = months.entry(r.period.chars().take(7).collect()).or_default();
        m.period = r.period.chars().take(7).collect();
        m.absorb(r);
    }
    let answered = total.ok + total.errors;
    let mut daily = rows;
    daily.sort_by(|a, b| a.period.cmp(&b.period));
    let skip = daily.len().saturating_sub(days);
    KeyStats {
        avg_tps: (total.gen_ms > 0.0).then(|| total.gen_tokens as f64 * 1000.0 / total.gen_ms),
        avg_latency_ms: (answered > 0).then(|| total.latency_ms as f64 / answered as f64),
        success_rate: (answered > 0).then(|| total.ok as f64 / answered as f64),
        total,
        daily: daily.into_iter().skip(skip).collect(),
        monthly: months.into_values().collect(),
    }
}

fn local_day() -> (String, String) {
    let now = chrono::Local::now();
    (now.format("%Y-%m-%d").to_string(), now.format("%Y-%m").to_string())
}

#[derive(Default)]
struct Cache {
    by_id: HashMap<String, ApiKey>,
    id_by_hash: HashMap<String, String>,
    /// `PRAGMA data_version` when the cache was loaded.
    data_version: i64,
}

/// Keys and usage. Cheap to clone; clones share the cache.
#[derive(Clone)]
pub struct KeyStore {
    db: Arc<Db>,
    cache: Arc<Mutex<Cache>>,
}

impl KeyStore {
    pub fn open(db: Arc<Db>) -> Result<Self> {
        let store = Self { db, cache: Default::default() };
        store.reload()?;
        Ok(store)
    }

    /// Reloads the cache if another connection (another process) changed the
    /// database since it was loaded. Cheap: one pragma read.
    pub fn sync(&self) -> Result<()> {
        let v: i64 = self.db.c().query_row("PRAGMA data_version", [], |r| r.get(0))?;
        if v != self.cache.lock().unwrap().data_version {
            self.reload()?;
        }
        Ok(())
    }

    /// Reads every key from the database into the cache.
    pub fn reload(&self) -> Result<()> {
        let c = self.db.c();
        let data_version: i64 = c.query_row("PRAGMA data_version", [], |r| r.get(0))?;
        let mut st = c.prepare(
            "SELECT id, name, hash, hint, status, created_at, rotated_at, last_used_at, expires_at, models_json, limits_json, quota_json FROM api_keys",
        )?;
        let rows = st.query_map([], |r| {
            let models: String = r.get(9)?;
            let limits: String = r.get(10)?;
            let quota: String = r.get(11)?;
            Ok((
                r.get::<_, String>(2)?,
                ApiKey {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    hint: r.get(3)?,
                    status: r.get(4)?,
                    created_at: r.get(5)?,
                    rotated_at: r.get(6)?,
                    last_used_at: r.get(7)?,
                    expires_at: r.get(8)?,
                    models: serde_json::from_str(&models).unwrap_or_default(),
                    limits: serde_json::from_str(&limits).unwrap_or_default(),
                    quota: serde_json::from_str(&quota).unwrap_or_default(),
                },
            ))
        })?;
        let mut cache = Cache { data_version, ..Default::default() };
        for row in rows {
            let (hash, key) = row?;
            cache.id_by_hash.insert(hash, key.id.clone());
            cache.by_id.insert(key.id.clone(), key);
        }
        *self.cache.lock().unwrap() = cache;
        Ok(())
    }

    /// All keys, newest first.
    pub fn list(&self) -> Vec<ApiKey> {
        let _ = self.sync();
        let mut v: Vec<ApiKey> = self.cache.lock().unwrap().by_id.values().cloned().collect();
        v.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(a.name.cmp(&b.name)));
        v
    }

    pub fn get(&self, id: &str) -> Option<ApiKey> {
        let _ = self.sync();
        self.cache.lock().unwrap().by_id.get(id).cloned()
    }

    /// Finds the key for a bearer token and checks that it may be used now.
    pub fn authenticate(&self, secret: Option<&str>, now_unix: i64) -> std::result::Result<ApiKey, AuthError> {
        let secret = secret.map(str::trim).filter(|s| !s.is_empty()).ok_or(AuthError::Missing)?;
        // A key revoked, disabled or reset by another process must stop working now.
        if self.sync().is_err() {
            return Err(AuthError::Invalid);
        }
        let hash = hash_secret(secret);
        let cache = self.cache.lock().unwrap();
        let key = cache.id_by_hash.get(&hash).and_then(|id| cache.by_id.get(id)).ok_or(AuthError::Invalid)?;
        check_status(key, now_unix)?;
        Ok(key.clone())
    }

    pub fn create(&self, spec: &KeySpec) -> Result<IssuedKey> {
        let spec = validate(spec)?;
        let secret = generate_secret();
        let key = ApiKey {
            id: uuid::Uuid::new_v4().simple().to_string()[..12].to_string(),
            name: spec.name,
            hint: hint_for(&secret),
            status: "active".into(),
            created_at: crate::db::now(),
            rotated_at: None,
            last_used_at: None,
            expires_at: spec.expires_at,
            models: spec.models,
            limits: spec.limits,
            quota: QuotaUsage::default(),
        };
        let hash = hash_secret(&secret);
        self.db.c().execute(
            "INSERT INTO api_keys(id, name, hash, hint, status, created_at, expires_at, models_json, limits_json, quota_json)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
            params![
                key.id,
                key.name,
                hash,
                key.hint,
                key.status,
                key.created_at,
                key.expires_at,
                serde_json::to_string(&key.models)?,
                serde_json::to_string(&key.limits)?,
                serde_json::to_string(&key.quota)?
            ],
        )?;
        let mut cache = self.cache.lock().unwrap();
        cache.id_by_hash.insert(hash, key.id.clone());
        cache.by_id.insert(key.id.clone(), key.clone());
        Ok(IssuedKey { key, secret })
    }

    fn require(&self, id: &str) -> Result<ApiKey> {
        self.get(id).ok_or_else(|| Error::Invalid("unknown API key".into()))
    }

    /// Changes name, expiry, models and limits. The key itself stays the same.
    pub fn update(&self, id: &str, spec: &KeySpec) -> Result<ApiKey> {
        let mut key = self.require(id)?;
        let spec = validate(spec)?;
        key.name = spec.name;
        key.expires_at = spec.expires_at;
        key.models = spec.models;
        key.limits = spec.limits;
        self.db.c().execute(
            "UPDATE api_keys SET name=?2, expires_at=?3, models_json=?4, limits_json=?5 WHERE id=?1",
            params![id, key.name, key.expires_at, serde_json::to_string(&key.models)?, serde_json::to_string(&key.limits)?],
        )?;
        self.cache.lock().unwrap().by_id.insert(id.to_string(), key.clone());
        Ok(key)
    }

    /// Issues a new secret for the key. The old one stops working at once.
    pub fn reset(&self, id: &str) -> Result<IssuedKey> {
        let mut key = self.require(id)?;
        if key.status == "revoked" {
            return Err(Error::Invalid("a revoked key cannot be reset".into()));
        }
        let secret = generate_secret();
        let hash = hash_secret(&secret);
        key.hint = hint_for(&secret);
        key.rotated_at = Some(crate::db::now());
        self.db.c().execute(
            "UPDATE api_keys SET hash=?2, hint=?3, rotated_at=?4 WHERE id=?1",
            params![id, hash, key.hint, key.rotated_at],
        )?;
        let mut cache = self.cache.lock().unwrap();
        cache.id_by_hash.retain(|_, v| v != id);
        cache.id_by_hash.insert(hash, id.to_string());
        cache.by_id.insert(id.to_string(), key.clone());
        Ok(IssuedKey { key, secret })
    }

    fn set_status(&self, id: &str, status: &str) -> Result<ApiKey> {
        let mut key = self.require(id)?;
        if key.status == "revoked" {
            return Err(Error::Invalid("the key is revoked".into()));
        }
        key.status = status.to_string();
        self.db.c().execute("UPDATE api_keys SET status=?2 WHERE id=?1", params![id, status])?;
        self.cache.lock().unwrap().by_id.insert(id.to_string(), key.clone());
        Ok(key)
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<ApiKey> {
        self.set_status(id, if enabled { "active" } else { "disabled" })
    }

    /// Permanent: the key can never be used, enabled or reset again. Its statistics stay.
    pub fn revoke(&self, id: &str) -> Result<ApiKey> {
        self.set_status(id, "revoked")
    }

    /// Removes a key and its statistics. Only revoked keys can be deleted.
    pub fn delete(&self, id: &str) -> Result<()> {
        let key = self.require(id)?;
        if key.status != "revoked" {
            return Err(Error::Invalid("revoke the key before deleting it".into()));
        }
        {
            let c = self.db.c();
            c.execute("DELETE FROM api_keys WHERE id=?1", [id])?;
            c.execute("DELETE FROM api_usage WHERE key_id=?1", [id])?;
        }
        let mut cache = self.cache.lock().unwrap();
        cache.by_id.remove(id);
        cache.id_by_hash.retain(|_, v| v != id);
        Ok(())
    }

    /// Sets the quota counters back to zero. With `history`, the statistics too.
    pub fn reset_usage(&self, id: &str, history: bool) -> Result<ApiKey> {
        let mut key = self.require(id)?;
        key.quota = QuotaUsage::default();
        {
            let c = self.db.c();
            c.execute("UPDATE api_keys SET quota_json=?2 WHERE id=?1", params![id, serde_json::to_string(&key.quota)?])?;
            if history {
                c.execute("DELETE FROM api_usage WHERE key_id=?1", [id])?;
            }
        }
        self.cache.lock().unwrap().by_id.insert(id.to_string(), key.clone());
        Ok(key)
    }

    /// Quota counters as of today (periods that ended count as zero).
    pub fn quota_now(&self, id: &str) -> Option<QuotaUsage> {
        let (day, month) = local_day();
        self.get(id).map(|k| k.quota.rolled(&day, &month))
    }

    /// Records one request: statistics, quota counters and last use.
    pub fn record(&self, id: &str, o: &Outcome) -> Result<()> {
        let (day, month) = local_day();
        self.record_on(id, o, &day, &month)
    }

    pub(crate) fn record_on(&self, id: &str, o: &Outcome, day: &str, month: &str) -> Result<()> {
        let tokens = o.prompt_tokens + o.completion_tokens;
        let now = crate::db::now();
        let mut c = self.db.c();
        // Immediate: takes the write lock first, so two processes cannot both
        // read the same counter and lose one update.
        let tx = c.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let stored: Option<String> = {
            use rusqlite::OptionalExtension;
            tx.query_row("SELECT quota_json FROM api_keys WHERE id=?1", [id], |r| r.get(0)).optional()?
        };
        let Some(stored) = stored else { return Ok(()) };
        let mut quota: QuotaUsage = serde_json::from_str(&stored).unwrap_or_default();
        quota.add(day, month, tokens);
        let quota_json = serde_json::to_string(&quota)?;
        tx.execute(
            "INSERT INTO api_usage(key_id, day, requests, ok, errors, rejected, prompt_tokens, completion_tokens, latency_ms, gen_tokens, gen_ms)
             VALUES(?1,?2,1,?3,?4,?5,?6,?7,?8,?9,?10)
             ON CONFLICT(key_id, day) DO UPDATE SET requests=requests+1, ok=ok+excluded.ok, errors=errors+excluded.errors,
                rejected=rejected+excluded.rejected, prompt_tokens=prompt_tokens+excluded.prompt_tokens,
                completion_tokens=completion_tokens+excluded.completion_tokens, latency_ms=latency_ms+excluded.latency_ms,
                gen_tokens=gen_tokens+excluded.gen_tokens, gen_ms=gen_ms+excluded.gen_ms",
            params![
                id,
                day,
                (o.ok && !o.rejected) as i64,
                (!o.ok && !o.rejected) as i64,
                o.rejected as i64,
                o.prompt_tokens as i64,
                o.completion_tokens as i64,
                if o.rejected { 0 } else { o.latency_ms as i64 },
                o.gen_tokens as i64,
                o.gen_ms
            ],
        )?;
        if o.rejected {
            tx.execute("UPDATE api_keys SET quota_json=?2 WHERE id=?1", params![id, quota_json])?;
        } else {
            tx.execute("UPDATE api_keys SET quota_json=?2, last_used_at=?3 WHERE id=?1", params![id, quota_json, now])?;
        }
        tx.commit()?;
        drop(c);
        if let Some(key) = self.cache.lock().unwrap().by_id.get_mut(id) {
            key.quota = quota;
            if !o.rejected {
                key.last_used_at = Some(now);
            }
        }
        Ok(())
    }

    /// Daily rows for one key, or all keys added together when `id` is `None`.
    pub fn usage_rows(&self, id: Option<&str>) -> Result<Vec<UsageRow>> {
        let c = self.db.c();
        let sql = "SELECT day, SUM(requests), SUM(ok), SUM(errors), SUM(rejected), SUM(prompt_tokens), SUM(completion_tokens),
                   SUM(latency_ms), SUM(gen_tokens), SUM(gen_ms) FROM api_usage WHERE (?1 IS NULL OR key_id = ?1)
                   GROUP BY day ORDER BY day";
        let mut st = c.prepare(sql)?;
        let rows = st.query_map([id], |r| {
            let u = |i: usize| r.get::<_, i64>(i).map(|v| v.max(0) as u64);
            Ok(UsageRow {
                period: r.get(0)?,
                requests: u(1)?,
                ok: u(2)?,
                errors: u(3)?,
                rejected: u(4)?,
                prompt_tokens: u(5)?,
                completion_tokens: u(6)?,
                latency_ms: u(7)?,
                gen_tokens: u(8)?,
                gen_ms: r.get(9)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn stats(&self, id: Option<&str>, days: usize) -> Result<KeyStats> {
        Ok(summarize(self.usage_rows(id)?, days))
    }

    /// True when a key with this hash exists (tests only: the hash never leaves the store).
    #[cfg(test)]
    fn stored_hash(&self, id: &str) -> Option<String> {
        use rusqlite::OptionalExtension;
        self.db.c().query_row("SELECT hash FROM api_keys WHERE id=?1", [id], |r| r.get(0)).optional().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (KeyStore, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("rl-keys-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Arc::new(Db::open(&dir.join("t.db")).unwrap());
        (KeyStore::open(db).unwrap(), dir)
    }

    fn spec(name: &str) -> KeySpec {
        KeySpec { name: name.into(), ..Default::default() }
    }

    #[test]
    fn secrets_are_random_and_only_hashed() {
        let (s, dir) = store();
        let a = s.create(&spec("a")).unwrap();
        let b = s.create(&spec("b")).unwrap();
        assert_ne!(a.secret, b.secret);
        assert!(a.secret.starts_with(KEY_PREFIX) && a.secret.len() == KEY_PREFIX.len() + 64);
        // The database holds the hash, never the key.
        assert_eq!(s.stored_hash(&a.key.id).unwrap(), hash_secret(&a.secret));
        for f in std::fs::read_dir(&dir).unwrap() {
            let raw = std::fs::read(f.unwrap().path()).unwrap();
            assert!(!String::from_utf8_lossy(&raw).contains(&a.secret[KEY_PREFIX.len()..]));
        }
        // The hint shows only a few characters.
        assert!(a.key.hint.starts_with(&a.secret[..10]) && a.key.hint.ends_with(&a.secret[a.secret.len() - 4..]));
        assert!(!serde_json::to_string(&a.key).unwrap().contains(&a.secret));
    }

    #[test]
    fn authentication_rules() {
        let (s, _d) = store();
        let k = s.create(&spec("k")).unwrap();
        assert_eq!(s.authenticate(Some(&k.secret), 0).unwrap().id, k.key.id);
        assert_eq!(s.authenticate(None, 0), Err(AuthError::Missing));
        assert_eq!(s.authenticate(Some("  "), 0), Err(AuthError::Missing));
        assert_eq!(s.authenticate(Some("sk-rl-wrong"), 0), Err(AuthError::Invalid));
        // A key differing in one character is rejected.
        let mut near = k.secret.clone();
        let last = near.pop().unwrap();
        near.push(if last == '0' { '1' } else { '0' });
        assert_eq!(s.authenticate(Some(&near), 0), Err(AuthError::Invalid));

        s.set_enabled(&k.key.id, false).unwrap();
        assert_eq!(s.authenticate(Some(&k.secret), 0), Err(AuthError::Disabled));
        s.set_enabled(&k.key.id, true).unwrap();
        assert!(s.authenticate(Some(&k.secret), 0).is_ok());

        let mut sp = spec("k");
        sp.expires_at = Some(1000);
        s.update(&k.key.id, &sp).unwrap();
        assert!(s.authenticate(Some(&k.secret), 999).is_ok());
        assert_eq!(s.authenticate(Some(&k.secret), 1000), Err(AuthError::Expired));

        s.revoke(&k.key.id).unwrap();
        assert_eq!(s.authenticate(Some(&k.secret), 0), Err(AuthError::Revoked));
        assert!(s.set_enabled(&k.key.id, true).is_err());
        assert!(s.reset(&k.key.id).is_err());
    }

    #[test]
    fn reset_invalidates_the_old_key_at_once() {
        let (s, _d) = store();
        let k = s.create(&spec("k")).unwrap();
        let other = s.create(&spec("other")).unwrap();
        let r = s.reset(&k.key.id).unwrap();
        assert_ne!(r.secret, k.secret);
        assert_eq!(r.key.id, k.key.id);
        assert_eq!(s.authenticate(Some(&k.secret), 0), Err(AuthError::Invalid));
        assert_eq!(s.authenticate(Some(&r.secret), 0).unwrap().id, k.key.id);
        // Other keys are not affected.
        assert!(s.authenticate(Some(&other.secret), 0).is_ok());
        // Also after a restart (reloaded from the database).
        let s2 = KeyStore::open(s.db.clone()).unwrap();
        assert_eq!(s2.authenticate(Some(&k.secret), 0), Err(AuthError::Invalid));
        assert!(s2.authenticate(Some(&r.secret), 0).is_ok());
    }

    #[test]
    fn model_permissions() {
        let (s, _d) = store();
        let mut sp = spec("m");
        sp.models = vec!["D:/m/a.gguf".into(), " ".into()];
        let k = s.create(&sp).unwrap().key;
        assert_eq!(k.models, vec!["D:/m/a.gguf".to_string()]);
        assert!(allows_model(&k, "d:/m/A.gguf"));
        assert!(!allows_model(&k, "D:/m/b.gguf"));
        let all = s.create(&spec("all")).unwrap().key;
        assert!(allows_model(&all, "anything"));
    }

    #[test]
    fn usage_counts_and_resets() {
        let (s, _d) = store();
        let k = s.create(&spec("u")).unwrap().key;
        let ok = Outcome { ok: true, prompt_tokens: 10, completion_tokens: 20, latency_ms: 100, gen_tokens: 20, gen_ms: 400.0, ..Default::default() };
        s.record_on(&k.id, &ok, "2026-12-04", "2026-12").unwrap();
        s.record_on(&k.id, &ok, "2026-12-05", "2026-12").unwrap();
        s.record_on(&k.id, &Outcome { ok: false, latency_ms: 50, ..Default::default() }, "2026-12-05", "2026-12").unwrap();
        s.record_on(&k.id, &Outcome { rejected: true, ..Default::default() }, "2026-12-05", "2026-12").unwrap();
        let q = s.get(&k.id).unwrap().quota;
        assert_eq!((q.day.as_str(), q.day_tokens, q.month_tokens, q.total_tokens), ("2026-12-05", 30, 60, 60));
        let st = s.stats(Some(&k.id), 30).unwrap();
        assert_eq!((st.total.requests, st.total.ok, st.total.errors, st.total.rejected), (4, 2, 1, 1));
        assert_eq!((st.total.prompt_tokens, st.total.completion_tokens), (20, 40));
        assert_eq!(st.daily.len(), 2);
        assert_eq!(st.monthly.len(), 1);
        assert!((st.avg_tps.unwrap() - 50.0).abs() < 1e-9);
        assert!((st.avg_latency_ms.unwrap() - 250.0 / 3.0).abs() < 1e-9);
        assert!((st.success_rate.unwrap() - 2.0 / 3.0).abs() < 1e-9);
        // Reset: quota counters go to zero, history stays unless asked.
        s.reset_usage(&k.id, false).unwrap();
        assert_eq!(s.get(&k.id).unwrap().quota.total_tokens, 0);
        assert_eq!(s.stats(Some(&k.id), 30).unwrap().total.requests, 4);
        s.reset_usage(&k.id, true).unwrap();
        assert_eq!(s.stats(Some(&k.id), 30).unwrap().total.requests, 0);
        // Only revoked keys can be deleted.
        assert!(s.delete(&k.id).is_err());
        s.revoke(&k.id).unwrap();
        s.delete(&k.id).unwrap();
        assert!(s.list().is_empty());
    }

    #[test]
    fn changes_from_another_process_apply_at_once() {
        let (gui, dir) = store();
        // A second connection to the same file stands in for the CLI.
        let cli = KeyStore::open(Arc::new(Db::open(&dir.join("t.db")).unwrap())).unwrap();
        let k = gui.create(&spec("k")).unwrap();
        assert!(cli.authenticate(Some(&k.secret), 0).is_ok());
        cli.revoke(&k.key.id).unwrap();
        assert_eq!(gui.authenticate(Some(&k.secret), 0), Err(AuthError::Revoked));
        let k2 = cli.create(&spec("from cli")).unwrap();
        assert!(gui.authenticate(Some(&k2.secret), 0).is_ok());
        let r = cli.reset(&k2.key.id).unwrap();
        assert_eq!(gui.authenticate(Some(&k2.secret), 0), Err(AuthError::Invalid));
        assert!(gui.authenticate(Some(&r.secret), 0).is_ok());
        cli.set_enabled(&k2.key.id, false).unwrap();
        assert_eq!(gui.authenticate(Some(&r.secret), 0), Err(AuthError::Disabled));
        // Usage recorded by both processes adds up.
        let o = Outcome { ok: true, prompt_tokens: 3, completion_tokens: 4, ..Default::default() };
        gui.record_on(&k2.key.id, &o, "2026-12-05", "2026-12").unwrap();
        cli.record_on(&k2.key.id, &o, "2026-12-05", "2026-12").unwrap();
        gui.record_on(&k2.key.id, &o, "2026-12-05", "2026-12").unwrap();
        assert_eq!(cli.get(&k2.key.id).unwrap().quota.total_tokens, 21);
        assert_eq!(gui.get(&k2.key.id).unwrap().quota.total_tokens, 21);
        assert_eq!(cli.stats(Some(&k2.key.id), 30).unwrap().total.requests, 3);
    }

    #[test]
    fn names_are_required() {
        let (s, _d) = store();
        assert!(s.create(&spec("  ")).is_err());
        assert!(s.create(&spec(&"x".repeat(65))).is_err());
    }
}
