//! `vault://`: RunLlama's persistent storage (formerly `ssd://`).
//!
//! Everything RunLlama creates (database with chats, settings, launch
//! profiles, benchmarks and AutoTune results; downloaded models;
//! attachments; projects) lives under one *vault root*. By default that is
//! `%APPDATA%\RunLlama` (macOS `~/Library/Application Support/RunLlama`,
//! Linux `~/.local/share/RunLlama`), outside the install folder, so
//! installing, updating or uninstalling the app never touches it. The user
//! may move the root, for example to a faster SSD.
//!
//! `vault://` means *persistent*, not encrypted: the files are ordinary files.
//!
//! The resolver, the move and the path checks come from the shared
//! [`pikara_vfs`] crate used by every Pikara program:
//!
//! * `vault://<relative path>` names a file inside the root and stays valid
//!   after a move. Resolving refuses `..`, absolute parts, drive prefixes and
//!   any symlink or junction on the way.
//! * `ssd://` is the old name of the same scheme. It is still accepted and
//!   resolves to exactly the same path; stored names are rewritten to
//!   `vault://` once at startup ([`migrate_legacy_uris`]), with a backup and
//!   rollback. Model files and other data are never moved or copied by it.
//! * A move renames within a volume (no copy). Across volumes it copies,
//!   checks every file's size, and only then removes the old copy.

use crate::{Error, Result};
use pikara_vfs::{Roots, Vfs};
use serde::Serialize;
use std::path::{Path, PathBuf};

pub use pikara_vfs::location::{MoveReport, Pointer};
pub use pikara_vfs::safety::dir_size;

/// The scheme RunLlama writes.
pub const SCHEME: &str = "vault://";
/// The scheme RunLlama 0.2.0-alpha and earlier wrote; still accepted.
pub const LEGACY_SCHEME: &str = "ssd://";
/// Settings key recording that stored names were migrated to `vault://`.
pub const URI_MIGRATION_KEY: &str = "storage_uri_scheme";
/// Backup name suffix used by the migration.
pub const MIGRATION_TAG: &str = "pre-vault";

impl From<pikara_vfs::Error> for Error {
    fn from(e: pikara_vfs::Error) -> Self {
        match e {
            pikara_vfs::Error::Io(e) => Error::Io(e),
            pikara_vfs::Error::Invalid(m) => Error::Invalid(m),
        }
    }
}

/// How RunLlama's roots are found (see [`pikara_vfs::ProductSpec`]).
pub fn product() -> pikara_vfs::ProductSpec {
    pikara_vfs::ProductSpec {
        dir_name: "RunLlama".into(),
        vault_env: Some("RUNLLAMA_DATA_DIR".into()),
        vault_base_env: Some("RUNLLAMA_STORAGE_BASE".into()),
    }
}

/// The fixed default location; also where the pointer file lives.
/// `RUNLLAMA_STORAGE_BASE` replaces it (tests of the move itself, which must
/// never run against a real user folder).
pub fn default_root() -> PathBuf {
    product().vault_base()
}

pub fn read_pointer(base: &Path) -> Pointer {
    pikara_vfs::location::read_pointer(base)
}

/// The vault root the pointer names, or `base` itself.
pub fn resolve_root(base: &Path) -> PathBuf {
    pikara_vfs::location::resolve_root(base)
}

/// The resolver for a given vault root, accepting `ssd://` as an alias.
pub fn vfs_for(root: &Path) -> Vfs {
    let spec = product();
    Vfs::new(Roots { res: spec.res_root(), vault: root.to_path_buf(), cache: spec.cache_root(), temp: spec.temp_root() }).with_alias(pikara_vfs::legacy_ssd())
}

/// The resolver for the current vault root.
pub fn vfs() -> Vfs {
    vfs_for(&crate::paths::data_dir())
}

/// Turns `vault://models/a.gguf` (or the old `ssd://models/a.gguf`) into a
/// path under `root`. Refuses anything that could leave the root, and names
/// of the other schemes (`res://`, `cache://`, `temp://`).
pub fn resolve(root: &Path, uri: &str) -> Result<PathBuf> {
    let v = vfs_for(root);
    let parsed = v.parse(uri)?;
    if parsed.scheme != pikara_vfs::Scheme::Vault {
        return Err(Error::Invalid(format!("not a {SCHEME} name: {uri}")));
    }
    Ok(v.resolve(uri)?)
}

