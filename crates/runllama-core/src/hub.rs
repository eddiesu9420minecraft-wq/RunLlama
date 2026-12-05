//! Hugging Face Hub: model search, repository files and a resumable,
//! verified download queue.
//!
//! Only the official `huggingface.co` endpoints are used. RunLlama adds no
//! throttling of its own; the optional speed limit is set by the user.
//!
//! Safety:
//! - repository ids and file paths from the API are validated before they
//!   become local paths (no `..`, no absolute paths, no Windows device names);
//! - a file is written to `<dest>.part` and only renamed to its final name
//!   after its size and SHA-256 (the LFS object id published by the Hub) match;
//! - the access token is sent only to huggingface.co (reqwest drops the
//!   `Authorization` header when a redirect goes to another host) and is never
//!   written to the database or the log.

use crate::db::Db;
use crate::{Error, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::Notify;

pub const HUB: &str = "https://huggingface.co";
const MIB: u64 = 1024 * 1024;
/// Kept free on the destination disk after all queued downloads complete.
pub const DISK_RESERVE: u64 = 2 * 1024 * MIB;

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS hub_downloads (
    id TEXT PRIMARY KEY,
    repo TEXT NOT NULL,
    revision TEXT NOT NULL,
    file TEXT NOT NULL,
    dest TEXT NOT NULL,
    size INTEGER NOT NULL,
    sha256 TEXT,
    downloaded INTEGER NOT NULL DEFAULT 0,
    state TEXT NOT NULL,
    error TEXT,
    verified INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    finished_at TEXT
);
"#;

// ---- validation -------------------------------------------------------------

fn name_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && !s.starts_with(['.', '-'])
        && !s.contains("..")
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// `owner/name` as used by the Hub.
pub fn valid_repo(id: &str) -> bool {
    let mut it = id.split('/');
    matches!((it.next(), it.next(), it.next()), (Some(a), Some(b), None) if name_ok(a) && name_ok(b))
}

fn valid_revision(r: &str) -> bool {
    !r.is_empty() && r.len() <= 100 && !r.contains("..") && r.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2",
    "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// A repository file path turned into a relative local path, or None if it
/// could escape the destination folder or is not a valid Windows file name.
pub fn safe_rel_path(p: &str) -> Option<PathBuf> {
    if p.is_empty() || p.len() > 400 || p.starts_with('/') {
        return None;
    }
    let mut out = PathBuf::new();
    for part in p.split('/') {
        let bad_char = part.chars().any(|c| c.is_control() || matches!(c, '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*'));
        let stem = part.split('.').next().unwrap_or("").to_ascii_uppercase();
        if part.is_empty() || part == "." || part == ".." || bad_char || part.ends_with(['.', ' ']) || RESERVED.contains(&stem.as_str()) {
            return None;
        }
        out.push(part);
    }
    Some(out)
}

/// Local folder for a repository: `<root>/<owner>__<name>` (the layout most
/// GGUF collections already use).
pub fn repo_folder(root: &Path, repo: &str) -> Option<PathBuf> {
    valid_repo(repo).then(|| root.join(repo.replace('/', "__")))
}

// ---- file naming ------------------------------------------------------------

fn is_quant_token(t: &str) -> bool {
    let t = t.to_ascii_uppercase();
    let b = t.as_bytes();
    let digit_at = |i: usize| b.get(i).is_some_and(|c| c.is_ascii_digit());
    matches!(t.as_str(), "F16" | "BF16" | "F32" | "MXFP4" | "MXFP4_MOE")
        || (t.starts_with('Q') && digit_at(1))
        || (t.starts_with("IQ") && digit_at(2))
        || (t.starts_with("TQ") && digit_at(2))
}

/// Quantisation label from a GGUF file name, e.g. `Q4_K_M`, `UD-Q2_K_XL`, `IQ4_XS`.
pub fn quant_of(file: &str) -> Option<String> {
    let name = file.rsplit('/').next().unwrap_or(file);
    let stem = name.strip_suffix(".gguf").unwrap_or(name);
    let stem = strip_shard(stem).0;
    let parts: Vec<&str> = stem.split(['-', '.']).collect();
    for (i, p) in parts.iter().enumerate().rev() {
        if is_quant_token(p) {
            if i > 0 && parts[i - 1].eq_ignore_ascii_case("UD") {
                return Some(format!("UD-{}", p.to_ascii_uppercase()));
            }
            return Some(p.to_ascii_uppercase());
        }
    }
    None
}

/// `name-00001-of-00003` -> (`name`, Some((1, 3))).
pub fn strip_shard(stem: &str) -> (&str, Option<(u32, u32)>) {
    let b = stem.as_bytes();
    // "-00001-of-00003" is 15 characters.
    if b.len() > 15 && stem.is_char_boundary(b.len() - 15) {
        let tail = &stem[b.len() - 15..];
        if tail.starts_with('-') && &tail[6..10] == "-of-" {
            if let (Ok(i), Ok(n)) = (tail[1..6].parse::<u32>(), tail[10..].parse::<u32>()) {
                if i >= 1 && i <= n {
                    return (&stem[..b.len() - 15], Some((i, n)));
                }
            }
        }
    }
    (stem, None)
}

fn is_mmproj(path: &str) -> bool {
    let n = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    n.ends_with(".gguf") && (n.contains("mmproj") || n.contains("projector"))
}

// ---- search & repository ----------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoSummary {
    pub id: String,
    pub downloads: u64,
    pub likes: u64,
    pub last_modified: Option<String>,
    /// `false`, or how access is granted (`auto` / `manual`).
    pub gated: String,
    pub pipeline: Option<String>,
    pub tags: Vec<String>,
    /// The repository says it takes images (pipeline or tags).
    pub vision: bool,
}

fn gated_of(v: &Value) -> String {
    match v.get("gated") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(true)) => "true".into(),
        _ => "false".into(),
    }
}

fn summary(v: &Value) -> Option<RepoSummary> {
    let id = v.get("id")?.as_str()?.to_string();
    if !valid_repo(&id) {
        return None;
    }
    let tags: Vec<String> = v
        .get("tags")
        .and_then(|t| t.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let pipeline = v.get("pipeline_tag").and_then(|x| x.as_str()).map(str::to_string);
    let vision = pipeline.as_deref() == Some("image-text-to-text") || tags.iter().any(|t| t == "image-text-to-text" || t == "vision");
    Some(RepoSummary {
        id,
        downloads: v.get("downloads").and_then(|x| x.as_u64()).unwrap_or(0),
        likes: v.get("likes").and_then(|x| x.as_u64()).unwrap_or(0),
        last_modified: v.get("lastModified").and_then(|x| x.as_str()).map(str::to_string),
        gated: gated_of(v),
        pipeline,
        tags,
        vision,
    })
}

fn get(http: &reqwest::Client, url: &str, token: Option<&str>) -> reqwest::RequestBuilder {
    let mut r = http.get(url).header("User-Agent", concat!("RunLlama/", env!("CARGO_PKG_VERSION")));
    if let Some(t) = token.filter(|t| !t.is_empty()) {
        r = r.bearer_auth(t);
    }
    r
}

async fn json_or_error(resp: reqwest::Response) -> Result<Value> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp.json().await?);
    }
    let body = resp.text().await.unwrap_or_default();
    let msg = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
        .unwrap_or_else(|| body.chars().take(200).collect());
    Err(match status.as_u16() {
        401 | 403 => Error::Invalid(format!("hub_auth: {msg}")),
        404 => Error::Invalid("hub_not_found".into()),
        429 => Error::Backend("hub_rate_limited".into()),
        _ => Error::Backend(format!("Hugging Face returned {status}: {msg}")),
    })
}

