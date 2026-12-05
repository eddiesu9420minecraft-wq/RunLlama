//! RunLlama core.
//!
//! Everything that touches models, llama.cpp processes, hardware counters or
//! the database lives here so the desktop app and the CLI share one
//! implementation.

pub mod advisor;
pub mod agent;
pub mod autotune;
pub mod attach;
pub mod backends;
pub mod bench;
pub mod chat;
pub mod cleanup;
pub mod db;
pub mod engine;
pub mod fileengine;
pub mod gguf;
pub mod hardware;
pub mod hub;
pub mod instances;
pub mod mcp;
pub mod pool;
pub mod models;
pub mod paths;
pub mod procjob;
pub mod runtime;
pub mod server;
pub mod storage;
pub mod update;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid GGUF file: {0}")]
    Gguf(String),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Backend(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// Create a `Command` that never flashes a console window on Windows.
pub fn quiet_command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    #[allow(unused_mut)]
    let mut cmd = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}