/// `vault://` name for a path inside `root`, if it is inside.
pub fn to_uri(root: &Path, path: &Path) -> Option<String> {
    pikara_vfs::to_uri_in(pikara_vfs::Scheme::Vault, root, path)
}

/// `ssd://x` becomes `vault://x`; anything else is returned unchanged.
pub fn canonical_uri(uri: &str) -> String {
    vfs_for(Path::new("")).canonical(uri).into_owned()
}

/// Checks a new vault root before anything is written.
pub fn validate_new_root(new_root: &Path, current: &Path) -> Result<()> {
    Ok(pikara_vfs::location::validate_new_root(new_root, current)?)
}

/// Records a move to `new_root`; it happens at the next start.
pub fn request_move(base: &Path, current: &Path, new_root: &Path) -> Result<()> {
    pikara_vfs::location::validate_new_root(new_root, current)?;
    // Free space is measured where the folder will be (its nearest existing parent).
    let probe = new_root.ancestors().find(|p| p.exists()).unwrap_or(new_root);
    Ok(pikara_vfs::location::request_move(base, current, new_root, crate::hub::available_space(probe))?)
}

/// Cancels a move that has not happened yet.
pub fn cancel_move(base: &Path) -> Result<()> {
    Ok(pikara_vfs::location::cancel_move(base)?)
}

/// Runs a move recorded by [`request_move`]. Call once at startup, before
/// anything opens files in the root. On failure the pointer goes back to the
/// old root, which still has everything.
pub fn apply_pending(base: &Path) -> Option<MoveReport> {
    pikara_vfs::location::apply_pending(base, &crate::db::now())
}

/// Startup for every front end: finish a requested move, open the database,
/// point stored paths at the new root, and migrate stored `ssd://` names to
/// `vault://`. Moves are disabled when `RUNLLAMA_DATA_DIR` overrides the root.
pub fn open_database() -> Result<(crate::db::Db, Option<MoveReport>)> {
    let rep = if std::env::var_os("RUNLLAMA_DATA_DIR").is_none() { apply_pending(&default_root()) } else { None };
    let db = crate::db::Db::open_default()?;
    if let Some(r) = rep.as_ref().filter(|r| r.ok) {
        rebase_paths(&db, &r.from, &r.to)?;
    }
    // A failed migration is rolled back and retried at the next start; ssd://
    // names keep working meanwhile, so it never blocks the app.
    if let Err(e) = migrate_legacy_uris(&db, &crate::paths::data_dir(), &crate::paths::db_path()) {
        eprintln!("RunLlama: could not rewrite ssd:// names to vault:// (kept as they were; they still work): {e}");
    }
    Ok((db, rep))
}

/// Text columns that may hold storage names. User-written text (message
/// content, titles, system prompts) is never rewritten.
const URI_COLUMNS: &[(&str, &str)] = &[
    ("settings", "value"),
    ("launch_profiles", "params_json"),
    ("launch_profiles", "model_path"),
    ("model_dirs", "path"),
    ("models", "path"),
    ("conversations", "model_path"),
    ("messages", "attachments_json"),
    ("messages", "stats_json"),
    ("benchmarks", "model_path"),
    ("benchmarks", "result_json"),
    ("hub_downloads", "dest"),
];

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct UriMigration {
    /// Database values rewritten.
    pub rows: usize,
    /// Config files rewritten, with their backups.
    pub files: Vec<(String, String)>,
    /// Database backup made before the rewrite, if anything needed rewriting.
    pub db_backup: Option<String>,
    /// Already done on an earlier start.
    pub already_done: bool,
}

fn table_has_column(c: &rusqlite::Connection, table: &str, col: &str) -> Result<bool> {
    let mut st = c.prepare("SELECT name FROM pragma_table_info(?1)")?;
    let names: Vec<String> = st.query_map([table], |r| r.get(0))?.collect::<std::result::Result<_, _>>()?;
    Ok(names.iter().any(|n| n == col))
}

/// Config files in the vault root that may hold storage names.
fn config_files(data_dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(data_dir) else { return Vec::new() };
    let mut out: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && !pikara_vfs::safety::is_link(p))
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("json")))
        .collect();
    out.sort();
    out
}