/// GGUF repositories matching `query`. `sort`: downloads, likes, lastModified or trendingScore.
pub async fn search(http: &reqwest::Client, query: &str, sort: &str, limit: u32, token: Option<&str>) -> Result<Vec<RepoSummary>> {
    let sort = match sort {
        "likes" | "lastModified" | "trendingScore" => sort,
        _ => "downloads",
    };
    let limit = limit.clamp(1, 100).to_string();
    let mut q: Vec<(&str, &str)> = vec![("filter", "gguf"), ("sort", sort), ("direction", "-1"), ("limit", &limit)];
    let query = query.trim();
    if !query.is_empty() {
        q.push(("search", query));
    }
    for e in ["downloads", "likes", "lastModified", "gated", "tags", "pipeline_tag"] {
        q.push(("expand[]", e));
    }
    let resp = get(http, &format!("{HUB}/api/models"), token).query(&q).send().await?;
    let v = json_or_error(resp).await?;
    Ok(v.as_array().map(|a| a.iter().filter_map(summary).collect()).unwrap_or_default())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoFile {
    pub path: String,
    pub size: u64,
    /// SHA-256 published by the Hub (LFS object id); None for small non-LFS files.
    pub sha256: Option<String>,
    /// `model`, `mmproj` or `other`.
    pub kind: String,
    pub quant: Option<String>,
    pub shard: Option<(u32, u32)>,
}

/// One downloadable choice: a single GGUF, all shards of a split GGUF, or a projector.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileOption {
    pub key: String,
    pub label: String,
    pub kind: String,
    pub quant: Option<String>,
    pub files: Vec<String>,
    pub size: u64,
    /// All shards present (for split GGUFs).
    pub complete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoDetail {
    pub id: String,
    pub revision: String,
    pub gated: String,
    pub license: Option<String>,
    pub architecture: Option<String>,
    pub params: Option<u64>,
    pub context_length: Option<u64>,
    pub vision: bool,
    pub files: Vec<RepoFile>,
    pub options: Vec<FileOption>,
}

pub fn file_options(files: &[RepoFile]) -> Vec<FileOption> {
    let mut groups: Vec<FileOption> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for f in files.iter().filter(|f| f.kind != "other") {
        let name = f.path.rsplit('/').next().unwrap_or(&f.path);
        let stem = name.strip_suffix(".gguf").unwrap_or(name);
        let (base, shard) = strip_shard(stem);
        let folder = f.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        let key = if shard.is_some() { format!("{folder}/{base}") } else { f.path.clone() };
        let i = *index.entry(key.clone()).or_insert_with(|| {
            groups.push(FileOption {
                key: key.clone(),
                label: if shard.is_some() { format!("{base} ({} parts)", shard.map(|s| s.1).unwrap_or(1)) } else { name.to_string() },
                kind: f.kind.clone(),
                quant: f.quant.clone(),
                files: Vec::new(),
                size: 0,
                complete: true,
            });
            groups.len() - 1
        });
        groups[i].files.push(f.path.clone());
        groups[i].size += f.size;
    }
    for g in &mut groups {
        g.files.sort();
        let total = files.iter().find(|f| f.path == g.files[0]).and_then(|f| f.shard).map(|s| s.1 as usize);
        g.complete = total.map_or(true, |n| n == g.files.len());
    }
    // Projectors first, then models by size.
    groups.sort_by(|a, b| (a.kind != "mmproj").cmp(&(b.kind != "mmproj")).then(a.size.cmp(&b.size)));
    groups
}

fn repo_file(v: &Value) -> Option<RepoFile> {
    if v.get("type")?.as_str()? != "file" {
        return None;
    }
    let path = v.get("path")?.as_str()?.to_string();
    safe_rel_path(&path)?;
    let size = v.get("size").and_then(|x| x.as_u64()).unwrap_or(0);
    let sha256 = v
        .pointer("/lfs/oid")
        .and_then(|x| x.as_str())
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(|s| s.to_ascii_lowercase());
    let lower = path.to_ascii_lowercase();
    let kind = if is_mmproj(&path) {
        "mmproj"
    } else if lower.ends_with(".gguf") {
        "model"
    } else {
        "other"
    };
    let stem = path.rsplit('/').next().unwrap_or(&path).trim_end_matches(".gguf").to_string();
    Some(RepoFile {
        quant: if kind == "model" { quant_of(&path) } else { None },
        shard: strip_shard(&stem).1,
        path,
        size,
        sha256,
        kind: kind.into(),
    })
}

/// Repository metadata and its files (all pages of the tree listing).
pub async fn repo(http: &reqwest::Client, id: &str, revision: &str, token: Option<&str>) -> Result<RepoDetail> {
    if !valid_repo(id) || !valid_revision(revision) {
        return Err(Error::Invalid("invalid repository id".into()));
    }
    let info = json_or_error(
        get(http, &format!("{HUB}/api/models/{id}"), token)
            .query(&[("expand[]", "gguf"), ("expand[]", "gated"), ("expand[]", "cardData"), ("expand[]", "tags"), ("expand[]", "pipeline_tag")])
            .send()
            .await?,
    )
    .await?;
    let mut files = Vec::new();
    let mut url = format!("{HUB}/api/models/{id}/tree/{revision}?recursive=true");
    for _ in 0..50 {
        let resp = get(http, &url, token).send().await?;
        let next = resp
            .headers()
            .get("link")
            .and_then(|l| l.to_str().ok())
            .and_then(|l| l.split(',').find(|p| p.contains("rel=\"next\"")))
            .and_then(|p| p.split(['<', '>']).nth(1))
            .filter(|u| u.starts_with(HUB))
            .map(str::to_string);
        let v = json_or_error(resp).await?;
        files.extend(v.as_array().into_iter().flatten().filter_map(repo_file));
        match next {
            Some(n) => url = n,
            None => break,
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let s = summary(&info);
    Ok(RepoDetail {
        id: id.to_string(),
        revision: revision.to_string(),
        gated: gated_of(&info),
        license: info.pointer("/cardData/license").and_then(|x| x.as_str()).map(str::to_string),
        architecture: info.pointer("/gguf/architecture").and_then(|x| x.as_str()).map(str::to_string),
        params: info.pointer("/gguf/total").and_then(|x| x.as_u64()),
        context_length: info.pointer("/gguf/context_length").and_then(|x| x.as_u64()),
        vision: s.map(|s| s.vision).unwrap_or(false) || files.iter().any(|f| f.kind == "mmproj"),
        options: file_options(&files),
        files,
    })
}

// ---- disk -------------------------------------------------------------------

/// Free bytes on the volume holding `path` (or its nearest existing parent).
pub fn available_space(path: &Path) -> Option<u64> {
    let mut p = path.to_path_buf();
    while !p.exists() {
        if !p.pop() {
            return None;
        }
    }
    let p = std::fs::canonicalize(&p).unwrap_or(p);
    let p = PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\"));
    let disks = sysinfo::Disks::new_with_refreshed_list();
    disks
        .list()
        .iter()
        .filter(|d| p.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| d.available_space())
}

// ---- downloads --------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DlTask {
    pub id: String,
    pub repo: String,
    pub revision: String,
    pub file: String,
    pub dest: String,
    pub size: u64,
    pub sha256: Option<String>,
    pub downloaded: u64,
    /// queued, running, paused, verifying, done, failed, cancelled
    pub state: String,
    pub error: Option<String>,
    pub verified: bool,
    /// Measured over the last few seconds; 0 when not running.
    pub speed_bps: f64,
    pub eta_s: Option<f64>,
    pub created_at: String,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct DlConfig {
    pub max_parallel: u32,
    /// Bytes per second over all downloads; 0 = no limit.
    pub limit_bps: u64,
    /// Parallel connections per large file (1 = one stream). Files smaller
    /// than [`SEGMENT_MIN`] always use one stream.
    pub segments: u32,
}

impl Default for DlConfig {
    fn default() -> Self {
        Self { max_parallel: 2, limit_bps: 0, segments: 4 }
    }
}

/// Files at least this large are split into ranges downloaded in parallel.
pub const SEGMENT_MIN: u64 = 32 * MIB;
/// At most this many connections per file.
pub const MAX_SEGMENTS: u32 = 16;

/// Progress of a segmented download, kept next to the partial file as
/// `<dest>.part.segs` so a pause, crash or restart resumes every range.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct SegState {
    size: u64,
    segs: Vec<Seg>,
}

/// Bytes `[start, end)` of the file; `done` bytes from `start` are on disk.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
struct Seg {
    start: u64,
    end: u64,
    done: u64,
}

fn split_ranges(size: u64, n: u32) -> Vec<Seg> {
    let n = (n.clamp(1, MAX_SEGMENTS) as u64).min(size.max(1));
    let step = size.div_ceil(n);
    (0..n)
        .map(|i| Seg { start: i * step, end: ((i + 1) * step).min(size), done: 0 })
        .filter(|s| s.end > s.start)
        .collect()
}

fn segs_path(dest: &str) -> PathBuf {
    PathBuf::from(format!("{dest}.part.segs"))
}

fn read_segs(dest: &str, size: u64) -> Option<SegState> {
    let st: SegState = serde_json::from_str(&std::fs::read_to_string(segs_path(dest)).ok()?).ok()?;
    let ok = st.size == size
        && !st.segs.is_empty()
        && st.segs.first().map(|s| s.start) == Some(0)
        && st.segs.last().map(|s| s.end) == Some(size)
        && st.segs.windows(2).all(|w| w[0].end == w[1].start)
        && st.segs.iter().all(|s| s.done <= s.end - s.start);
    ok.then_some(st)
}

fn write_segs(dest: &str, st: &SegState) {
    let p = segs_path(dest);
    let tmp = p.with_extension("segs.tmp");
    if std::fs::write(&tmp, serde_json::to_string(st).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, &p);
    }
}

/// Bytes of `dest` already downloaded: from the segment record when the
/// download is segmented (the partial file is allocated at full size), else
/// the length of `<dest>.part`.
pub fn partial_bytes(dest: &str, size: u64) -> u64 {
    if let Some(st) = read_segs(dest, size) {
        return st.segs.iter().map(|s| s.done).sum();
    }
    std::fs::metadata(format!("{dest}.part")).map(|m| m.len()).unwrap_or(0).min(size)
}

/// True while another process holds the download lock of `dest`.
pub fn locked_elsewhere(dest: &str) -> bool {
    let p = format!("{dest}.part.lock");
    let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open(&p) else { return false };
    let busy = matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock));
    busy
}

