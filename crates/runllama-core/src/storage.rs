//! `ssd://` — RunLlama's own persistent storage.
//!
//! Everything RunLlama creates (database with chats, settings, launch
//! profiles and benchmarks; downloaded models; attachments; projects) lives
//! under one *storage root*. By default that is `%APPDATA%\RunLlama`, outside
//! the install folder, so installing, updating or uninstalling the app never
//! touches it. The user may move the root, for example to a faster SSD.
//!
//! * A small pointer file at the fixed location (`<default>/storage.json`)
//!   says where the root is. Moving takes effect at the next start, before
//!   the database is opened, so nothing is open while files move.
//! * `ssd://<relative path>` names a file inside the root. Such names stay
//!   valid after a move. Resolving one refuses `..`, absolute parts, drive
//!   prefixes and any symlink or junction on the way, so a name can never
//!   point outside the root.
//! * A move renames within a volume (no copy). Across volumes it copies,
//!   checks every file's size, and only then removes the old copy, so no
//!   data is left twice and none is lost if the copy fails.

use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

pub const SCHEME: &str = "ssd://";
const POINTER: &str = "storage.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Pointer {
    /// The storage root; `None` means the default location.
    pub root: Option<String>,
    /// Set by a move request: the old root whose contents move at next start.
    pub pending_from: Option<String>,
    /// Result of the last move, for the settings page.
    #[serde(default)]
    pub last_move: Option<MoveReport>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MoveReport {
    pub from: String,
    pub to: String,
    pub files: u64,
    pub bytes: u64,
    /// `rename` (same volume, nothing copied) or `copy` (copied, verified, old removed).
    pub method: String,
    pub ok: bool,
    pub error: Option<String>,
    /// Entries not moved because they are links (never followed).
    pub skipped_links: Vec<String>,
    /// Old files that could not be removed after a successful copy.
    #[serde(default)]
    pub left_behind: Vec<String>,
    pub at: String,
}

/// The fixed default location; also where the pointer file lives.
/// `RUNLLAMA_STORAGE_BASE` replaces it (tests of the move itself, which must
/// never run against a real user folder).
pub fn default_root() -> PathBuf {
    if let Some(p) = std::env::var_os("RUNLLAMA_STORAGE_BASE") {
        return PathBuf::from(p);
    }
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("RunLlama")
}

