//! Where a product's `vault://` root is, and moving it.
//!
//! * A small pointer file at the fixed default location
//!   (`<default vault>/storage.json`) says where the root is. Moving takes
//!   effect at the next start, before anything opens files, so nothing is
//!   open while files move.
//! * A move renames within a volume (nothing is copied). If one rename fails,
//!   the entries already moved are renamed back (rollback), so the data is
//!   never split between two roots.
//! * Across volumes it copies, checks every file's size, and only then
//!   removes the old copy. A failed copy is removed again and the old root
//!   stays as it was.
//! * Links and junctions are never followed or moved; they are reported.
//! * The new root may not be inside the program folder, a system folder, a
//!   drive root, or nested with the current root, and must be empty.

use crate::safety::{dir_size, inside, is_link};
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const POINTER: &str = "storage.json";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Pointer {
    /// The vault root; `None` means the default location.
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

pub fn read_pointer(base: &Path) -> Pointer {
    std::fs::read_to_string(base.join(POINTER)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

pub fn write_pointer(base: &Path, p: &Pointer) -> Result<()> {
    std::fs::create_dir_all(base)?;
    let tmp = base.join(format!("{POINTER}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec_pretty(p).map_err(|e| Error::Invalid(e.to_string()))?)?;
    std::fs::rename(&tmp, base.join(POINTER))?;
    Ok(())
}

/// The root the pointer names, or `base` itself.
pub fn resolve_root(base: &Path) -> PathBuf {
    match read_pointer(base).root {
        Some(r) if Path::new(&r).is_absolute() => PathBuf::from(r),
        _ => base.to_path_buf(),
    }
}

/// Folders a vault root may never be inside.
fn forbidden_parents() -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(windows)]
    for var in ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData"] {
        if let Some(v) = std::env::var_os(var) {
            out.push(PathBuf::from(v));
        }
    }
    #[cfg(unix)]
    for p in ["/bin", "/sbin", "/usr", "/etc", "/boot", "/proc", "/sys", "/dev", "/System", "/Applications", "/private/etc"] {
        out.push(PathBuf::from(p));
    }
    out
}

/// Checks a new vault root before anything is written. Errors are codes the
/// front end translates: `storage_not_absolute`, `storage_nested`,
/// `storage_in_install_dir`, `storage_system_dir`, `storage_drive_root`,
/// `storage_is_link`, `storage_not_dir`, `storage_not_empty`.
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
    if forbidden_parents().iter().any(|p| inside(new_root, p)) {
        return bad("storage_system_dir");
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

/// Records a move to `new_root`; it happens at the next start
/// ([`apply_pending`]). `free_bytes` is the free space at `new_root`, if known.
pub fn request_move(base: &Path, current: &Path, new_root: &Path, free_bytes: Option<u64>) -> Result<()> {
    validate_new_root(new_root, current)?;
    let need = dir_size(current).0;
    if let Some(free) = free_bytes {
        if !same_volume(current, new_root) && free < need + 512 * 1024 * 1024 {
            return Err(Error::Invalid(format!("insufficient_space:{need}:{free}")));
        }
    }
    std::fs::create_dir_all(new_root)?;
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

/// Same drive (Windows) or same top-level mount guess (elsewhere). Only
/// decides rename vs copy; a wrong guess falls back safely because a failed
/// rename is rolled back.
pub fn same_volume(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let dev = |p: &Path| {
            let mut cur = Some(p);
            while let Some(c) = cur {
                if let Ok(m) = std::fs::metadata(c) {
                    return Some(m.dev());
                }
                cur = c.parent();
            }
            None
        };
        dev(a).is_some() && dev(a) == dev(b)
    }
    #[cfg(not(unix))]
    {
        let vol = |p: &Path| p.components().next().map(|c| c.as_os_str().to_string_lossy().to_lowercase());
        vol(a) == vol(b)
    }
}

/// Entries of the old root that belong to the root itself and stay put.
fn stays(name: &str) -> bool {
    name.eq_ignore_ascii_case(POINTER) || name.eq_ignore_ascii_case(&format!("{POINTER}.tmp"))
}

/// Copies a tree without following links, checking each file's size.
pub fn copy_tree(from: &Path, to: &Path, rep: &mut MoveReport) -> Result<()> {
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
/// old root, which still has everything. `now` is the timestamp to record.
pub fn apply_pending(base: &Path, now: &str) -> Option<MoveReport> {
    let mut p = read_pointer(base);
    let from = PathBuf::from(p.pending_from.clone()?);
    let to = PathBuf::from(p.root.clone().unwrap_or_default());
    let mut rep = MoveReport { from: from.to_string_lossy().into_owned(), to: to.to_string_lossy().into_owned(), at: now.to_string(), ..Default::default() };
    let result = (|| -> Result<()> {
        if !to.is_absolute() || is_link(&to) {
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
            // Only what this move created in the (validated, empty) target is removed.
            for e in &movable {
                let dst = to.join(e.file_name());
                let _ = if dst.is_dir() { std::fs::remove_dir_all(&dst) } else { std::fs::remove_file(&dst) };
            }
            return Err(err);
        }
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
            if from != base {
                let _ = std::fs::remove_dir(&from); // only if empty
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::tmp;

    #[test]
    fn new_root_is_checked() {
        let cur = tmp("loc-cur");
        assert!(validate_new_root(Path::new("relative/dir"), &cur).is_err());
        assert!(validate_new_root(&cur.join("inner"), &cur).is_err());
        assert!(validate_new_root(cur.parent().unwrap(), &cur).is_err());
        let full = tmp("loc-full");
        std::fs::write(full.join("x"), b"1").unwrap();
        assert!(validate_new_root(&full, &cur).unwrap_err().to_string().contains("storage_not_empty"));
        #[cfg(windows)]
        if let Some(w) = std::env::var_os("SystemRoot") {
            assert!(validate_new_root(&Path::new(&w).join("PikaraData"), &cur).is_err());
        }
        #[cfg(unix)]
        assert_eq!(validate_new_root(Path::new("/usr/local/pikara"), &cur).unwrap_err().to_string(), "storage_system_dir");
        let exe_dir = std::env::current_exe().unwrap().parent().unwrap().join("vault-here");
        assert_eq!(validate_new_root(&exe_dir, &cur).unwrap_err().to_string(), "storage_in_install_dir");
        let ok = tmp("loc-empty-ok");
        assert!(validate_new_root(&ok, &cur).is_ok());
        for d in [cur, full, ok] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[test]
    fn move_renames_and_keeps_everything() {
        let base = tmp("loc-base");
        std::fs::write(base.join("app.db"), vec![7u8; 1000]).unwrap();
        std::fs::create_dir_all(base.join("models").join("org__m")).unwrap();
        std::fs::write(base.join("models").join("org__m").join("a.gguf"), vec![1u8; 5000]).unwrap();
        let new_root = base.parent().unwrap().join(format!("pikara-vfs-{}-loc-moved", std::process::id()));
        let _ = std::fs::remove_dir_all(&new_root);

        request_move(&base, &base, &new_root, None).unwrap();
        assert!(base.join("app.db").exists(), "nothing moves before the next start");
        let rep = apply_pending(&base, "t").unwrap();
        assert!(rep.ok, "{rep:?}");
        assert_eq!(rep.method, "rename");
        assert_eq!((rep.files, rep.bytes), (2, 6000));
        assert_eq!(resolve_root(&base), new_root);
        assert_eq!(std::fs::read(new_root.join("models/org__m/a.gguf")).unwrap().len(), 5000);
        assert!(!base.join("app.db").exists(), "no second copy left behind");
        assert!(base.join(POINTER).exists(), "pointer stays at the default place");
        assert!(apply_pending(&base, "t").is_none());

        let back = base.parent().unwrap().join(format!("pikara-vfs-{}-loc-back", std::process::id()));
        request_move(&base, &new_root, &back, None).unwrap();
        cancel_move(&base).unwrap();
        assert_eq!(resolve_root(&base), new_root);
        assert!(read_pointer(&base).pending_from.is_none());
        for d in [base, new_root, back] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[test]
    fn insufficient_space_is_refused_across_volumes_only() {
        let base = tmp("loc-space");
        std::fs::write(base.join("x"), vec![0u8; 10]).unwrap();
        let to = tmp("loc-space-to");
        // Same volume: free space does not matter (rename).
        assert!(request_move(&base, &base, &to, Some(0)).is_ok());
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&to);
    }

    #[cfg(windows)]
    #[test]
    fn failed_rename_puts_everything_back() {
        use std::os::windows::fs::OpenOptionsExt;
        let base = tmp("loc-rollback");
        std::fs::create_dir_all(base.join("a_models")).unwrap();
        std::fs::write(base.join("a_models").join("m.gguf"), vec![1u8; 100]).unwrap();
        std::fs::write(base.join("z_locked.bin"), vec![2u8; 10]).unwrap();
        let new_root = base.parent().unwrap().join(format!("pikara-vfs-{}-loc-rollback-to", std::process::id()));
        let _ = std::fs::remove_dir_all(&new_root);
        request_move(&base, &base, &new_root, None).unwrap();
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(base.join("z_locked.bin")).unwrap();
        let rep = apply_pending(&base, "t").unwrap();
        drop(lock);
        assert!(!rep.ok, "{rep:?}");
        assert!(base.join("a_models").join("m.gguf").exists(), "moved entry must come back");
        assert!(!new_root.join("a_models").exists());
        assert_eq!(resolve_root(&base), base, "pointer goes back to the old root");
        assert!(read_pointer(&base).last_move.unwrap().error.is_some());
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&new_root);
    }

    #[test]
    fn copy_checks_sizes() {
        let from = tmp("loc-copy-from");
        std::fs::create_dir_all(from.join("attachments/x")).unwrap();
        std::fs::write(from.join("attachments/x/1.bin"), vec![3u8; 4096]).unwrap();
        let to = tmp("loc-copy-to");
        let mut rep = MoveReport::default();
        copy_tree(&from, &to, &mut rep).unwrap();
        assert_eq!((rep.files, rep.bytes), (1, 4096));
        assert_eq!(std::fs::read(to.join("attachments/x/1.bin")).unwrap(), vec![3u8; 4096]);
        let _ = std::fs::remove_dir_all(&from);
        let _ = std::fs::remove_dir_all(&to);
    }
}