/// Where downloads go: the `download_dir` setting, else `<data>/models`.
/// The desktop app and the CLI use the same setting.
pub fn download_root(db: &Db) -> PathBuf {
    db.get_setting("download_dir")
        .ok()
        .flatten()
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::paths::data_dir().join("models"))
}

/// Makes a finished download show up in the model library: registers the
/// download folder once, then indexes the repository folder.
pub fn index_download(db: &Db, t: &DlTask) {
    let root = download_root(db);
    let dirs = db.model_dirs().unwrap_or_default();
    if !dirs.iter().any(|d| root.starts_with(d)) {
        let _ = db.add_model_dir(&root.to_string_lossy());
    }
    if let Some(dir) = Path::new(&t.dest).parent() {
        let _ = crate::models::refresh_folder(db, dir);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Skipped {
    pub file: String,
    /// already_queued, already_downloaded, already_in_library
    pub reason: String,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnqueueReport {
    pub added: Vec<String>,
    pub skipped: Vec<Skipped>,
}


/// The download queue as stored in the database, read-only (no state is
/// changed). Used by `runllama status` and the desktop app at start.
pub fn stored_tasks(db: &Db) -> Vec<DlTask> {
    let _ = db.c().execute_batch(SCHEMA);
    {
            let c = db.c();
            let mut st = match c.prepare(
                "SELECT id, repo, revision, file, dest, size, sha256, downloaded, state, error, verified, created_at, finished_at FROM hub_downloads ORDER BY created_at",
            ) {
                Ok(s) => s,
                Err(_) => return Vec::new(),
            };
            let rows = st.query_map([], |r| {
                Ok(DlTask {
                    id: r.get(0)?,
                    repo: r.get(1)?,
                    revision: r.get(2)?,
                    file: r.get(3)?,
                    dest: r.get(4)?,
                    size: r.get::<_, i64>(5)? as u64,
                    sha256: r.get(6)?,
                    downloaded: r.get::<_, i64>(7)? as u64,
                    state: r.get(8)?,
                    error: r.get(9)?,
                    verified: r.get(10)?,
                    created_at: r.get(11)?,
                    finished_at: r.get(12)?,
                    speed_bps: 0.0,
                    eta_s: None,
                })
            });
            rows.map(|r| r.filter_map(|x| x.ok()).collect()).unwrap_or_default()
        }
}

type Sink = Arc<dyn Fn(Vec<DlTask>) + Send + Sync>;
type DoneHook = Arc<dyn Fn(&DlTask) + Send + Sync>;

struct Bucket {
    tokens: f64,
    last: Instant,
}

struct DlInner {
    db: Arc<Db>,
    http: reqwest::Client,
    tasks: Mutex<Vec<DlTask>>,
    cancels: Mutex<HashMap<String, Arc<Notify>>>,
    cfg: Mutex<DlConfig>,
    bucket: Mutex<Bucket>,
    token: Mutex<Option<String>>,
    sink: Mutex<Option<Sink>>,
    on_done: Mutex<Option<DoneHook>>,
    last_emit: Mutex<Instant>,
}

#[derive(Clone)]
pub struct Downloader {
    inner: Arc<DlInner>,
}

fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

impl DlInner {
    fn save(&self, t: &DlTask) {
        let c = self.db.c();
        let _ = c.execute(
            "INSERT INTO hub_downloads (id, repo, revision, file, dest, size, sha256, downloaded, state, error, verified, created_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(id) DO UPDATE SET downloaded = ?8, state = ?9, error = ?10, verified = ?11, finished_at = ?13",
            rusqlite::params![t.id, t.repo, t.revision, t.file, t.dest, t.size as i64, t.sha256, t.downloaded as i64, t.state, t.error, t.verified, t.created_at, t.finished_at],
        );
    }

    fn update(&self, id: &str, persist: bool, f: impl FnOnce(&mut DlTask)) -> Option<DlTask> {
        let t = {
            let mut tasks = self.tasks.lock().unwrap();
            let t = tasks.iter_mut().find(|t| t.id == id)?;
            f(t);
            t.clone()
        };
        if persist {
            self.save(&t);
        }
        Some(t)
    }

    fn emit(&self, force: bool) {
        {
            let mut last = self.last_emit.lock().unwrap();
            if !force && last.elapsed() < Duration::from_millis(300) {
                return;
            }
            *last = Instant::now();
        }
        let sink = self.sink.lock().unwrap().clone();
        if let Some(s) = sink {
            s(self.tasks.lock().unwrap().clone());
        }
    }

    /// Waits until `n` bytes may pass the user's speed limit.
    async fn throttle(&self, n: usize) {
        let limit = self.cfg.lock().unwrap().limit_bps;
        if limit == 0 {
            return;
        }
        let wait = {
            let mut b = self.bucket.lock().unwrap();
            let rate = limit as f64;
            // Small burst allowance so the limit holds over any short window,
            // including right after a start or resume.
            let burst = (rate / 8.0).max(64.0 * 1024.0);
            b.tokens = (b.tokens + b.last.elapsed().as_secs_f64() * rate).min(burst);
            b.last = Instant::now();
            b.tokens -= n as f64;
            if b.tokens < 0.0 { -b.tokens / rate } else { 0.0 }
        };
        if wait > 0.0 {
            tokio::time::sleep(Duration::from_secs_f64(wait)).await;
        }
    }
}

enum Stop {
    Cancelled,
    Failed(String),
    /// Worth another attempt from where the file stands.
    Retry(String),
}

impl Downloader {
    /// Loads the queue from the database. Downloads that were running when
    /// RunLlama closed come back paused, so nothing starts on its own.
    pub fn new(db: Arc<Db>, http: reqwest::Client) -> Self {
        let _ = db.c().execute_batch(SCHEMA);
        let mut tasks = stored_tasks(&db);
        let mut changed = Vec::new();
        for t in &mut tasks {
            // Another RunLlama process (desktop app or CLI) is downloading
            // this file right now: show it as paused here, but leave its
            // database row to that process.
            let elsewhere = matches!(t.state.as_str(), "running" | "queued" | "verifying") && locked_elsewhere(&t.dest);
            if matches!(t.state.as_str(), "running" | "queued" | "verifying") {
                t.state = "paused".into();
            }
            if matches!(t.state.as_str(), "paused" | "failed") {
                // The partial file is the truth after a restart.
                t.downloaded = partial_bytes(&t.dest, t.size);
            }
            if !elsewhere {
                changed.push(t.clone());
            }
        }
        let me = Self::empty(db, http);
        for t in &changed {
            me.inner.save(t);
        }
        *me.inner.tasks.lock().unwrap() = tasks;
        if let Ok(Some(c)) = me.inner.db.get_setting("hub_download_config") {
            if let Ok(cfg) = serde_json::from_str(&c) {
                *me.inner.cfg.lock().unwrap() = cfg;
            }
        }
        me
    }

    fn empty(db: Arc<Db>, http: reqwest::Client) -> Self {
        Self {
            inner: Arc::new(DlInner {
                db,
                http,
                tasks: Mutex::new(Vec::new()),
                cancels: Mutex::new(HashMap::new()),
                cfg: Mutex::new(DlConfig::default()),
                bucket: Mutex::new(Bucket { tokens: 0.0, last: Instant::now() }),
                token: Mutex::new(None),
                sink: Mutex::new(None),
                on_done: Mutex::new(None),
                last_emit: Mutex::new(Instant::now()),
            }),
        }
    }

    /// Progress callback (throttled to ~3 per second while bytes flow).
    pub fn set_sink(&self, f: impl Fn(Vec<DlTask>) + Send + Sync + 'static) {
        *self.inner.sink.lock().unwrap() = Some(Arc::new(f));
    }

    /// Called once per file after it was verified and renamed into place.
    pub fn set_on_done(&self, f: impl Fn(&DlTask) + Send + Sync + 'static) {
        *self.inner.on_done.lock().unwrap() = Some(Arc::new(f));
    }

    /// Access token for gated repositories; kept in memory only.
    pub fn set_token(&self, token: Option<String>) {
        *self.inner.token.lock().unwrap() = token.filter(|t| !t.trim().is_empty());
    }

    pub fn token(&self) -> Option<String> {
        self.inner.token.lock().unwrap().clone()
    }

    pub fn config(&self) -> DlConfig {
        *self.inner.cfg.lock().unwrap()
    }

    pub fn set_config(&self, mut cfg: DlConfig) {
        cfg.max_parallel = cfg.max_parallel.clamp(1, 6);
        cfg.segments = cfg.segments.clamp(1, MAX_SEGMENTS);
        *self.inner.cfg.lock().unwrap() = cfg;
        let _ = self.inner.db.set_setting("hub_download_config", &serde_json::to_string(&cfg).unwrap_or_default());
        self.schedule();
    }

    /// Changes the settings for this process only (not saved), e.g. a
    /// command-line `--segments`.
    pub fn set_session_config(&self, mut cfg: DlConfig) {
        cfg.max_parallel = cfg.max_parallel.clamp(1, 6);
        cfg.segments = cfg.segments.clamp(1, MAX_SEGMENTS);
        *self.inner.cfg.lock().unwrap() = cfg;
    }

    pub fn list(&self) -> Vec<DlTask> {
        self.inner.tasks.lock().unwrap().clone()
    }

    /// Queues `files` of `repo` into `<root>/<owner>__<name>/`. Files that are
    /// already queued, already on disk with the right size, or already in the
    /// model library (same name and size) are skipped unless `force`.
    pub fn enqueue(
        &self,
        repo: &str,
        revision: &str,
        files: &[RepoFile],
        root: &Path,
        library: &[(String, u64)],
        force: bool,
    ) -> Result<EnqueueReport> {
        if !valid_revision(revision) {
            return Err(Error::Invalid("invalid revision".into()));
        }
        let folder = repo_folder(root, repo).ok_or_else(|| Error::Invalid("invalid repository id".into()))?;
        let mut report = EnqueueReport { added: Vec::new(), skipped: Vec::new() };
        let mut new_tasks = Vec::new();
        {
            let tasks = self.inner.tasks.lock().unwrap();
            for f in files {
                let rel = safe_rel_path(&f.path).ok_or_else(|| Error::Invalid(format!("unsafe file path: {}", f.path)))?;
                let dest = folder.join(&rel);
                let dest_s = dest.to_string_lossy().into_owned();
                let name = rel.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                if tasks.iter().any(|t| t.dest == dest_s && matches!(t.state.as_str(), "queued" | "running" | "paused" | "verifying")) {
                    report.skipped.push(Skipped { file: f.path.clone(), reason: "already_queued".into(), path: Some(dest_s) });
                    continue;
                }
                if !force {
                    if std::fs::metadata(&dest).map(|m| m.len() == f.size).unwrap_or(false) {
                        report.skipped.push(Skipped { file: f.path.clone(), reason: "already_downloaded".into(), path: Some(dest_s) });
                        continue;
                    }
                    if let Some((p, _)) = library.iter().find(|(p, s)| {
                        *s == f.size && Path::new(p).file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case(&name)).unwrap_or(false)
                    }) {
                        report.skipped.push(Skipped { file: f.path.clone(), reason: "already_in_library".into(), path: Some(p.clone()) });
                        continue;
                    }
                }
                new_tasks.push(DlTask {
                    id: uuid::Uuid::new_v4().to_string(),
                    repo: repo.to_string(),
                    revision: revision.to_string(),
                    file: f.path.clone(),
                    dest: dest_s,
                    size: f.size,
                    sha256: f.sha256.clone(),
                    downloaded: 0,
                    state: "queued".into(),
                    error: None,
                    verified: false,
                    speed_bps: 0.0,
                    eta_s: None,
                    created_at: now(),
                    finished_at: None,
                });
            }
            // Space for these plus what other unfinished downloads still need.
            let pending: u64 = tasks
                .iter()
                .filter(|t| matches!(t.state.as_str(), "queued" | "running" | "paused" | "verifying"))
                .map(|t| t.size.saturating_sub(t.downloaded))
                .sum();
            let need: u64 = new_tasks
                .iter()
                .map(|t| t.size.saturating_sub(partial_bytes(&t.dest, t.size)))
                .sum::<u64>()
                + pending;
            if !new_tasks.is_empty() {
                if let Some(free) = available_space(&folder) {
                    if need + DISK_RESERVE > free {
                        return Err(Error::Invalid(format!("insufficient_space:{need}:{free}")));
                    }
                }
            }
        }
        for t in &new_tasks {
            self.inner.save(t);
            report.added.push(t.id.clone());
        }
        self.inner.tasks.lock().unwrap().extend(new_tasks);
        self.schedule();
        self.inner.emit(true);
        Ok(report)
    }

    pub fn pause(&self, id: &str) {
        let cancel = self.inner.cancels.lock().unwrap().remove(id);
        self.inner.update(id, true, |t| {
            if matches!(t.state.as_str(), "queued" | "running") {
                t.state = "paused".into();
                t.speed_bps = 0.0;
                t.eta_s = None;
            }
        });
        if let Some(c) = cancel {
            c.notify_one();
        }
        self.schedule();
        self.inner.emit(true);
    }

    pub fn resume(&self, id: &str) {
        self.inner.update(id, true, |t| {
            if matches!(t.state.as_str(), "paused" | "failed") {
                t.state = "queued".into();
                t.error = None;
            }
        });
        self.schedule();
        self.inner.emit(true);
    }

    /// Stops the download and deletes its partial file.
    pub fn cancel(&self, id: &str) {
        let cancel = self.inner.cancels.lock().unwrap().remove(id);
        let t = self.inner.update(id, true, |t| {
            if !matches!(t.state.as_str(), "done") {
                t.state = "cancelled".into();
                t.speed_bps = 0.0;
                t.eta_s = None;
            }
        });
        if let Some(c) = cancel {
            c.notify_one();
        }
        if let Some(t) = t.filter(|t| t.state == "cancelled") {
            let part = PathBuf::from(format!("{}.part", t.dest));
            let segs = segs_path(&t.dest);
            let lock = PathBuf::from(format!("{}.part.lock", t.dest));
            // A running worker may still hold the file for a moment.
            std::thread::spawn(move || {
                for _ in 0..20 {
                    if std::fs::remove_file(&part).is_ok() || !part.exists() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
                let _ = std::fs::remove_file(&segs);
                let _ = std::fs::remove_file(&lock);
            });
        }
        self.schedule();
        self.inner.emit(true);
    }

    /// Removes a finished, failed or cancelled entry from the list (the downloaded file stays).
    pub fn remove(&self, id: &str) -> bool {
        let mut tasks = self.inner.tasks.lock().unwrap();
        let Some(i) = tasks.iter().position(|t| t.id == id && matches!(t.state.as_str(), "done" | "failed" | "cancelled")) else {
            return false;
        };
        tasks.remove(i);
        drop(tasks);
        let _ = self.inner.db.c().execute("DELETE FROM hub_downloads WHERE id = ?1", [id]);
        self.inner.emit(true);
        true
    }

    /// Starts queued downloads up to the parallel limit.
    pub fn schedule(&self) {
        let max = self.inner.cfg.lock().unwrap().max_parallel as usize;
        let start: Vec<String> = {
            let tasks = self.inner.tasks.lock().unwrap();
            let running = tasks.iter().filter(|t| matches!(t.state.as_str(), "running" | "verifying")).count();
            tasks.iter().filter(|t| t.state == "queued").take(max.saturating_sub(running)).map(|t| t.id.clone()).collect()
        };
        for id in start {
            let cancel = Arc::new(Notify::new());
            self.inner.cancels.lock().unwrap().insert(id.clone(), cancel.clone());
            self.inner.update(&id, true, |t| t.state = "running".into());
            let me = self.clone();
            tokio::spawn(async move { me.run(id, cancel).await });
        }
    }

    async fn run(self, id: String, cancel: Arc<Notify>) {
        let mut attempt = 0u32;
        let outcome = loop {
            match self.download_once(&id, &cancel).await {
                Ok(()) => break Ok(()),
                Err(Stop::Cancelled) => break Err(None),
                Err(Stop::Failed(m)) => break Err(Some(m)),
                Err(Stop::Retry(m)) => {
                    attempt += 1;
                    if attempt >= 5 {
                        break Err(Some(m));
                    }
                    self.inner.update(&id, false, |t| t.error = Some(format!("retrying ({attempt}/5): {m}")));
                    self.inner.emit(true);
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(2u64.pow(attempt))) => {}
                        _ = cancel.notified() => break Err(None),
                    }
                }
            }
        };
        self.inner.cancels.lock().unwrap().remove(&id);
        match outcome {
            Ok(()) => {
                let t = self.inner.update(&id, true, |t| {
                    t.state = "done".into();
                    t.error = None;
                    t.speed_bps = 0.0;
                    t.eta_s = None;
                    t.finished_at = Some(now());
                });
                let hook = self.inner.on_done.lock().unwrap().clone();
                if let (Some(h), Some(t)) = (hook, t) {
                    h(&t);
                }
            }
            Err(Some(m)) => {
                self.inner.update(&id, true, |t| {
                    t.state = "failed".into();
                    t.error = Some(m);
                    t.speed_bps = 0.0;
                    t.eta_s = None;
                });
            }
            // Paused or cancelled: the state was already set by pause()/cancel().
            Err(None) => {}
        }
        self.schedule();
        self.inner.emit(true);
    }

    /// One attempt. Holds `<dest>.part.lock` for its whole duration, so two
    /// RunLlama processes never write the same partial file.
    async fn download_once(&self, id: &str, cancel: &Arc<Notify>) -> std::result::Result<(), Stop> {
        let t = self.inner.tasks.lock().unwrap().iter().find(|t| t.id == id).cloned().ok_or(Stop::Cancelled)?;
        if let Some(dir) = Path::new(&t.dest).parent() {
            tokio::fs::create_dir_all(dir).await.map_err(|e| Stop::Failed(format!("cannot create folder: {e}")))?;
        }
        let lock_path = PathBuf::from(format!("{}.part.lock", t.dest));
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&lock_path)
            .map_err(|e| Stop::Failed(format!("cannot open {}: {e}", lock_path.display())))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(Stop::Failed("in_use: another RunLlama process is downloading this file".into()))
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(Stop::Failed(format!("cannot lock {}: {e}", lock_path.display()))),
        }
        let res = self.download_locked(id, &t, cancel).await;
        drop(lock);
        if res.is_ok() {
            let _ = std::fs::remove_file(&lock_path);
        }
        res
    }

    async fn download_locked(&self, id: &str, t: &DlTask, cancel: &Arc<Notify>) -> std::result::Result<(), Stop> {
        let dest = PathBuf::from(&t.dest);
        let part = PathBuf::from(format!("{}.part", t.dest));
        let part_len = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
        let segments = self.config().segments;
        if segs_path(&t.dest).exists() || (part_len == 0 && segments > 1 && t.size >= SEGMENT_MIN) {
            return self.download_segmented(id, t, segments, cancel).await;
        }
        let mut have = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
        if have > t.size {
            have = 0;
        }
        // Resume: hash what is already on disk (one sequential read).
        let mut hasher = Sha256::new();
        if have > 0 {
            self.inner.update(id, false, |x| x.state = "verifying".into());
            self.inner.emit(true);
            let p = part.clone();
            let (h, n) = tokio::task::spawn_blocking(move || -> std::io::Result<(Sha256, u64)> {
                use std::io::Read;
                let mut f = std::fs::File::open(&p)?;
                let mut h = Sha256::new();
                let mut buf = vec![0u8; 4 * MIB as usize];
                let mut total = 0u64;
                while total < have {
                    let want = ((have - total) as usize).min(buf.len());
                    let n = f.read(&mut buf[..want])?;
                    if n == 0 {
                        break;
                    }
                    h.update(&buf[..n]);
                    total += n as u64;
                }
                Ok((h, total))
            })
            .await
            .map_err(|e| Stop::Failed(e.to_string()))?
            .map_err(|e| Stop::Failed(format!("cannot read partial file: {e}")))?;
            hasher = h;
            have = n;
            self.inner.update(id, false, |x| {
                x.state = "running".into();
                x.downloaded = have;
            });
        }
        if self.inner.tasks.lock().unwrap().iter().find(|x| x.id == id).map(|x| x.state != "running").unwrap_or(true) {
            return Err(Stop::Cancelled);
        }

        let mut req = get(&self.inner.http, &format!("{HUB}/{}/resolve/{}/{}", t.repo, t.revision, encode_path(&t.file)), self.token().as_deref());
        if have > 0 && have < t.size {
            req = req.header("Range", format!("bytes={have}-"));
        }
        let resp = if have == t.size && t.size > 0 {
            None
        } else {
            Some(tokio::select! {
                r = req.send() => r.map_err(|e| Stop::Retry(e.to_string()))?,
                _ = cancel.notified() => return Err(Stop::Cancelled),
            })
        };
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&part)
            .await
            .map_err(|e| Stop::Failed(format!("cannot open {}: {e}", part.display())))?;
        if let Some(resp) = resp {
            let status = resp.status().as_u16();
            match status {
                206 => {}
                200 => {
                    // The server ignored the range: start over.
                    have = 0;
                    hasher = Sha256::new();
                }
                401 | 403 => return Err(Stop::Failed("hub_auth".into())),
                404 => return Err(Stop::Failed("hub_not_found".into())),
                416 => {
                    let _ = file.set_len(0).await;
                    return Err(Stop::Retry("range not satisfiable; restarting".into()));
                }
                429 | 500..=599 => return Err(Stop::Retry(format!("HTTP {status}"))),
                _ => return Err(Stop::Failed(format!("HTTP {status}"))),
            }
            file.set_len(have).await.map_err(|e| Stop::Failed(e.to_string()))?;
            use tokio::io::AsyncSeekExt;
            file.seek(std::io::SeekFrom::Start(have)).await.map_err(|e| Stop::Failed(e.to_string()))?;
            let mut out = tokio::io::BufWriter::with_capacity(MIB as usize, file);
            let mut stream = resp.bytes_stream();
            let mut window: (Instant, u64) = (Instant::now(), have);
            let mut speed = 0.0f64;
            loop {
                let chunk = tokio::select! {
                    c = stream.next() => c,
                    _ = cancel.notified() => {
                        let _ = out.flush().await;
                        return Err(Stop::Cancelled);
                    }
                };
                let Some(chunk) = chunk else { break };
                let chunk = chunk.map_err(|e| Stop::Retry(e.to_string()))?;
                if have + chunk.len() as u64 > t.size {
                    return Err(Stop::Failed("server sent more data than the published size".into()));
                }
                self.inner.throttle(chunk.len()).await;
                out.write_all(&chunk).await.map_err(|e| Stop::Failed(format!("write failed (disk full?): {e}")))?;
                hasher.update(&chunk);
                have += chunk.len() as u64;
                let dt = window.0.elapsed().as_secs_f64();
                if dt >= 1.0 {
                    let inst = (have - window.1) as f64 / dt;
                    speed = if speed == 0.0 { inst } else { speed * 0.6 + inst * 0.4 };
                    window = (Instant::now(), have);
                }
                let (h, sp) = (have, speed);
                self.inner.update(id, false, |x| {
                    x.downloaded = h;
                    x.speed_bps = sp;
                    x.eta_s = (sp > 0.0).then(|| (x.size - h) as f64 / sp);
                    x.error = None;
                });
                self.inner.emit(false);
            }
            out.flush().await.map_err(|e| Stop::Failed(e.to_string()))?;
            let file = out.into_inner();
            file.sync_all().await.map_err(|e| Stop::Failed(e.to_string()))?;
        } else {
            drop(file);
        }
        self.inner.update(id, true, |x| x.downloaded = have);
        if have != t.size {
            return Err(Stop::Retry(format!("connection ended at {have} of {} bytes", t.size)));
        }
        self.inner.update(id, false, |x| {
            x.state = "verifying".into();
            x.speed_bps = 0.0;
            x.eta_s = None;
        });
        self.inner.emit(true);
        let digest = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>();
        let verified = match &t.sha256 {
            Some(expected) if *expected != digest => {
                let _ = tokio::fs::remove_file(&part).await;
                return Err(Stop::Failed(format!("sha256_mismatch: expected {expected}, got {digest}")));
            }
            Some(_) => true,
            None => false,
        };
        tokio::fs::rename(&part, &dest).await.map_err(|e| Stop::Failed(format!("cannot move into place: {e}")))?;
        self.inner.update(id, true, |x| x.verified = verified);
        Ok(())
    }

    /// Downloads `t` over several connections, each fetching its own byte
    /// range into the pre-allocated partial file. Progress per range is kept
    /// in `<dest>.part.segs`, so pause, crash and restart resume every range.
    /// The SHA-256 is computed over the finished file before it is renamed.
    async fn download_segmented(&self, id: &str, t: &DlTask, n: u32, cancel: &Arc<Notify>) -> std::result::Result<(), Stop> {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        let dest = PathBuf::from(&t.dest);
        let part = PathBuf::from(format!("{}.part", t.dest));
        let part_len = tokio::fs::metadata(&part).await.map(|m| m.len()).unwrap_or(0);
        let mut st = match read_segs(&t.dest, t.size) {
            Some(s) if part_len == t.size => s,
            _ => {
                let f = tokio::fs::OpenOptions::new()
                    .create(true)
                    .write(true)
                    .truncate(true)
                    .open(&part)
                    .await
                    .map_err(|e| Stop::Failed(format!("cannot open {}: {e}", part.display())))?;
                f.set_len(t.size).await.map_err(|e| Stop::Failed(format!("cannot allocate {} bytes (disk full?): {e}", t.size)))?;
                drop(f);
                let s = SegState { size: t.size, segs: split_ranges(t.size, n) };
                write_segs(&t.dest, &s);
                s
            }
        };
        let base: u64 = st.segs.iter().map(|s| s.done).sum();
        self.inner.update(id, true, |x| {
            x.state = "running".into();
            x.downloaded = base;
        });
        if self.inner.tasks.lock().unwrap().iter().find(|x| x.id == id).map(|x| x.state != "running").unwrap_or(true) {
            return Err(Stop::Cancelled);
        }

        let url = format!("{HUB}/{}/resolve/{}/{}", t.repo, t.revision, encode_path(&t.file));
        let written: Arc<Vec<AtomicU64>> = Arc::new(st.segs.iter().map(|s| AtomicU64::new(s.done)).collect());
        let flushed: Arc<Vec<AtomicU64>> = Arc::new(st.segs.iter().map(|s| AtomicU64::new(s.done)).collect());
        let stop = Arc::new(AtomicBool::new(false));
        let stop_n = Arc::new(Notify::new());
        let mut set = tokio::task::JoinSet::new();
        for (i, seg) in st.segs.iter().copied().enumerate() {
            if seg.done >= seg.end - seg.start {
                continue;
            }
            let job = SegJob {
                inner: self.inner.clone(),
                url: url.clone(),
                token: self.token(),
                part: part.clone(),
                seg,
                idx: i,
                written: written.clone(),
                flushed: flushed.clone(),
                stop: stop.clone(),
                stop_n: stop_n.clone(),
            };
            set.spawn(job.run());
        }

        let persist = |st: &mut SegState| {
            for (i, s) in st.segs.iter_mut().enumerate() {
                s.done = flushed[i].load(Ordering::Relaxed);
            }
            write_segs(&t.dest, st);
        };
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        let mut window: (Instant, u64) = (Instant::now(), base);
        let mut speed = 0.0f64;
        let mut last_persist = Instant::now();
        let mut result: std::result::Result<(), Stop> = Ok(());
        loop {
            tokio::select! {
                r = set.join_next() => match r {
                    None => break,
                    Some(Ok(Ok(()))) => {}
                    Some(Ok(Err(e))) => { result = Err(e); break; }
                    Some(Err(e)) => { result = Err(Stop::Retry(format!("download task ended: {e}"))); break; }
                },
                _ = cancel.notified() => { result = Err(Stop::Cancelled); break; }
                _ = tick.tick() => {
                    let have: u64 = written.iter().map(|w| w.load(Ordering::Relaxed)).sum();
                    let dt = window.0.elapsed().as_secs_f64();
                    if dt >= 1.0 {
                        let inst = have.saturating_sub(window.1) as f64 / dt;
                        speed = if speed == 0.0 { inst } else { speed * 0.6 + inst * 0.4 };
                        window = (Instant::now(), have);
                    }
                    let sp = speed;
                    self.inner.update(id, false, |x| {
                        x.downloaded = have;
                        x.speed_bps = sp;
                        x.eta_s = (sp > 0.0).then(|| x.size.saturating_sub(have) as f64 / sp);
                        x.error = None;
                    });
                    self.inner.emit(false);
                    if last_persist.elapsed() >= Duration::from_secs(2) {
                        persist(&mut st);
                        last_persist = Instant::now();
                    }
                }
            }
        }
        if result.is_err() {
            // Let every range flush what it has, then record it.
            stop.store(true, Ordering::SeqCst);
            stop_n.notify_waiters();
            let drain = async { while set.join_next().await.is_some() {} };
            if tokio::time::timeout(Duration::from_secs(10), drain).await.is_err() {
                set.abort_all();
            }
        }
        persist(&mut st);
        let have: u64 = st.segs.iter().map(|s| s.done).sum();
        self.inner.update(id, true, |x| x.downloaded = have);
        result?;
        if have != t.size {
            return Err(Stop::Retry(format!("connections ended at {have} of {} bytes", t.size)));
        }

        self.inner.update(id, false, |x| {
            x.state = "verifying".into();
            x.speed_bps = 0.0;
            x.eta_s = None;
        });
        self.inner.emit(true);
        let p = part.clone();
        let digest = tokio::task::spawn_blocking(move || -> std::io::Result<String> {
            use std::io::Read;
            let mut f = std::fs::File::open(&p)?;
            let mut h = Sha256::new();
            let mut buf = vec![0u8; 4 * MIB as usize];
            loop {
                let n = f.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                h.update(&buf[..n]);
            }
            Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
        })
        .await
        .map_err(|e| Stop::Failed(e.to_string()))?
        .map_err(|e| Stop::Failed(format!("cannot read partial file: {e}")))?;
        let verified = match &t.sha256 {
            Some(expected) if *expected != digest => {
                let _ = tokio::fs::remove_file(&part).await;
                let _ = tokio::fs::remove_file(segs_path(&t.dest)).await;
                return Err(Stop::Failed(format!("sha256_mismatch: expected {expected}, got {digest}")));
            }
            Some(_) => true,
            None => false,
        };
        tokio::fs::rename(&part, &dest).await.map_err(|e| Stop::Failed(format!("cannot move into place: {e}")))?;
        let _ = tokio::fs::remove_file(segs_path(&t.dest)).await;
        self.inner.update(id, true, |x| x.verified = verified);
        Ok(())
    }
}

