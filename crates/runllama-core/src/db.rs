//! SQLite storage: settings, model index, conversations, benchmark results.

use crate::{paths, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;

pub struct Db {
    conn: Mutex<Connection>,
}

const SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS model_dirs (path TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS models (
    path TEXT PRIMARY KEY,
    file_name TEXT NOT NULL,
    name TEXT,
    arch TEXT,
    quant TEXT,
    size_bytes INTEGER NOT NULL,
    size_label TEXT,
    license TEXT,
    ctx_train INTEGER,
    block_count INTEGER,
    embd INTEGER,
    head_count INTEGER,
    head_count_kv INTEGER,
    key_length INTEGER,
    value_length INTEGER,
    expert_count INTEGER,
    is_mmproj INTEGER NOT NULL DEFAULT 0,
    has_chat_template INTEGER NOT NULL DEFAULT 0,
    mtime INTEGER NOT NULL DEFAULT 0,
    added_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS launch_profiles (model_path TEXT PRIMARY KEY, params_json TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS conversations (
    id TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    model_path TEXT,
    system_prompt TEXT NOT NULL DEFAULT '',
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS messages (
    id TEXT PRIMARY KEY,
    conv_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    role TEXT NOT NULL,
    content TEXT NOT NULL,
    reasoning TEXT NOT NULL DEFAULT '',
    attachments_json TEXT NOT NULL DEFAULT '[]',
    stats_json TEXT,
    created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_conv ON messages(conv_id, seq);
CREATE TABLE IF NOT EXISTS benchmarks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    model_path TEXT NOT NULL,
    model_name TEXT NOT NULL,
    created_at TEXT NOT NULL,
    result_json TEXT NOT NULL
);
"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelRow {
    pub path: String,
    pub file_name: String,
    pub name: Option<String>,
    pub arch: Option<String>,
    pub quant: Option<String>,
    pub size_bytes: u64,
    pub size_label: Option<String>,
    pub license: Option<String>,
    pub ctx_train: Option<u64>,
    pub block_count: Option<u64>,
    pub embd: Option<u64>,
    pub head_count: Option<u64>,
    pub head_count_kv: Option<u64>,
    /// Per-head K / V dimensions (`attention.key_length` / `value_length`), when the model states them.
    pub key_length: Option<u64>,
    pub value_length: Option<u64>,
    pub expert_count: Option<u64>,
    pub is_mmproj: bool,
    pub has_chat_template: bool,
    pub mtime: i64,
    pub added_at: String,
    /// Not stored: filled in by `models::list` (mmproj found next to the model).
    #[serde(default)]
    pub mmproj_path: Option<String>,
    /// Not stored: latest measured generation speed, if this model was benchmarked or used.
    #[serde(default)]
    pub measured_tps: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub model_path: Option<String>,
    pub system_prompt: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: String,
    pub conv_id: String,
    pub seq: i64,
    pub role: String,
    pub content: String,
    #[serde(default)]
    pub reasoning: String,
    /// JSON array of `{kind:"image"|"text", name, data}`.
    #[serde(default)]
    pub attachments: serde_json::Value,
    #[serde(default)]
    pub stats: Option<serde_json::Value>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchmarkRow {
    pub id: i64,
    pub model_path: String,
    pub model_name: String,
    pub created_at: String,
    pub result: serde_json::Value,
}

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

impl Db {
    pub fn open_default() -> Result<Self> {
        paths::ensure_data_dir()?;
        Self::open(&paths::db_path())
    }

    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch(SCHEMA)?;
        conn.execute_batch(crate::fileengine::SCHEMA)?;
        conn.execute_batch(crate::gateway::SCHEMA)?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    pub(crate) fn c(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---- settings -------------------------------------------------------
    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .c()
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.c().execute(
            "INSERT INTO settings(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn all_settings(&self) -> Result<Vec<(String, String)>> {
        let c = self.c();
        let mut st = c.prepare("SELECT key, value FROM settings ORDER BY key")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    // ---- model dirs -----------------------------------------------------
    pub fn model_dirs(&self) -> Result<Vec<String>> {
        let c = self.c();
        let mut st = c.prepare("SELECT path FROM model_dirs ORDER BY path")?;
        let rows = st.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn add_model_dir(&self, path: &str) -> Result<()> {
        self.c()
            .execute("INSERT OR IGNORE INTO model_dirs(path) VALUES(?1)", [path])?;
        Ok(())
    }

    pub fn remove_model_dir(&self, path: &str) -> Result<()> {
        self.c().execute("DELETE FROM model_dirs WHERE path = ?1", [path])?;
        Ok(())
    }

    // ---- models ---------------------------------------------------------
    pub fn upsert_model(&self, m: &ModelRow) -> Result<()> {
        self.c().execute(
            "INSERT INTO models(path, file_name, name, arch, quant, size_bytes, size_label, license, ctx_train,
                block_count, embd, head_count, head_count_kv, expert_count, is_mmproj, has_chat_template, mtime, added_at, key_length, value_length)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)
             ON CONFLICT(path) DO UPDATE SET file_name=excluded.file_name, name=excluded.name, arch=excluded.arch,
                quant=excluded.quant, size_bytes=excluded.size_bytes, size_label=excluded.size_label,
                license=excluded.license, ctx_train=excluded.ctx_train, block_count=excluded.block_count,
                embd=excluded.embd, head_count=excluded.head_count, head_count_kv=excluded.head_count_kv,
                expert_count=excluded.expert_count, is_mmproj=excluded.is_mmproj,
                has_chat_template=excluded.has_chat_template, mtime=excluded.mtime,
                key_length=excluded.key_length, value_length=excluded.value_length",
            params![
                m.path, m.file_name, m.name, m.arch, m.quant, m.size_bytes as i64, m.size_label, m.license,
                m.ctx_train.map(|v| v as i64), m.block_count.map(|v| v as i64), m.embd.map(|v| v as i64),
                m.head_count.map(|v| v as i64), m.head_count_kv.map(|v| v as i64),
                m.expert_count.map(|v| v as i64), m.is_mmproj, m.has_chat_template, m.mtime, m.added_at,
                m.key_length.map(|v| v as i64), m.value_length.map(|v| v as i64)
            ],
        )?;
        Ok(())
    }

    pub fn models(&self) -> Result<Vec<ModelRow>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT path, file_name, name, arch, quant, size_bytes, size_label, license, ctx_train, block_count,
                    embd, head_count, head_count_kv, expert_count, is_mmproj, has_chat_template, mtime, added_at,
                    key_length, value_length
             FROM models ORDER BY file_name COLLATE NOCASE",
        )?;
        let u = |v: Option<i64>| v.map(|x| x as u64);
        let rows = st.query_map([], |r| {
            Ok(ModelRow {
                path: r.get(0)?,
                file_name: r.get(1)?,
                name: r.get(2)?,
                arch: r.get(3)?,
                quant: r.get(4)?,
                size_bytes: r.get::<_, i64>(5)? as u64,
                size_label: r.get(6)?,
                license: r.get(7)?,
                ctx_train: u(r.get(8)?),
                block_count: u(r.get(9)?),
                embd: u(r.get(10)?),
                head_count: u(r.get(11)?),
                head_count_kv: u(r.get(12)?),
                expert_count: u(r.get(13)?),
                is_mmproj: r.get(14)?,
                has_chat_template: r.get(15)?,
                mtime: r.get(16)?,
                added_at: r.get(17)?,
                key_length: u(r.get(18)?),
                value_length: u(r.get(19)?),
                mmproj_path: None,
                measured_tps: None,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn model(&self, path: &str) -> Result<Option<ModelRow>> {
        Ok(self.models()?.into_iter().find(|m| m.path == path))
    }

    pub fn remove_model(&self, path: &str) -> Result<()> {
        let c = self.c();
        c.execute("DELETE FROM models WHERE path = ?1", [path])?;
        c.execute("DELETE FROM launch_profiles WHERE model_path = ?1", [path])?;
        Ok(())
    }

    // ---- launch profiles ------------------------------------------------
    pub fn launch_profile(&self, model_path: &str) -> Result<Option<String>> {
        Ok(self
            .c()
            .query_row(
                "SELECT params_json FROM launch_profiles WHERE model_path = ?1",
                [model_path],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn save_launch_profile(&self, model_path: &str, json: &str) -> Result<()> {
        self.c().execute(
            "INSERT INTO launch_profiles(model_path, params_json) VALUES(?1, ?2)
             ON CONFLICT(model_path) DO UPDATE SET params_json = excluded.params_json",
            params![model_path, json],
        )?;
        Ok(())
    }

    // ---- conversations --------------------------------------------------
    pub fn conversations(&self) -> Result<Vec<Conversation>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT id, title, model_path, system_prompt, created_at, updated_at FROM conversations ORDER BY updated_at DESC",
        )?;
        let rows = st.query_map([], |r| {
            Ok(Conversation {
                id: r.get(0)?,
                title: r.get(1)?,
                model_path: r.get(2)?,
                system_prompt: r.get(3)?,
                created_at: r.get(4)?,
                updated_at: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn create_conversation(&self, title: &str, model_path: Option<&str>, system_prompt: &str) -> Result<Conversation> {
        let conv = Conversation {
            id: uuid::Uuid::new_v4().to_string(),
            title: title.to_string(),
            model_path: model_path.map(str::to_string),
            system_prompt: system_prompt.to_string(),
            created_at: now(),
            updated_at: now(),
        };
        self.c().execute(
            "INSERT INTO conversations(id, title, model_path, system_prompt, created_at, updated_at) VALUES(?1,?2,?3,?4,?5,?6)",
            params![conv.id, conv.title, conv.model_path, conv.system_prompt, conv.created_at, conv.updated_at],
        )?;
        Ok(conv)
    }

    pub fn update_conversation(&self, id: &str, title: Option<&str>, system_prompt: Option<&str>, model_path: Option<&str>) -> Result<()> {
        let c = self.c();
        if let Some(t) = title {
            c.execute("UPDATE conversations SET title = ?2 WHERE id = ?1", params![id, t])?;
        }
        if let Some(s) = system_prompt {
            c.execute("UPDATE conversations SET system_prompt = ?2 WHERE id = ?1", params![id, s])?;
        }
        if let Some(m) = model_path {
            c.execute("UPDATE conversations SET model_path = ?2 WHERE id = ?1", params![id, m])?;
        }
        c.execute("UPDATE conversations SET updated_at = ?2 WHERE id = ?1", params![id, now()])?;
        Ok(())
    }

    pub fn delete_conversation(&self, id: &str) -> Result<()> {
        let c = self.c();
        c.execute("DELETE FROM messages WHERE conv_id = ?1", [id])?;
        c.execute("DELETE FROM conversations WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Ids of stored attachment files that some message still refers to.
    pub fn attachment_ids(&self) -> Result<std::collections::HashSet<String>> {
        let c = self.c();
        let mut st = c.prepare("SELECT attachments_json FROM messages WHERE attachments_json <> '[]'")?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?;
        let mut ids = std::collections::HashSet::new();
        for json in rows.flatten() {
            if let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(&json) {
                for it in items {
                    if let Some(id) = it.get("id").and_then(|v| v.as_str()) {
                        ids.insert(id.to_string());
                    }
                }
            }
        }
        Ok(ids)
    }

    pub fn messages(&self, conv_id: &str) -> Result<Vec<Message>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT id, conv_id, seq, role, content, reasoning, attachments_json, stats_json, created_at
             FROM messages WHERE conv_id = ?1 ORDER BY seq",
        )?;
        let rows = st.query_map([conv_id], |r| {
            let att: String = r.get(6)?;
            let stats: Option<String> = r.get(7)?;
            Ok(Message {
                id: r.get(0)?,
                conv_id: r.get(1)?,
                seq: r.get(2)?,
                role: r.get(3)?,
                content: r.get(4)?,
                reasoning: r.get(5)?,
                attachments: serde_json::from_str(&att).unwrap_or(serde_json::Value::Array(vec![])),
                stats: stats.and_then(|s| serde_json::from_str(&s).ok()),
                created_at: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Appends a message at the end of the conversation.
    pub fn add_message(
        &self,
        conv_id: &str,
        role: &str,
        content: &str,
        reasoning: &str,
        attachments: &serde_json::Value,
        stats: Option<&serde_json::Value>,
    ) -> Result<Message> {
        let c = self.c();
        let seq: i64 = c.query_row(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM messages WHERE conv_id = ?1",
            [conv_id],
            |r| r.get(0),
        )?;
        let msg = Message {
            id: uuid::Uuid::new_v4().to_string(),
            conv_id: conv_id.to_string(),
            seq,
            role: role.to_string(),
            content: content.to_string(),
            reasoning: reasoning.to_string(),
            attachments: attachments.clone(),
            stats: stats.cloned(),
            created_at: now(),
        };
        c.execute(
            "INSERT INTO messages(id, conv_id, seq, role, content, reasoning, attachments_json, stats_json, created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                msg.id, msg.conv_id, msg.seq, msg.role, msg.content, msg.reasoning,
                msg.attachments.to_string(), msg.stats.as_ref().map(|s| s.to_string()), msg.created_at
            ],
        )?;
        c.execute("UPDATE conversations SET updated_at = ?2 WHERE id = ?1", params![conv_id, now()])?;
        Ok(msg)
    }

    pub fn update_message_content(&self, id: &str, content: &str) -> Result<()> {
        self.c()
            .execute("UPDATE messages SET content = ?2 WHERE id = ?1", params![id, content])?;
        Ok(())
    }

    /// Deletes the given message (when `inclusive`) and everything after it.
    /// Used by "edit message" and "regenerate".
    pub fn truncate_messages(&self, conv_id: &str, from_seq: i64, inclusive: bool) -> Result<()> {
        let op = if inclusive { ">=" } else { ">" };
        self.c().execute(
            &format!("DELETE FROM messages WHERE conv_id = ?1 AND seq {op} ?2"),
            params![conv_id, from_seq],
        )?;
        Ok(())
    }

    // ---- benchmarks -----------------------------------------------------
    pub fn add_benchmark(&self, model_path: &str, model_name: &str, result: &serde_json::Value) -> Result<i64> {
        let c = self.c();
        c.execute(
            "INSERT INTO benchmarks(model_path, model_name, created_at, result_json) VALUES(?1,?2,?3,?4)",
            params![model_path, model_name, now(), result.to_string()],
        )?;
        Ok(c.last_insert_rowid())
    }

    pub fn benchmarks(&self) -> Result<Vec<BenchmarkRow>> {
        let c = self.c();
        let mut st = c.prepare(
            "SELECT id, model_path, model_name, created_at, result_json FROM benchmarks ORDER BY id DESC",
        )?;
        let rows = st.query_map([], |r| {
            let j: String = r.get(4)?;
            Ok(BenchmarkRow {
                id: r.get(0)?,
                model_path: r.get(1)?,
                model_name: r.get(2)?,
                created_at: r.get(3)?,
                result: serde_json::from_str(&j).unwrap_or(serde_json::Value::Null),
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn delete_benchmark(&self, id: i64) -> Result<()> {
        self.c().execute("DELETE FROM benchmarks WHERE id = ?1", [id])?;
        Ok(())
    }

    /// Latest *measured* generation speed per model path (benchmarks only).
    pub fn measured_speeds(&self) -> Result<std::collections::HashMap<String, f64>> {
        let mut out = std::collections::HashMap::new();
        for b in self.benchmarks()?.into_iter().rev() {
            if let Some(tps) = b.result.pointer("/summary/gen_tps_avg").and_then(|v| v.as_f64()) {
                out.insert(b.model_path, tps);
            }
        }
        Ok(out)
    }
}
