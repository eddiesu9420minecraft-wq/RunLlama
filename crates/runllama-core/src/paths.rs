use std::path::PathBuf;

/// The storage root (`ssd://`): `%APPDATA%\RunLlama` unless the user moved
/// it (see [`crate::storage`]). Fixed for the life of the process, so a move
/// requested now only applies at the next start. Override with
/// `RUNLLAMA_DATA_DIR` (tests), or by the portable build (see [`portable_dir`]).
pub fn data_dir() -> PathBuf {
    if let Some(p) = override_dir() {
        return p;
    }
    static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| crate::storage::resolve_root(&crate::storage::default_root())).clone()
}

/// Where the pointer file lives: the default root, or the override.
pub fn storage_base() -> PathBuf {
    override_dir().unwrap_or_else(crate::storage::default_root)
}

fn override_dir() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("RUNLLAMA_DATA_DIR") {
        return Some(PathBuf::from(p));
    }
    let exe = std::env::current_exe().ok()?;
    portable_dir(exe.parent()?)
}

/// The portable build ships an empty file named `portable` next to the
/// program. When it is there, all data lives in `data` beside the program,
/// so the folder can be moved or deleted as a whole. An installed copy never
/// has this file.
pub fn portable_dir(exe_dir: &std::path::Path) -> Option<PathBuf> {
    if exe_dir.join("portable").is_file() && !exe_dir.join("uninstall.exe").exists() {
        Some(exe_dir.join("data"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::portable_dir;

    #[test]
    fn portable_only_with_marker_and_not_installed() {
        let d = std::env::temp_dir().join(format!("rl-portable-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(portable_dir(&d), None);
        std::fs::write(d.join("portable"), b"").unwrap();
        assert_eq!(portable_dir(&d), Some(d.join("data")));
        // A folder that is also an installed copy is never portable.
        std::fs::write(d.join("uninstall.exe"), b"").unwrap();
        assert_eq!(portable_dir(&d), None);
        std::fs::remove_dir_all(&d).unwrap();
    }
}

pub fn db_path() -> PathBuf {
    data_dir().join("runllama.db")
}

/// State file describing the llama-server started by `runllama serve`,
/// so `runllama stop` can find it.
pub fn serve_state_path() -> PathBuf {
    data_dir().join("serve.json")
}

pub fn ensure_data_dir() -> std::io::Result<PathBuf> {
    let d = data_dir();
    std::fs::create_dir_all(&d)?;
    Ok(d)
}