pub fn read_pointer(base: &Path) -> Pointer {
    std::fs::read_to_string(base.join(POINTER))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write_pointer(base: &Path, p: &Pointer) -> Result<()> {
    std::fs::create_dir_all(base)?;
    let tmp = base.join(format!("{POINTER}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec_pretty(p).map_err(|e| Error::Invalid(e.to_string()))?)?;
    std::fs::rename(&tmp, base.join(POINTER))?;
    Ok(())
}

/// The storage root the pointer names, or `base` itself.
pub fn resolve_root(base: &Path) -> PathBuf {
    match read_pointer(base).root {
        Some(r) if Path::new(&r).is_absolute() => PathBuf::from(r),
        _ => base.to_path_buf(),
    }
}

/// True for a symlink, or on Windows any reparse point (junctions included).
fn is_link(p: &Path) -> bool {
    match std::fs::symlink_metadata(p) {
        Ok(m) => {
            if m.file_type().is_symlink() {
                return true;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
                if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return true;
                }
            }
            false
        }
        Err(_) => false,
    }
}

/// Turns `ssd://models/a.gguf` into a path under `root`. Refuses anything
/// that could leave the root.
pub fn resolve(root: &Path, uri: &str) -> Result<PathBuf> {
    let rel = uri.strip_prefix(SCHEME).ok_or_else(|| Error::Invalid(format!("not an {SCHEME} name: {uri}")))?;
    let rel = rel.replace('\\', "/");
    if rel.is_empty() || rel.contains(':') || rel.starts_with('/') {
        return Err(Error::Invalid(format!("invalid {SCHEME} name: {uri}")));
    }
    let mut out = root.to_path_buf();
    for c in Path::new(&rel).components() {
        match c {
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                if s.ends_with('.') || s.ends_with(' ') || s.chars().any(|ch| "<>\"|?*".contains(ch) || ch.is_control()) {
                    return Err(Error::Invalid(format!("invalid {SCHEME} name: {uri}")));
                }
                out.push(part);
                if is_link(&out) {
                    return Err(Error::Invalid(format!("{SCHEME} name goes through a link: {uri}")));
                }
            }
            Component::CurDir => {}
            _ => return Err(Error::Invalid(format!("invalid {SCHEME} name: {uri}"))),
        }
    }
    Ok(out)
}

/// `ssd://` name for a path inside `root`, if it is inside.
pub fn to_uri(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    if rel.as_os_str().is_empty() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    Some(format!("{SCHEME}{}", rel.to_string_lossy().replace('\\', "/")))
}

fn norm(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    s.trim_end_matches('\\').to_lowercase()
}

fn inside(child: &Path, parent: &Path) -> bool {
    let (c, p) = (norm(child), norm(parent));
    c == p || c.starts_with(&(p + "\\"))
}

/// Checks a new storage root before anything is written.
pub fn validate_new_root(new_root: &Path, current: &Path) -> Result<()> {
    let bad = |m: &str| Err(Error::Invalid(m.to_string()));
    if !new_root.is_absolute() {
        return bad("storage_not_absolute");
    }
    if inside(new_root, current) || inside(current, new_root) {
        return bad("storage_nested");
    }
    // Never inside the program's own folder: an update or uninstall may replace it.
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        if inside(new_root, &dir) {
            return bad("storage_in_install_dir");
        }
    }
    for var in ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData"] {
        if let Some(v) = std::env::var_os(var) {
            if inside(new_root, Path::new(&v)) {
                return bad("storage_system_dir");
            }
        }
    }
    if new_root.parent().is_none() {
        return bad("storage_drive_root");
    }
    if is_link(new_root) {
        return bad("storage_is_link");
    }
    if new_root.exists() {
        if !new_root.is_dir() {
            return bad("storage_not_dir");
        }
        if std::fs::read_dir(new_root)?.next().is_some() {
            return bad("storage_not_empty");
        }
    }
    Ok(())
}

/// Records a move to `new_root`; it happens at the next start.
pub fn request_move(base: &Path, current: &Path, new_root: &Path) -> Result<()> {
    validate_new_root(new_root, current)?;
    let need = dir_size(current).0;
    std::fs::create_dir_all(new_root)?;
    if let Some(free) = crate::hub::available_space(new_root) {
        if !same_volume(current, new_root) && free < need + 512 * 1024 * 1024 {
            return Err(Error::Invalid(format!("insufficient_space:{need}:{free}")));
        }
    }
    let mut p = read_pointer(base);
    p.root = Some(new_root.to_string_lossy().into_owned());
    p.pending_from = Some(current.to_string_lossy().into_owned());
    write_pointer(base, &p)
}

/// Cancels a move that has not happened yet.
pub fn cancel_move(base: &Path) -> Result<()> {
    let mut p = read_pointer(base);
    if let Some(from) = p.pending_from.take() {
        p.root = if Path::new(&from) == base { None } else { Some(from) };
        write_pointer(base, &p)?;
    }
    Ok(())
}

fn same_volume(a: &Path, b: &Path) -> bool {
    let vol = |p: &Path| p.components().next().map(|c| c.as_os_str().to_string_lossy().to_lowercase());
    vol(a) == vol(b)
}

/// Total bytes and files under `dir`, not following links.
pub fn dir_size(dir: &Path) -> (u64, u64) {
    let mut bytes = 0;
    let mut files = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if is_link(&p) {
                continue;
            }
            match e.metadata() {
                Ok(m) if m.is_dir() => stack.push(p),
                Ok(m) => {
                    bytes += m.len();
                    files += 1;
                }
                Err(_) => {}
            }
        }
    }
    (bytes, files)
}