/// Rewrites every stored `ssd://` name to `vault://`, once.
///
/// 1. Config files (`*.json` in the vault root) are backed up and rewritten.
/// 2. If any database value needs rewriting, the database is first copied to
///    `runllama.db.pre-vault.bak` (a consistent `VACUUM INTO` snapshot), then
///    all values are rewritten in one transaction.
/// 3. If anything fails, the transaction is rolled back and the config files
///    are restored from their backups. The old names keep working, and the
///    migration runs again at the next start.
///
/// Only the scheme prefix changes, so every name still points to the same
/// file. No model or other data file is moved, copied or downloaded.
pub fn migrate_legacy_uris(db: &crate::db::Db, data_dir: &Path, db_file: &Path) -> Result<UriMigration> {
    migrate_legacy_uris_inner(db, data_dir, db_file, false)
}

fn migrate_legacy_uris_inner(db: &crate::db::Db, data_dir: &Path, db_file: &Path, fail_in_db: bool) -> Result<UriMigration> {
    let mut rep = UriMigration::default();
    if db.get_setting(URI_MIGRATION_KEY)?.as_deref() == Some("vault") {
        rep.already_done = true;
        return Ok(rep);
    }
    let aliases = [pikara_vfs::legacy_ssd()];
    let files = pikara_vfs::migrate::migrate_text_files(&config_files(data_dir), &aliases, MIGRATION_TAG)?;
    rep.files = files.changed.iter().map(|(f, b)| (f.to_string_lossy().into_owned(), b.to_string_lossy().into_owned())).collect();

    let result = (|| -> Result<usize> {
        let c = db.c();
        // Which values need rewriting (scheme names are case-insensitive).
        let mut todo: Vec<(&str, &str, i64, String)> = Vec::new();
        for (table, col) in URI_COLUMNS {
            if !table_has_column(&c, table, col)? {
                continue;
            }
            let mut st = c.prepare(&format!("SELECT rowid, {col} FROM {table} WHERE instr(lower({col}), 'ssd://') > 0"))?;
            let rows = st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (id, v) = row?;
                if let Some(new) = pikara_vfs::migrate::rewrite_legacy(&v, &aliases) {
                    todo.push((table, col, id, new));
                }
            }
        }
        if !todo.is_empty() {
            let bak = unique_backup(db_file);
            c.execute("VACUUM INTO ?1", [bak.to_string_lossy()])?;
            if std::fs::metadata(&bak).map(|m| m.len()).unwrap_or(0) == 0 {
                return Err(Error::Invalid(format!("database backup {} is empty", bak.display())));
            }
            rep.db_backup = Some(bak.to_string_lossy().into_owned());
        }
        let tx = c.unchecked_transaction()?;
        let mut n = 0;
        for (i, (table, col, id, new)) in todo.iter().enumerate() {
            if fail_in_db && i == todo.len() - 1 {
                return Err(Error::Invalid("simulated failure".into()));
            }
            // OR IGNORE: if the vault:// spelling already exists as a key, the
            // old row stays (both names resolve to the same file).
            n += tx.execute(&format!("UPDATE OR IGNORE {table} SET {col} = ?1 WHERE rowid = ?2"), rusqlite::params![new, id])?;
        }
        tx.execute("INSERT INTO settings (key, value) VALUES (?1, 'vault') ON CONFLICT(key) DO UPDATE SET value = 'vault'", [URI_MIGRATION_KEY])?;
        tx.commit()?;
        Ok(n)
    })();
    match result {
        Ok(n) => {
            rep.rows = n;
            Ok(rep)
        }
        Err(e) => {
            pikara_vfs::migrate::rollback(&files);
            Err(e)
        }
    }
}

fn unique_backup(db_file: &Path) -> PathBuf {
    let name = db_file.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut bak = db_file.with_file_name(format!("{name}.{MIGRATION_TAG}.bak"));
    let mut n = 1;
    while bak.exists() {
        n += 1;
        bak = db_file.with_file_name(format!("{name}.{MIGRATION_TAG}.bak{n}"));
    }
    bak
}