/// One byte range of a segmented download.
struct SegJob {
    inner: Arc<DlInner>,
    url: String,
    token: Option<String>,
    part: PathBuf,
    seg: Seg,
    idx: usize,
    /// Bytes of each range written (progress display).
    written: Arc<Vec<std::sync::atomic::AtomicU64>>,
    /// Bytes of each range flushed to the file (what a resume may trust).
    flushed: Arc<Vec<std::sync::atomic::AtomicU64>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    stop_n: Arc<Notify>,
}

impl SegJob {
    async fn run(self) -> std::result::Result<(), Stop> {
        use std::sync::atomic::Ordering;
        use tokio::io::AsyncSeekExt;
        let Seg { start, end, done } = self.seg;
        let mut pos = start + done;
        if pos >= end {
            return Ok(());
        }
        let req = get(&self.inner.http, &self.url, self.token.as_deref()).header("Range", format!("bytes={pos}-{}", end - 1));
        let resp = tokio::select! {
            r = req.send() => r.map_err(|e| Stop::Retry(e.to_string()))?,
            _ = self.stop_n.notified() => return Err(Stop::Cancelled),
        };
        match resp.status().as_u16() {
            206 => {}
            200 => return Err(Stop::Failed("the server does not support ranged downloads; set segments to 1".into())),
            401 | 403 => return Err(Stop::Failed("hub_auth".into())),
            404 => return Err(Stop::Failed("hub_not_found".into())),
            s @ (416 | 429 | 500..=599) => return Err(Stop::Retry(format!("HTTP {s}"))),
            s => return Err(Stop::Failed(format!("HTTP {s}"))),
        }
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .open(&self.part)
            .await
            .map_err(|e| Stop::Failed(format!("cannot open {}: {e}", self.part.display())))?;
        file.seek(std::io::SeekFrom::Start(pos)).await.map_err(|e| Stop::Failed(e.to_string()))?;
        let mut stream = resp.bytes_stream();
        let mut unflushed = 0u64;
        loop {
            if self.stop.load(Ordering::SeqCst) {
                break;
            }
            let chunk = tokio::select! {
                c = stream.next() => c,
                _ = self.stop_n.notified() => break,
            };
            let Some(chunk) = chunk else { break };
            let chunk = match chunk {
                Ok(c) => c,
                Err(e) => {
                    let _ = file.flush().await;
                    self.flushed[self.idx].store(pos - start, Ordering::Relaxed);
                    return Err(Stop::Retry(e.to_string()));
                }
            };
            if pos + chunk.len() as u64 > end {
                return Err(Stop::Failed("server sent more data than the requested range".into()));
            }
            self.inner.throttle(chunk.len()).await;
            file.write_all(&chunk).await.map_err(|e| Stop::Failed(format!("write failed (disk full?): {e}")))?;
            pos += chunk.len() as u64;
            unflushed += chunk.len() as u64;
            self.written[self.idx].store(pos - start, Ordering::Relaxed);
            if unflushed >= 4 * MIB {
                file.flush().await.map_err(|e| Stop::Failed(e.to_string()))?;
                self.flushed[self.idx].store(pos - start, Ordering::Relaxed);
                unflushed = 0;
            }
        }
        file.flush().await.map_err(|e| Stop::Failed(e.to_string()))?;
        file.sync_data().await.map_err(|e| Stop::Failed(e.to_string()))?;
        self.flushed[self.idx].store(pos - start, Ordering::Relaxed);
        if self.stop.load(Ordering::SeqCst) {
            return Err(Stop::Cancelled);
        }
        if pos != end {
            return Err(Stop::Retry(format!("range ended at {pos} of {end}")));
        }
        Ok(())
    }
}


