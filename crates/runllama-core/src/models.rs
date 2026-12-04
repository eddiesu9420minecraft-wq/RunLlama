//! Local GGUF model index.

use crate::db::{now, Db, ModelRow};
use crate::{gguf, Error, Result};
use serde::Serialize;
use std::path::Path;
use walkdir::WalkDir;

#[derive(Debug, Clone, Default, Serialize)]
pub struct ScanReport {
    pub scanned_dirs: usize,
    pub found: usize,
    pub added: usize,
    pub removed: usize,
    pub skipped: Vec<String>,
}

fn file_mtime(md: &std::fs::Metadata) -> i64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `foo-00002-of-00005.gguf` -> not the first shard.
fn is_later_shard(name: &str) -> bool {
    let stem = name.trim_end_matches(".gguf");
    let parts: Vec<&str> = stem.rsplitn(4, '-').collect();
    if parts.len() >= 3 && parts[1] == "of" {
        if let (Ok(_total), Ok(idx)) = (parts[0].parse::<u32>(), parts[2].parse::<u32>()) {
            return idx != 1;
        }
    }
    false
}

fn row_from_file(path: &Path) -> Result<Option<ModelRow>> {
    let md = std::fs::metadata(path)?;
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let meta = gguf::read_meta(path)?;
    if meta.tensor_count == 0 {
        // Vocabulary-only test files shipped with llama.cpp.
        return Ok(None);
    }
    Ok(Some(ModelRow {
        path: path.to_string_lossy().into_owned(),
        quant: gguf::quant_label(&file_name, &meta),
        is_mmproj: meta.is_mmproj() || file_name.to_lowercase().contains("mmproj"),
        file_name,
        name: meta.name,
        arch: meta.architecture,
        size_bytes: md.len(),
        size_label: meta.size_label,
        license: meta.license,
        ctx_train: meta.context_length,
        block_count: meta.block_count,
        embd: meta.embedding_length,
        head_count: meta.head_count,
        head_count_kv: meta.head_count_kv,
        key_length: meta.key_length,
        value_length: meta.value_length,
        expert_count: meta.expert_count,
        has_chat_template: meta.has_chat_template,
        mtime: file_mtime(&md),
        added_at: now(),
        mmproj_path: None,
        measured_tps: None,
    }))
}

/// Re-indexes every registered model folder and drops entries whose file is gone.
pub fn scan(db: &Db) -> Result<ScanReport> {
    let mut report = ScanReport::default();
    let existing = db.models()?;
    let dirs = db.model_dirs()?;
    report.scanned_dirs = dirs.len();

    for dir in &dirs {
        index_tree(db, Path::new(dir), 6, &existing, &mut report)?;
    }

    for m in &existing {
        if !Path::new(&m.path).is_file() {
            db.remove_model(&m.path)?;
            report.removed += 1;
        }
    }
    Ok(report)
}

/// Re-indexes the GGUF files directly inside `dir` (not subfolders).
///
/// Called before a model is loaded so that files added next to it since the
/// last full scan, such as an mmproj downloaded afterwards, are seen. Before
/// this, a projector added while RunLlama was running stayed unknown until a
/// restart and the model silently loaded without vision.
pub fn refresh_folder(db: &Db, dir: &Path) -> Result<ScanReport> {
    let mut report = ScanReport { scanned_dirs: 1, ..Default::default() };
    let existing = db.models()?;
    index_tree(db, dir, 1, &existing, &mut report)?;
    for m in existing.iter().filter(|m| Path::new(&m.path).parent() == Some(dir)) {
        if !Path::new(&m.path).is_file() {
            db.remove_model(&m.path)?;
            report.removed += 1;
        }
    }
    Ok(report)
}

fn index_tree(db: &Db, dir: &Path, depth: usize, existing: &[ModelRow], report: &mut ScanReport) -> Result<()> {
    {
        for entry in WalkDir::new(dir).max_depth(depth).follow_links(false).into_iter().flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.to_lowercase().ends_with(".gguf") || is_later_shard(&name) {
                continue;
            }
            let path = entry.path();
            let path_str = path.to_string_lossy().into_owned();
            let Ok(md) = entry.metadata() else { continue };
            report.found += 1;
            if let Some(old) = existing.iter().find(|m| m.path == path_str) {
                if old.mtime == file_mtime(&md) && old.size_bytes == md.len() {
                    continue;
                }
            }
            match row_from_file(path) {
                Ok(Some(row)) => {
                    let is_new = !existing.iter().any(|m| m.path == row.path);
                    db.upsert_model(&row)?;
                    if is_new {
                        report.added += 1;
                    }
                }
                Ok(None) => report.found -= 1,
                Err(e) => report.skipped.push(format!("{path_str}: {e}")),
            }
        }
    }
    Ok(())
}

/// Registers a single file chosen by the user (the file stays where it is).
pub fn import(db: &Db, path: &Path) -> Result<ModelRow> {
    if path.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("gguf")) != Some(true) {
        return Err(Error::Invalid("only .gguf files can be imported".into()));
    }
    let row = row_from_file(path)?.ok_or_else(|| Error::Invalid("file contains no tensors (vocabulary-only GGUF)".into()))?;
    db.upsert_model(&row)?;
    Ok(row)
}

fn common_prefix(a: &str, b: &str) -> usize {
    a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count()
}

/// Models with their matching mmproj (same folder) and latest measured speed.
pub fn list(db: &Db) -> Result<Vec<ModelRow>> {
    let mut rows = db.models()?;
    let speeds = db.measured_speeds()?;
    let all = rows.clone();
    for m in rows.iter_mut() {
        m.measured_tps = speeds.get(&m.path).copied();
        if m.is_mmproj {
            continue;
        }
        let dir = Path::new(&m.path).parent();
        let siblings: Vec<&ModelRow> = all.iter().filter(|o| Path::new(&o.path).parent() == dir).collect();
        let projectors: Vec<&&ModelRow> = siblings.iter().filter(|o| o.is_mmproj).collect();
        let llms = siblings.iter().filter(|o| !o.is_mmproj).count();
        let model_key = m.file_name.to_lowercase();
        let mut best: Option<(&ModelRow, usize)> = None;
        for p in &projectors {
            let key = p.file_name.to_lowercase().replace("mmproj-", "").replace("-mmproj", "");
            let score = common_prefix(&model_key, &key);
            if score >= 6 && best.map_or(true, |(_, s)| score > s) {
                best = Some((p, score));
            }
        }
        if best.is_none() && projectors.len() == 1 && llms == 1 {
            best = Some((projectors[0], 0));
        }
        m.mmproj_path = best.map(|(p, _)| p.path.clone());
    }
    Ok(rows)
}

/// Removes a model from the index and, when asked, deletes the file.
/// Only paths that are already indexed are accepted.
pub fn delete(db: &Db, path: &str, delete_file: bool) -> Result<()> {
    if db.model(path)?.is_none() {
        return Err(Error::Invalid("model is not in the index".into()));
    }
    if delete_file {
        let p = Path::new(path);
        if p.is_file() {
            std::fs::remove_file(p)?;
        }
    }
    db.remove_model(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shard_detection() {
        assert!(is_later_shard("model-00002-of-00005.gguf"));
        assert!(!is_later_shard("model-00001-of-00005.gguf"));
        assert!(!is_later_shard("Qwen3-4B-Instruct-2507-Q4_K_M.gguf"));
    }
}