/// After a move, rewrites every stored absolute path that pointed into the
/// old root so it points into the new one. Paths elsewhere are left alone.
/// Returns the number of rows changed.
pub fn rebase_paths(db: &crate::db::Db, from: &str, to: &str) -> Result<usize> {
    let from = from.trim_end_matches(['\\', '/']);
    let to = to.trim_end_matches(['\\', '/']);
    let c = db.c();
    let tx = c.unchecked_transaction()?;
    let mut n = 0;
    // `col` equals the old root, or starts with it followed by a separator.
    let under = |col: &str| {
        format!("(lower({col}) = lower(?1) OR substr(lower({col}), 1, length(?1) + 1) IN (lower(?1) || char(92), lower(?1) || '/'))")
    };
    for (table, col) in [
        ("model_dirs", "path"),
        ("models", "path"),
        ("launch_profiles", "model_path"),
        ("conversations", "model_path"),
        ("benchmarks", "model_path"),
        ("hub_downloads", "dest"),
    ] {
        let exists: i64 = tx.query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1", [table], |r| r.get(0))?;
        if exists == 0 {
            continue;
        }
        n += tx.execute(
            &format!("UPDATE OR IGNORE {table} SET {col} = ?2 || substr({col}, length(?1) + 1) WHERE {}", under(col)),
            rusqlite::params![from, to],
        )?;
    }
    // Launch profiles keep the paths inside their JSON as well.
    let esc = |s: &str| serde_json::to_string(s).unwrap_or_default().trim_matches('"').to_string();
    n += tx.execute(
        "UPDATE launch_profiles SET params_json = replace(params_json, ?1, ?2) WHERE instr(params_json, ?1) > 0",
        rusqlite::params![esc(from), esc(to)],
    )?;
    n += tx.execute(
        &format!("UPDATE settings SET value = ?2 || substr(value, length(?1) + 1) WHERE key = 'download_dir' AND {}", under("value")),
        rusqlite::params![from, to],
    )?;
    tx.commit()?;
    Ok(n)
}

#[derive(Debug, Clone, Serialize)]
pub struct Usage {
    pub root: String,
    /// The scheme names refer to (`vault://`).
    pub scheme: String,
    pub is_default: bool,
    pub free_bytes: Option<u64>,
    /// (category, bytes): `database`, `models`, `attachments`, `other`.
    pub parts: Vec<(String, u64)>,
    pub pending_move_to: Option<String>,
    pub last_move: Option<MoveReport>,
}

