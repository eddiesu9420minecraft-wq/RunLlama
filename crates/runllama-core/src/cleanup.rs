//! Files an update can leave behind in the program folder.
//!
//! Only the folder RunLlama runs from is looked at, and only when it is an
//! installed copy (the NSIS installer puts `uninstall.exe` next to it). A
//! development build or a portable copy is never touched. Nothing is removed
//! without the user confirming the list, and removal re-checks every file
//! against a fresh scan, so the UI can never delete a path of its choosing.

use serde::Serialize;
use std::path::{Path, PathBuf};

/// Earlier names of the RunLlama desktop program. A file with one of these
/// names that is not the running program is from an older version.
const OLD_BINARIES: &[&str] = &["runllama-desktop.exe", "runllama-app.exe", "runllama gui.exe", "runllama-gui.exe"];
/// Shipped by the current installer; never residue.
const KEEP: &[&str] = &["uninstall.exe", "runllama.exe"];
const LEFTOVER_SUFFIXES: &[&str] = &[".old", ".bak", ".tmp", ".exe~"];

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Residue {
    pub path: String,
    pub size: u64,
    /// `old_binary` or `leftover`.
    pub reason: String,
}

fn is_plain_file(p: &Path) -> bool {
    match std::fs::symlink_metadata(p) {
        Ok(m) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if m.file_attributes() & 0x400 != 0 {
                    return false;
                }
            }
            m.file_type().is_file()
        }
        Err(_) => false,
    }
}

/// True when `dir` is a folder the installer created.
pub fn is_installed_copy(dir: &Path) -> bool {
    dir.join("uninstall.exe").is_file()
}

/// Residue the cleaner may offer: [`find_residue`] minus anything inside the
/// vault (see [`vault_guard`]).
pub fn find_removable_residue(install_dir: &Path, current_exe: &Path) -> Vec<Residue> {
    let guard = vault_guard();
    find_residue(install_dir, current_exe).into_iter().filter(|r| guard.check(Path::new(&r.path)).is_ok()).collect()
}