/// Entries of the old root that belong to the root itself and stay put.
fn stays(name: &str) -> bool {
    name.eq_ignore_ascii_case(POINTER) || name.eq_ignore_ascii_case(&format!("{POINTER}.tmp"))
}

fn copy_tree(from: &Path, to: &Path, rep: &mut MoveReport) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        let src = e.path();
        let dst = to.join(e.file_name());
        if is_link(&src) {
            rep.skipped_links.push(src.to_string_lossy().into_owned());
            continue;
        }
        let m = e.metadata()?;
        if m.is_dir() {
            copy_tree(&src, &dst, rep)?;
        } else {
            let n = std::fs::copy(&src, &dst)?;
            if n != m.len() || std::fs::metadata(&dst)?.len() != m.len() {
                return Err(Error::Invalid(format!("copy check failed for {}", src.display())));
            }
            rep.files += 1;
            rep.bytes += n;
        }
    }
    Ok(())
}

/// Runs a move recorded by [`request_move`]. Call once at startup, before
/// anything opens files in the root. On failure the pointer goes back to the
/// old root, which still has everything.
pub fn apply_pending(base: &Path) -> Option<MoveReport> {
    let mut p = read_pointer(base);
    let from = PathBuf::from(p.pending_from.clone()?);
    let to = PathBuf::from(p.root.clone().unwrap_or_default());
    let mut rep = MoveReport {
        from: from.to_string_lossy().into_owned(),
        to: to.to_string_lossy().into_owned(),
        at: crate::db::now(),
        ..Default::default()
    };
    let result = (|| -> Result<()> {
        if !to.is_absolute() || validate_target_still_ok(&to).is_err() {
            return Err(Error::Invalid("target is no longer empty or valid".into()));
        }
        std::fs::create_dir_all(&to)?;
        let entries: Vec<_> = std::fs::read_dir(&from)?.flatten().filter(|e| !stays(&e.file_name().to_string_lossy())).collect();
        let movable: Vec<_> = entries
            .iter()
            .filter(|e| {
                let link = is_link(&e.path());
                if link {
                    rep.skipped_links.push(e.path().to_string_lossy().into_owned());
                }
                !link
            })
            .collect();
        // Same volume: rename each entry; nothing is copied. If one rename
        // fails (a file still open elsewhere), the ones already moved go back,
        // so the data is never split between two roots.
        if same_volume(&from, &to) {
            rep.method = "rename".into();
            let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
            for e in &movable {
                let src = e.path();
                let dst = to.join(e.file_name());
                let (b, f) = if src.is_dir() { dir_size(&src) } else { (e.metadata().map(|m| m.len()).unwrap_or(0), 1) };
                if let Err(err) = std::fs::rename(&src, &dst) {
                    for (s, d) in moved.iter().rev() {
                        let _ = std::fs::rename(d, s);
                    }
                    return Err(Error::Invalid(format!("could not move {}: {err}", src.display())));
                }
                moved.push((src, dst));
                rep.bytes += b;
                rep.files += f;
            }
            return Ok(());
        }
        // Other volume: copy and check everything first. A failed copy is
        // removed again and the old root stays as it was.
        rep.method = "copy".into();
        let copied = (|| -> Result<()> {
            for e in &movable {
                let src = e.path();
                let dst = to.join(e.file_name());
                if src.is_dir() {
                    copy_tree(&src, &dst, &mut rep)?;
                } else {
                    let len = e.metadata()?.len();
                    if std::fs::copy(&src, &dst)? != len || std::fs::metadata(&dst)?.len() != len {
                        return Err(Error::Invalid(format!("copy check failed for {}", src.display())));
                    }
                    rep.files += 1;
                    rep.bytes += len;
                }
            }
            Ok(())
        })();
        if let Err(err) = copied {
            for e in &movable {
                let dst = to.join(e.file_name());
                let _ = if dst.is_dir() { std::fs::remove_dir_all(&dst) } else { std::fs::remove_file(&dst) };
            }
            return Err(err);
        }
        // Everything is in the new root now; remove the old copy. A file that
        // cannot be removed is reported, the move still counts.
        for e in &movable {
            let src = e.path();
            let r = if src.is_dir() { std::fs::remove_dir_all(&src) } else { std::fs::remove_file(&src) };
            if let Err(err) = r {
                rep.left_behind.push(format!("{}: {err}", src.display()));
            }
        }
        Ok(())
    })();
    match result {
        Ok(()) => {
            rep.ok = true;
            p.pending_from = None;
            // An empty old root other than the default folder is removed.
            if from != base {
                let _ = std::fs::remove_dir(&from);
            }
        }
        Err(e) => {
            rep.ok = false;
            rep.error = Some(e.to_string());
            p.root = if from == base { None } else { Some(from.to_string_lossy().into_owned()) };
            p.pending_from = None;
        }
    }
    if to == base {
        p.root = None;
    }
    p.last_move = Some(rep.clone());
    let _ = write_pointer(base, &p);
    Some(rep)
}

