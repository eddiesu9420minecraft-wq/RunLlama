use std::path::PathBuf;

/// The vault root (`vault://`, formerly `ssd://`): `%APPDATA%\RunLlama`
/// unless the user moved it (see [`crate::storage`]). Fixed for the life of the process, so a move
/// requested now only applies at the next start. Override with
/// `RUNLLAMA_DATA_DIR` (tests, portable use).
pub fn data_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("RUNLLAMA_DATA_DIR") {
        return PathBuf::from(p);
    }
    static ROOT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| crate::storage::resolve_root(&crate::storage::default_root())).clone()
}

/// Where the pointer file lives: the default root, or the override.
pub fn storage_base() -> PathBuf {
    match std::env::var_os("RUNLLAMA_DATA_DIR") {
        Some(p) => PathBuf::from(p),
        None => crate::storage::default_root(),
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
