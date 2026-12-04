//! Glue shared by the desktop app and the CLI.

use crate::backends::{self, Discovery};
use crate::db::Db;
use crate::{models, Error, Result};
use std::path::PathBuf;

pub const SETTING_SERVER_EXE: &str = "llama_server_exe";
pub const SETTING_DISCOVERY: &str = "discovery_cache";

/// Runs discovery, caches the result and registers newly found model folders.
pub fn refresh_discovery(db: &Db) -> Result<Discovery> {
    let d = backends::discover();
    db.set_setting(SETTING_DISCOVERY, &serde_json::to_string(&d)?)?;
    for dir in &d.gguf_dirs {
        db.add_model_dir(dir)?;
    }
    Ok(d)
}

pub fn cached_discovery(db: &Db) -> Option<Discovery> {
    db.get_setting(SETTING_DISCOVERY)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
}

/// The llama-server executable to use: the user's choice if set and present,
/// otherwise the best detected install (GPU-capable and newest first).
pub fn server_exe(db: &Db) -> Result<PathBuf> {
    if let Some(p) = db.get_setting(SETTING_SERVER_EXE)?.filter(|p| !p.is_empty()) {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Ok(p);
        }
    }
    let d = match cached_discovery(db) {
        Some(d) if d.llama.iter().any(|i| std::path::Path::new(&i.server_exe).is_file()) => d,
        _ => refresh_discovery(db)?,
    };
    d.llama
        .iter()
        .map(|i| PathBuf::from(&i.server_exe))
        .find(|p| p.is_file())
        .ok_or_else(|| Error::Backend("no llama.cpp installation (llama-server) was found on this machine; set its path in Settings".into()))
}

/// Finds a model by exact path or by a unique, case-insensitive name fragment.
pub fn resolve_model(db: &Db, query: &str) -> Result<crate::db::ModelRow> {
    let all = models::list(db)?;
    if let Some(m) = all.iter().find(|m| m.path == query) {
        return Ok(m.clone());
    }
    let p = std::path::Path::new(query);
    if p.is_file() {
        models::import(db, p)?;
        return models::list(db)?
            .into_iter()
            .find(|m| std::path::Path::new(&m.path) == p)
            .ok_or_else(|| Error::Invalid("model import failed".into()));
    }
    let q = query.to_lowercase();
    let hits: Vec<_> = all
        .iter()
        .filter(|m| !m.is_mmproj && m.file_name.to_lowercase().contains(&q))
        .collect();
    match hits.len() {
        0 => Err(Error::Invalid(format!("no local model matches '{query}' (try `runllama list`)"))),
        1 => Ok(hits[0].clone()),
        _ => {
            if let Some(exact) = hits.iter().find(|m| m.file_name.to_lowercase() == q || m.file_name.to_lowercase() == format!("{q}.gguf")) {
                return Ok((*exact).clone());
            }
            Err(Error::Invalid(format!(
                "'{query}' is ambiguous: {}",
                hits.iter().map(|m| m.file_name.as_str()).collect::<Vec<_>>().join(", ")
            )))
        }
    }
}