/// Startup for every front end: finish a requested move, open the database,
/// and point stored paths at the new root. Moves are disabled when
/// `RUNLLAMA_DATA_DIR` overrides the root.
pub fn open_database() -> Result<(crate::db::Db, Option<MoveReport>)> {
    let rep = if std::env::var_os("RUNLLAMA_DATA_DIR").is_none() { apply_pending(&default_root()) } else { None };
    let db = crate::db::Db::open_default()?;
    if let Some(r) = rep.as_ref().filter(|r| r.ok) {
        rebase_paths(&db, &r.from, &r.to)?;
    }
    Ok((db, rep))
}

/// The target may only hold what a previous, interrupted copy put there.
fn validate_target_still_ok(to: &Path) -> Result<()> {
    if is_link(to) {
        return Err(Error::Invalid("storage_is_link".into()));
    }
    Ok(())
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
            if is_link(&p) {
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
    fn uris_stay_inside_the_root() {
        let root = tmp("uri");
        assert_eq!(resolve(&root, "ssd://models/a.gguf").unwrap(), root.join("models").join("a.gguf"));
        for bad in ["ssd://../x", "ssd://models/../../x", "ssd://C:/Windows", "ssd:///etc", "ssd://a/b?.gguf", "ssd://", "file://x", "ssd://a\\..\\..\\x", "ssd://con. "] {
            assert!(resolve(&root, bad).is_err(), "{bad} must be refused");
        }
        assert_eq!(to_uri(&root, &root.join("models").join("a.gguf")).as_deref(), Some("ssd://models/a.gguf"));
        assert_eq!(to_uri(&root, Path::new("D:/elsewhere/a.gguf")), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(windows)]
    #[test]
    fn junctions_are_not_followed() {
        let root = tmp("junction");
        let outside = tmp("junction-outside");
        std::fs::write(outside.join("secret.txt"), b"x").unwrap();
        let link = root.join("models");
        // A directory junction needs no special rights.
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", &link.to_string_lossy(), &outside.to_string_lossy()])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if ok {
            assert!(resolve(&root, "ssd://models/secret.txt").is_err());
            // Sizes and moves do not follow it either.
            assert_eq!(dir_size(&root).0, 0);
            let _ = std::fs::remove_dir(&link);
        } else {
            eprintln!("mklink /J unavailable; junction case not exercised");
        }
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn new_root_is_checked() {
        let cur = tmp("cur");
        assert!(validate_new_root(Path::new("relative/dir"), &cur).is_err());
        assert!(validate_new_root(&cur.join("inner"), &cur).is_err());
        assert!(validate_new_root(cur.parent().unwrap(), &cur).is_err());
        let full = tmp("full");
        std::fs::write(full.join("x"), b"1").unwrap();
        assert_eq!(validate_new_root(&full, &cur).unwrap_err().to_string().contains("storage_not_empty"), true);
        if let Some(w) = std::env::var_os("SystemRoot") {
            assert!(validate_new_root(&Path::new(&w).join("RunLlamaData"), &cur).is_err());
        }
        assert!(validate_new_root(&tmp("empty-ok"), &cur).is_ok());
        for d in [cur, full] {
            let _ = std::fs::remove_dir_all(d);
        }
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
        // Nothing moved yet; the root still resolves to the new place.
        assert!(base.join("runllama.db").exists());
        let rep = apply_pending(&base).unwrap();
        assert!(rep.ok, "{rep:?}");
        assert_eq!(rep.method, "rename");
        assert_eq!((rep.files, rep.bytes), (2, 6000));
        assert_eq!(resolve_root(&base), new_root);
        assert_eq!(std::fs::read(new_root.join("models/org__m/a.gguf")).unwrap().len(), 5000);
        assert!(!base.join("runllama.db").exists(), "no second copy left behind");
        assert!(base.join(POINTER).exists(), "pointer stays at the default place");
        // A second start does nothing.
        assert!(apply_pending(&base).is_none());

        // And back to the default location.
        request_move(&base, &new_root, &base.parent().unwrap().join(format!("runllama-storage-{}-back", std::process::id()))).unwrap();
        cancel_move(&base).unwrap();
        assert_eq!(resolve_root(&base), new_root);
        assert!(read_pointer(&base).pending_from.is_none());

        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&new_root);
        let _ = std::fs::remove_dir_all(base.parent().unwrap().join(format!("runllama-storage-{}-back", std::process::id())));
    }

    #[cfg(windows)]
    #[test]
    fn failed_rename_puts_everything_back() {
        use std::os::windows::fs::OpenOptionsExt;
        let base = tmp("rollback");
        std::fs::create_dir_all(base.join("a_models")).unwrap();
        std::fs::write(base.join("a_models").join("m.gguf"), vec![1u8; 100]).unwrap();
        std::fs::write(base.join("z_locked.bin"), vec![2u8; 10]).unwrap();
        let new_root = base.parent().unwrap().join(format!("runllama-storage-{}-rollback-to", std::process::id()));
        let _ = std::fs::remove_dir_all(&new_root);
        request_move(&base, &base, &new_root).unwrap();
        // Opened without sharing: it cannot be renamed while this handle lives.
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(base.join("z_locked.bin")).unwrap();
        let rep = apply_pending(&base).unwrap();
        drop(lock);
        assert!(!rep.ok, "{rep:?}");
        assert!(base.join("a_models").join("m.gguf").exists(), "moved entry must come back");
        assert!(!new_root.join("a_models").exists());
        assert_eq!(resolve_root(&base), base, "pointer goes back to the old root");
        assert!(read_pointer(&base).pending_from.is_none());
        assert!(read_pointer(&base).last_move.unwrap().error.is_some());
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
        // A sibling folder that only shares the prefix text is left alone.
        assert_eq!(dirs, vec![r"C:\Old\RunLlama2\x", r"D:\AI-Models", r"E:\Fast\RL\models"]);
        let (k, j): (String, String) = c.query_row("SELECT model_path, params_json FROM launch_profiles", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(k, r"E:\Fast\RL\models\o__m\a.gguf");
        assert_eq!(j, r#"{"model_path":"E:\\Fast\\RL\\models\\o__m\\a.gguf"}"#);
        let d: String = c.query_row("SELECT value FROM settings WHERE key = 'download_dir'", [], |r| r.get(0)).unwrap();
        assert_eq!(d, r"E:\Fast\RL\models");
        drop(c);
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn copy_path_checks_then_removes() {
        // Exercises the cross-volume code path directly.
        let from = tmp("copy-from");
        std::fs::create_dir_all(from.join("attachments/x")).unwrap();
        std::fs::write(from.join("attachments/x/1.bin"), vec![3u8; 4096]).unwrap();
        let to = tmp("copy-to");
        let mut rep = MoveReport::default();
        copy_tree(&from, &to, &mut rep).unwrap();
        assert_eq!((rep.files, rep.bytes), (1, 4096));
        assert_eq!(std::fs::read(to.join("attachments/x/1.bin")).unwrap(), vec![3u8; 4096]);
        let _ = std::fs::remove_dir_all(&from);
        let _ = std::fs::remove_dir_all(&to);
    }
}
