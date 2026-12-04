use std::path::PathBuf;

/// Per-user data directory. Override with `RUNLLAMA_DATA_DIR`.
pub fn data_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("RUNLLAMA_DATA_DIR") {
        return PathBuf::from(p);
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("RunLlama")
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