/// Percent-encodes each path segment (keeps `/`).
fn encode_path(p: &str) -> String {
    p.split('/')
        .map(|seg| {
            seg.bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                        (b as char).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_and_path_validation() {
        assert!(valid_repo("unsloth/Qwen3.5-4B-GGUF"));
        assert!(!valid_repo("../x"));
        assert!(!valid_repo("a/b/c"));
        assert!(!valid_repo("a/.."));
        assert!(!valid_repo("a/b c"));
        assert_eq!(safe_rel_path("Q4_K_M/model-00001-of-00002.gguf"), Some(PathBuf::from("Q4_K_M").join("model-00001-of-00002.gguf")));
        for bad in ["../x.gguf", "a/../../x", "/abs", "C:/x", "a\\b", "con.gguf", "a/NUL", "x/", "a//b", "dot.", "a/ b/."] {
            assert_eq!(safe_rel_path(bad), None, "{bad}");
        }
        assert_eq!(repo_folder(Path::new("D:/m"), "a/b"), Some(PathBuf::from("D:/m").join("a__b")));
    }

    #[test]
    fn quant_and_shards() {
        assert_eq!(quant_of("Qwen3.5-4B-Q4_K_M.gguf").as_deref(), Some("Q4_K_M"));
        assert_eq!(quant_of("Qwen3.6-35B-A3B-UD-Q2_K_XL.gguf").as_deref(), Some("UD-Q2_K_XL"));
        assert_eq!(quant_of("x-IQ4_XS.gguf").as_deref(), Some("IQ4_XS"));
        assert_eq!(quant_of("Q8_0/big-Q8_0-00002-of-00003.gguf").as_deref(), Some("Q8_0"));
        assert_eq!(quant_of("model-BF16.gguf").as_deref(), Some("BF16"));
        // "Qwen3" must not be read as a quant.
        assert_eq!(quant_of("Qwen3-mystery.gguf"), None);
        assert_eq!(strip_shard("m-Q8_0-00002-of-00003"), ("m-Q8_0", Some((2, 3))));
        assert_eq!(strip_shard("plain"), ("plain", None));
        assert!(is_mmproj("mmproj-F16.gguf"));
        assert!(!is_mmproj("mmproj-F16.bin"));
    }

    #[test]
    fn options_group_shards_and_projectors() {
        let f = |p: &str, s: u64| repo_file(&serde_json::json!({"type": "file", "path": p, "size": s})).unwrap();
        let files = vec![f("a-Q4_K_M.gguf", 10), f("Q8_0/a-Q8_0-00001-of-00002.gguf", 30), f("Q8_0/a-Q8_0-00002-of-00002.gguf", 20), f("mmproj-F16.gguf", 5), f("README.md", 1)];
        let o = file_options(&files);
        assert_eq!(o.len(), 3);
        assert_eq!(o[0].kind, "mmproj");
        let q8 = o.iter().find(|x| x.quant.as_deref() == Some("Q8_0")).unwrap();
        assert_eq!((q8.files.len(), q8.size, q8.complete), (2, 50, true));
        let incomplete = file_options(&files[1..2]);
        assert!(!incomplete[0].complete);
    }

    #[test]
    fn ranges_cover_the_file_exactly() {
        for (size, n) in [(100u64, 4u32), (101, 4), (3, 8), (SEGMENT_MIN * 3 + 7, 4), (1, 1)] {
            let r = split_ranges(size, n);
            assert_eq!(r.first().unwrap().start, 0);
            assert_eq!(r.last().unwrap().end, size);
            assert!(r.windows(2).all(|w| w[0].end == w[1].start));
            assert!(r.len() as u32 <= n.max(1));
        }
    }

    #[test]
    fn segment_record_survives_and_rejects_bad_layouts() {
        let dir = std::env::temp_dir().join(format!("rl-segs-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("m.gguf").to_string_lossy().into_owned();
        let mut st = SegState { size: 1000, segs: split_ranges(1000, 4) };
        st.segs[0].done = 100;
        st.segs[2].done = 250;
        write_segs(&dest, &st);
        assert_eq!(read_segs(&dest, 1000), Some(st.clone()));
        assert_eq!(partial_bytes(&dest, 1000), 350);
        // A different size (new upstream file) or a broken record is not trusted.
        assert_eq!(read_segs(&dest, 999), None);
        st.segs[1].done = 10_000;
        write_segs(&dest, &st);
        assert_eq!(read_segs(&dest, 1000), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_lock_is_exclusive() {
        let dir = std::env::temp_dir().join(format!("rl-lock-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join("m.gguf").to_string_lossy().into_owned();
        assert!(!locked_elsewhere(&dest));
        let f = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(format!("{dest}.part.lock")).unwrap();
        f.try_lock().unwrap();
        assert!(locked_elsewhere(&dest));
        drop(f);
        assert!(!locked_elsewhere(&dest));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn encode_keeps_slashes() {
        assert_eq!(encode_path("Q4 K/a+b.gguf"), "Q4%20K/a%2Bb.gguf");
    }
}