pub fn find_residue(install_dir: &Path, current_exe: &Path) -> Vec<Residue> {
    if !is_installed_copy(install_dir) {
        return Vec::new();
    }
    let current = current_exe.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(install_dir) else { return out };
    for e in rd.flatten() {
        let p = e.path();
        if !is_plain_file(&p) {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_lowercase();
        if name == current || KEEP.contains(&name.as_str()) {
            continue;
        }
        let reason = if OLD_BINARIES.contains(&name.as_str()) {
            "old_binary"
        } else if name.starts_with("runllama") && LEFTOVER_SUFFIXES.iter().any(|s| name.ends_with(s)) {
            "leftover"
        } else {
            continue;
        };
        out.push(Residue {
            path: p.to_string_lossy().into_owned(),
            size: e.metadata().map(|m| m.len()).unwrap_or(0),
            reason: reason.into(),
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct CleanupReport {
    pub removed: Vec<String>,
    pub freed: u64,
    /// Files that could not be removed (for example still running), with the reason.
    pub failed: Vec<(String, String)>,
    /// Requested paths that are not residue (ignored).
    pub refused: Vec<String>,
}

/// The delete guard for the cleaner: the current `vault://` root and its
/// default location are protected, so nothing the cleaner does can delete
/// persistent data, even if the vault were inside the program folder
/// (`RUNLLAMA_DATA_DIR` pointing there, or a portable copy).
pub fn vault_guard() -> pikara_vfs::guard::DeleteGuard {
    pikara_vfs::guard::DeleteGuard::new().with(crate::paths::data_dir()).with(crate::storage::default_root())
}

/// Removes the requested files that a fresh scan still reports as residue.
pub fn remove_residue(install_dir: &Path, current_exe: &Path, requested: &[String]) -> CleanupReport {
    remove_residue_guarded(install_dir, current_exe, requested, &vault_guard())
}

/// [`remove_residue`] with an explicit guard. Residue inside a protected
/// (vault) folder is never offered and never removed.
pub fn remove_residue_guarded(install_dir: &Path, current_exe: &Path, requested: &[String], guard: &pikara_vfs::guard::DeleteGuard) -> CleanupReport {
    let found: Vec<Residue> = find_residue(install_dir, current_exe).into_iter().filter(|r| guard.check(Path::new(&r.path)).is_ok()).collect();
    let mut rep = CleanupReport::default();
    for r in requested {
        let Some(hit) = found.iter().find(|f| f.path.eq_ignore_ascii_case(r)) else {
            rep.refused.push(r.clone());
            continue;
        };
        match guard.remove_file(Path::new(&hit.path)) {
            Ok(()) => {
                rep.freed += hit.size;
                rep.removed.push(hit.path.clone());
            }
            Err(e) => rep.failed.push((hit.path.clone(), e.to_string())),
        }
    }
    rep
}

/// The running program's folder and path.
pub fn current_install() -> Option<(PathBuf, PathBuf)> {
    let exe = std::env::current_exe().ok()?;
    Some((exe.parent()?.to_path_buf(), exe))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("runllama-cleanup-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn only_installed_copies_are_scanned() {
        let d = dir("dev");
        std::fs::write(d.join("runllama-desktop.exe"), b"old").unwrap();
        let cur = d.join("RunLlama.exe");
        std::fs::write(&cur, b"new").unwrap();
        assert!(find_residue(&d, &cur).is_empty(), "no uninstall.exe: never scanned");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn finds_old_names_and_leftovers_but_nothing_else() {
        let d = dir("inst");
        let cur = d.join("RunLlama.exe");
        for (n, body) in [
            ("uninstall.exe", &b"u"[..]),
            ("RunLlama.exe", b"current"),
            ("runllama.exe", b"cli"),
            ("runllama-desktop.exe", b"old binary"),
            ("runllama-desktop.exe.old", b"x"),
            ("RunLlama.tmp", b"x"),
            ("WebView2Loader.dll", b"keep"),
            ("notes.tmp", b"not ours"),
            ("llama-server.exe", b"not ours"),
        ] {
            std::fs::write(d.join(n), body).unwrap();
        }
        std::fs::create_dir_all(d.join("runllama-desktop.exe.old.d")).unwrap();
        let found = find_residue(&d, &cur);
        let names: Vec<String> = found.iter().map(|r| format!("{}:{}", Path::new(&r.path).file_name().unwrap().to_string_lossy(), r.reason)).collect();
        assert_eq!(names, vec!["RunLlama.tmp:leftover", "runllama-desktop.exe:old_binary", "runllama-desktop.exe.old:leftover"]);

        // Removal only takes paths the scan reported.
        let req = vec![found[1].path.clone(), d.join("WebView2Loader.dll").to_string_lossy().into_owned(), cur.to_string_lossy().into_owned()];
        let rep = remove_residue(&d, &cur, &req);
        assert_eq!(rep.removed.len(), 1);
        assert_eq!(rep.freed, 10);
        assert_eq!(rep.refused.len(), 2);
        assert!(d.join("WebView2Loader.dll").exists() && cur.exists() && d.join("runllama.exe").exists());
        assert!(!d.join("runllama-desktop.exe").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_cleaner_cannot_delete_vault_data() {
        // Worst case: the vault is the program folder itself (portable copy or
        // RUNLLAMA_DATA_DIR pointing there). Its database, the migration
        // backup and a model look like "leftovers" by name.
        let d = dir("vault-in-install");
        std::fs::write(d.join("uninstall.exe"), b"u").unwrap();
        let cur = d.join("RunLlama.exe");
        std::fs::write(&cur, b"c").unwrap();
        for n in ["runllama.db.pre-vault.bak", "runllama.db.tmp", "runllama-desktop.exe"] {
            std::fs::write(d.join(n), b"precious").unwrap();
        }
        let guard = pikara_vfs::guard::DeleteGuard::new().with(&d);
        let all: Vec<String> = find_residue(&d, &cur).into_iter().map(|r| r.path).collect();
        assert_eq!(all.len(), 3, "by name they look like residue");
        let rep = remove_residue_guarded(&d, &cur, &all, &guard);
        assert!(rep.removed.is_empty(), "{rep:?}");
        assert_eq!(rep.refused.len(), 3);
        for n in ["runllama.db.pre-vault.bak", "runllama.db.tmp", "runllama-desktop.exe"] {
            assert_eq!(std::fs::read(d.join(n)).unwrap(), b"precious");
        }
        // A vault elsewhere does not get in the way of real cleanup.
        let other = dir("vault-elsewhere");
        let rep = remove_residue_guarded(&d, &cur, &all, &pikara_vfs::guard::DeleteGuard::new().with(&other));
        assert_eq!(rep.removed.len(), 3);
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&other);
    }

    #[cfg(windows)]
    #[test]
    fn a_file_in_use_is_reported_not_forced() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = dir("busy");
        std::fs::write(d.join("uninstall.exe"), b"u").unwrap();
        let cur = d.join("RunLlama.exe");
        std::fs::write(&cur, b"c").unwrap();
        let old = d.join("runllama-desktop.exe");
        std::fs::write(&old, b"old").unwrap();
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&old).unwrap();
        let rep = remove_residue(&d, &cur, &[old.to_string_lossy().into_owned()]);
        drop(lock);
        assert_eq!(rep.failed.len(), 1);
        assert!(old.exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