pub fn usage(base: &Path, root: &Path) -> Usage {
    let mut parts = vec![("database".to_string(), 0u64), ("models".into(), 0), ("attachments".into(), 0), ("other".into(), 0)];
    if let Ok(rd) = std::fs::read_dir(root) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_lowercase();
            let p = e.path();
            if pikara_vfs::safety::is_link(&p) {
                continue;
            }
            let size = if p.is_dir() { dir_size(&p).0 } else { e.metadata().map(|m| m.len()).unwrap_or(0) };
            let slot = if name.starts_with("runllama.db") {
                0
            } else if name == "models" {
                1
            } else if name == "attachments" {
                2
            } else {
                3
            };
            parts[slot].1 += size;
        }
    }
    let p = read_pointer(base);
    Usage {
        root: root.to_string_lossy().into_owned(),
        scheme: SCHEME.into(),
        is_default: root == base,
        free_bytes: crate::hub::available_space(root),
        parts,
        pending_move_to: p.pending_from.as_ref().and(p.root.clone()),
        last_move: p.last_move,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("runllama-storage-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn vault_and_ssd_resolve_identically() {
        let root = tmp("uri");
        for rel in ["models/a.gguf", "runllama.db", "benchmarks/autotune-20261205-101010.json", "attachments/x/1.png"] {
            let new = resolve(&root, &format!("vault://{rel}")).unwrap();
            let old = resolve(&root, &format!("ssd://{rel}")).unwrap();
            assert_eq!(new, old, "{rel}");
            assert_eq!(new, root.join(rel));
        }
        for bad in ["ssd://../x", "vault://../x", "vault://models/../../x", "vault://C:/Windows", "vault:///etc", "vault://a/b?.gguf", "vault://", "ssd://", "file://x", "vault://a\\..\\..\\x", "vault://con. ", "cache://x", "res://x"] {
            assert!(resolve(&root, bad).is_err(), "{bad} must be refused");
        }
        assert_eq!(to_uri(&root, &root.join("models").join("a.gguf")).as_deref(), Some("vault://models/a.gguf"));
        assert_eq!(to_uri(&root, Path::new("D:/elsewhere/a.gguf")), None);
        assert_eq!(canonical_uri("ssd://models/a.gguf"), "vault://models/a.gguf");
        assert_eq!(canonical_uri("C:\\x"), "C:\\x");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn junctions_are_not_followed_under_either_name() {
        use std::os::windows::process::CommandExt;
        let root = tmp("junction");
        let outside = tmp("junction-outside");
        std::fs::write(outside.join("secret.txt"), b"x").unwrap();
        let link = root.join("models");
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", &link.to_string_lossy(), &outside.to_string_lossy()])
            .creation_flags(0x0800_0000)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        assert!(ok, "mklink /J must work for this test");
        assert!(resolve(&root, "vault://models/secret.txt").is_err());
        assert!(resolve(&root, "ssd://models/secret.txt").is_err());
        assert_eq!(dir_size(&root).0, 0);
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn move_on_same_volume_renames_and_keeps_everything() {
        let base = tmp("base");
        std::fs::write(base.join("runllama.db"), vec![7u8; 1000]).unwrap();
        std::fs::create_dir_all(base.join("models").join("org__m")).unwrap();
        std::fs::write(base.join("models").join("org__m").join("a.gguf"), vec![1u8; 5000]).unwrap();
        let new_root = base.parent().unwrap().join(format!("runllama-storage-{}-moved", std::process::id()));
        let _ = std::fs::remove_dir_all(&new_root);
        request_move(&base, &base, &new_root).unwrap();
        let rep = apply_pending(&base).unwrap();
        assert!(rep.ok, "{rep:?}");
        assert_eq!(rep.method, "rename");
        assert_eq!(resolve_root(&base), new_root);
        // Names written before the move (old or new scheme) still find the file.
        assert_eq!(std::fs::read(resolve(&new_root, "ssd://models/org__m/a.gguf").unwrap()).unwrap().len(), 5000);
        assert_eq!(std::fs::read(resolve(&new_root, "vault://models/org__m/a.gguf").unwrap()).unwrap().len(), 5000);
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&new_root);
    }

    #[test]
    fn stored_paths_follow_the_move() {
        let dir = tmp("rebase");
        let db = crate::db::Db::open(&dir.join("t.db")).unwrap();
        {
            let c = db.c();
            c.execute("INSERT INTO model_dirs (path) VALUES (?1), (?2), (?3)", [r"C:\Old\RunLlama\models", r"D:\AI-Models", r"C:\Old\RunLlama2\x"]).unwrap();
            c.execute(
                "INSERT INTO launch_profiles (model_path, params_json) VALUES (?1, ?2)",
                [r"C:\Old\RunLlama\models\o__m\a.gguf", r#"{"model_path":"C:\\Old\\RunLlama\\models\\o__m\\a.gguf"}"#],
            )
            .unwrap();
            c.execute("INSERT INTO settings (key, value) VALUES ('download_dir', ?1)", [r"C:\Old\RunLlama\models"]).unwrap();
        }
        let n = rebase_paths(&db, r"C:\Old\RunLlama", r"E:\Fast\RL").unwrap();
        assert_eq!(n, 4);
        let c = db.c();
        let dirs: Vec<String> = c.prepare("SELECT path FROM model_dirs ORDER BY path").unwrap().query_map([], |r| r.get(0)).unwrap().map(|x| x.unwrap()).collect();
        assert_eq!(dirs, vec![r"C:\Old\RunLlama2\x", r"D:\AI-Models", r"E:\Fast\RL\models"]);
        drop(c);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A vault as RunLlama 0.2.0-alpha left it: ssd:// names in the
    /// database and a config file, a model, a chat, an AutoTune result.
    fn old_vault(name: &str) -> (PathBuf, crate::db::Db) {
        let dir = tmp(name);
        std::fs::create_dir_all(dir.join("models/org__m")).unwrap();
        std::fs::write(dir.join("models/org__m/m.gguf"), vec![5u8; 8192]).unwrap();
        std::fs::create_dir_all(dir.join("benchmarks")).unwrap();
        std::fs::write(dir.join("benchmarks/autotune-1.json"), br#"{"best":0}"#).unwrap();
        std::fs::write(dir.join("extra.json"), r#"{"last":"ssd://benchmarks/autotune-1.json"}"#).unwrap();
        let db = crate::db::Db::open(&dir.join("runllama.db")).unwrap();
        {
            let c = db.c();
            c.execute("INSERT INTO settings (key, value) VALUES ('autotune_last', ?1)", [r#"{"model_path":"D:\\M\\m.gguf","best":0,"saved_to":"ssd://benchmarks/autotune-1.json"}"#]).unwrap();
            c.execute("INSERT INTO conversations (id, title, created_at, updated_at) VALUES ('c1', 'my ssd://chat title', 't', 't')", []).unwrap();
            c.execute("INSERT INTO messages (id, conv_id, seq, role, content, attachments_json, created_at) VALUES ('m1', 'c1', 0, 'user', 'what is ssd://x?', '[{\"ref\":\"ssd://attachments/a.png\"}]', 't')", []).unwrap();
        }
        (dir, db)
    }

    #[test]
    fn legacy_names_are_migrated_once_with_a_backup() {
        let (dir, db) = old_vault("migrate");
        let model_before = std::fs::metadata(dir.join("models/org__m/m.gguf")).unwrap().modified().unwrap();
        let rep = migrate_legacy_uris(&db, &dir, &dir.join("runllama.db")).unwrap();
        assert_eq!(rep.rows, 2, "{rep:?}");
        assert_eq!(rep.files.len(), 1);
        let bak = PathBuf::from(rep.db_backup.clone().unwrap());
        assert!(bak.exists());
        let at: String = db.get_setting("autotune_last").unwrap().unwrap();
        assert!(at.contains(r#""saved_to":"vault://benchmarks/autotune-1.json""#), "{at}");
        // The result file is the same file under either name.
        let v: serde_json::Value = serde_json::from_str(&at).unwrap();
        assert_eq!(resolve(&dir, v["saved_to"].as_str().unwrap()).unwrap(), resolve(&dir, "ssd://benchmarks/autotune-1.json").unwrap());
        // User-written text is not touched.
        let (title, content, att): (String, String, String) = db.c().query_row("SELECT c.title, m.content, m.attachments_json FROM conversations c JOIN messages m ON m.conv_id = c.id", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
        assert_eq!(title, "my ssd://chat title");
        assert_eq!(content, "what is ssd://x?");
        assert_eq!(att, r#"[{"ref":"vault://attachments/a.png"}]"#);
        assert_eq!(std::fs::read_to_string(dir.join("extra.json")).unwrap(), r#"{"last":"vault://benchmarks/autotune-1.json"}"#);
        // The backup still has the old names.
        let old = crate::db::Db::open(&bak).unwrap();
        assert!(old.get_setting("autotune_last").unwrap().unwrap().contains("ssd://"));
        drop(old);
        // The model was not touched.
        assert_eq!(std::fs::metadata(dir.join("models/org__m/m.gguf")).unwrap().modified().unwrap(), model_before);
        assert_eq!(std::fs::read(dir.join("models/org__m/m.gguf")).unwrap().len(), 8192);
        // Second start: nothing to do, no second backup.
        let again = migrate_legacy_uris(&db, &dir, &dir.join("runllama.db")).unwrap();
        assert!(again.already_done && again.db_backup.is_none());
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_migration_rolls_everything_back() {
        let (dir, db) = old_vault("migrate-fail");
        let err = migrate_legacy_uris_inner(&db, &dir, &dir.join("runllama.db"), true).unwrap_err();
        assert!(err.to_string().contains("simulated"));
        assert!(db.get_setting("autotune_last").unwrap().unwrap().contains("\"saved_to\":\"ssd://"), "database rolled back");
        assert_eq!(db.get_setting(URI_MIGRATION_KEY).unwrap(), None);
        assert_eq!(std::fs::read_to_string(dir.join("extra.json")).unwrap(), r#"{"last":"ssd://benchmarks/autotune-1.json"}"#, "config file restored");
        // ssd:// names keep working meanwhile, and the next start succeeds.
        assert!(resolve(&dir, "ssd://benchmarks/autotune-1.json").unwrap().exists());
        let rep = migrate_legacy_uris(&db, &dir, &dir.join("runllama.db")).unwrap();
        assert_eq!(rep.rows, 2);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_fresh_vault_needs_no_backup() {
        let dir = tmp("fresh");
        let db = crate::db::Db::open(&dir.join("runllama.db")).unwrap();
        let rep = migrate_legacy_uris(&db, &dir, &dir.join("runllama.db")).unwrap();
        assert_eq!((rep.rows, rep.db_backup.clone(), rep.files.len()), (0, None, 0));
        assert_eq!(db.get_setting(URI_MIGRATION_KEY).unwrap().as_deref(), Some("vault"));
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
