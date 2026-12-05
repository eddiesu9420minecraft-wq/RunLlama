//! search, pull and downloads: the Hugging Face side, through the same
//! download manager (`runllama_core::hub::Downloader`) the desktop app uses.
//!
//! `pull` downloads in the foreground with a progress line. Ctrl+C pauses:
//! the partial file and its per-range progress stay on disk, and running the
//! same `pull` (or `runllama downloads resume`) continues where it stopped.

use crate::out::{self, note, AnyResult};
use runllama_core::db::Db;
use runllama_core::hub::{self, DlTask, Downloader, FileOption, RepoDetail};
use runllama_core::models;
use serde_json::json;
use std::io::{IsTerminal, Write};
use std::sync::Arc;
use std::time::Duration;

fn http() -> AnyResult<reqwest::Client> {
    Ok(reqwest::Client::builder().connect_timeout(Duration::from_secs(20)).build()?)
}

/// Access token for gated repositories, from the environment only. It is
/// never printed, logged or stored.
fn token() -> Option<String> {
    ["HF_TOKEN", "HUGGING_FACE_HUB_TOKEN", "RUNLLAMA_HF_TOKEN"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
}

pub async fn cmd_search(query: String, sort: String, limit: u32) -> AnyResult<()> {
    let found = hub::search(&http()?, &query, &sort, limit, token().as_deref()).await?;
    if out::json() {
        return out::print_json(&found);
    }
    if found.is_empty() {
        println!("No GGUF repositories match '{query}'.");
        return Ok(());
    }
    println!("{:<60} {:>11} {:>7}  {}", "REPOSITORY", "DOWNLOADS", "LIKES", "NOTES");
    for r in &found {
        let mut notes = Vec::new();
        if r.vision {
            notes.push("vision".to_string());
        }
        if r.gated != "false" {
            notes.push("gated (needs HF_TOKEN)".into());
        }
        println!("{:<60} {:>11} {:>7}  {}", r.id, r.downloads, r.likes, notes.join(", "));
    }
    note!("\nDownload with `runllama pull <repository>[:QUANT]`, e.g. `runllama pull {}:Q4_K_M`.", found[0].id);
    Ok(())
}

/// `owner/name`, `owner/name:QUANT`, `owner/name/path/file.gguf`, with an
/// optional `hf.co/` or `https://huggingface.co/` prefix.
#[derive(Debug, PartialEq)]
pub struct PullSpec {
    pub repo: String,
    pub quant: Option<String>,
    pub file: Option<String>,
}

pub fn parse_spec(spec: &str) -> Result<PullSpec, String> {
    let mut s = spec.trim();
    for p in ["https://huggingface.co/", "http://huggingface.co/", "huggingface.co/", "https://hf.co/", "hf.co/"] {
        if let Some(r) = s.strip_prefix(p) {
            s = r;
            break;
        }
    }
    let s = s.trim_end_matches('/');
    let (body, quant) = match s.rsplit_once(':') {
        Some((b, q)) if !q.contains('/') && !q.is_empty() => (b, Some(q.to_string())),
        _ => (s, None),
    };
    let parts: Vec<&str> = body.split('/').collect();
    if parts.len() < 2 {
        return Err(format!("'{spec}' is not a Hugging Face repository (expected owner/name[:QUANT])"));
    }
    let repo = format!("{}/{}", parts[0], parts[1]);
    if !hub::valid_repo(&repo) {
        return Err(format!("invalid repository id '{repo}'"));
    }
    let mut rest: Vec<&str> = parts[2..].to_vec();
    // Accept pasted browser URLs: owner/name/blob/main/file.gguf
    if rest.len() >= 2 && matches!(rest[0], "blob" | "resolve" | "tree") {
        rest.drain(..2);
    }
    let file = (!rest.is_empty()).then(|| rest.join("/"));
    Ok(PullSpec { repo, quant, file })
}

/// Picks what to download from a repository.
pub fn choose(detail: &RepoDetail, quant: Option<&str>, file: Option<&str>) -> Result<FileOption, String> {
    let models: Vec<&FileOption> = detail.options.iter().filter(|o| o.kind == "model").collect();
    let list = || models.iter().map(|o| format!("{} ({})", o.quant.clone().unwrap_or_else(|| o.label.clone()), out::human_bytes(o.size))).collect::<Vec<_>>().join(", ");
    if let Some(f) = file {
        return detail
            .options
            .iter()
            .find(|o| o.files.iter().any(|x| x == f) || o.key == f)
            .cloned()
            .ok_or_else(|| format!("{} has no file '{f}'", detail.id));
    }
    if models.is_empty() {
        return Err(format!("{} has no GGUF model files", detail.id));
    }
    if let Some(q) = quant {
        return models
            .iter()
            .find(|o| o.quant.as_deref().map(|x| x.eq_ignore_ascii_case(q)).unwrap_or(false))
            .map(|o| (*o).clone())
            .ok_or_else(|| format!("{} has no {q} file. Available: {}", detail.id, list()));
    }
    if models.len() == 1 {
        return Ok(models[0].clone());
    }
    // Same default as most tools: Q4_K_M, else the closest common 4-bit file, else the smallest.
    for q in ["Q4_K_M", "Q4_K_S", "IQ4_XS", "Q4_0", "Q5_K_M"] {
        if let Some(o) = models.iter().find(|o| o.quant.as_deref().map(|x| x.eq_ignore_ascii_case(q)).unwrap_or(false) && o.complete) {
            return Ok((*o).clone());
        }
    }
    Ok(models.iter().filter(|o| o.complete).min_by_key(|o| o.size).map(|o| (*o).clone()).unwrap_or_else(|| models[0].clone()))
}

fn library(db: &Db) -> AnyResult<Vec<(String, u64)>> {
    Ok(models::list(db)?.into_iter().map(|m| (m.path, m.size_bytes)).collect())
}

fn downloader(db: &Arc<Db>, segments: Option<u32>) -> AnyResult<Downloader> {
    let dl = Downloader::new(db.clone(), http()?);
    dl.set_token(token());
    if let Some(n) = segments {
        let mut c = dl.config();
        c.segments = n;
        // For this command only; the saved setting (shared with the app) stays.
        dl.set_session_config(c);
    }
    let d2 = db.clone();
    dl.set_on_done(move |t| hub::index_download(&d2, t));
    Ok(dl)
}

fn bar(done: u64, size: u64, width: usize) -> String {
    let f = if size == 0 { 1.0 } else { (done as f64 / size as f64).clamp(0.0, 1.0) };
    let n = (f * width as f64).round() as usize;
    format!("[{}{}] {:>5.1}%", "#".repeat(n), "-".repeat(width - n), f * 100.0)
}

/// Shows progress of `ids` until all are finished. Ctrl+C pauses them.
/// Returns the final tasks; `Err` when paused or failed.
async fn follow(dl: &Downloader, ids: &[String]) -> AnyResult<Vec<DlTask>> {
    let tty = std::io::stderr().is_terminal();
    let ctrlc = tokio::signal::ctrl_c();
    tokio::pin!(ctrlc);
    let mut last_line = std::time::Instant::now() - Duration::from_secs(10);
    loop {
        let tasks: Vec<DlTask> = dl.list().into_iter().filter(|t| ids.contains(&t.id)).collect();
        let size: u64 = tasks.iter().map(|t| t.size).sum();
        let done: u64 = tasks.iter().map(|t| t.downloaded).sum();
        let speed: f64 = tasks.iter().map(|t| t.speed_bps).sum();
        let state = if tasks.iter().any(|t| t.state == "verifying") { "verifying" } else if tasks.iter().any(|t| t.state == "running") { "downloading" } else { "waiting" };
        let finished = tasks.iter().all(|t| matches!(t.state.as_str(), "done" | "failed" | "cancelled" | "paused"));
        if out::json() {
            if last_line.elapsed() >= Duration::from_secs(1) || finished {
                println!("{}", json!({ "event": "progress", "state": state, "downloaded": done, "size": size, "speed_bps": speed }));
                last_line = std::time::Instant::now();
            }
        } else if !out::quiet() && (tty || last_line.elapsed() >= Duration::from_secs(5) || finished) {
            let eta = if speed > 0.0 { format!("{:.0}s left", size.saturating_sub(done) as f64 / speed) } else { String::new() };
            let line = format!("{} {} / {}  {}/s  {} {}", bar(done, size, 30), out::human_bytes(done), out::human_bytes(size), out::human_bytes(speed as u64), state, eta);
            if tty {
                eprint!("\r{line:<110}");
                let _ = std::io::stderr().flush();
            } else {
                eprintln!("{line}");
            }
            last_line = std::time::Instant::now();
        }
        if finished {
            if tty && !out::quiet() && !out::json() {
                eprintln!();
            }
            if let Some(t) = tasks.iter().find(|t| t.state == "failed") {
                let msg = t.error.clone().unwrap_or_default();
                let hint = if msg.contains("hub_auth") {
                    " (gated repository: accept its terms on huggingface.co and set HF_TOKEN)"
                } else if msg.starts_with("in_use") {
                    " (the desktop app or another runllama is downloading it)"
                } else {
                    ""
                };
                return Err(format!("download of {} failed: {msg}{hint}", t.file).into());
            }
            if tasks.iter().any(|t| t.state == "paused") {
                return Err("paused".into());
            }
            return Ok(tasks);
        }
        tokio::select! {
            _ = &mut ctrlc => {
                for id in ids {
                    dl.pause(id);
                }
                // Let the workers flush and record progress.
                for _ in 0..50 {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    if dl.list().iter().filter(|t| ids.contains(&t.id)).all(|t| t.state != "running" && t.state != "verifying") {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
                if tty && !out::quiet() {
                    eprintln!();
                }
                note!("Paused. Run the same command again (or `runllama downloads resume`) to continue where it stopped.");
                if out::json() {
                    println!("{}", json!({ "event": "paused", "ids": ids }));
                }
                std::process::exit(130);
            }
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn cmd_pull(db: Arc<Db>, spec: String, quant: Option<String>, file: Option<String>, no_mmproj: bool, segments: Option<u32>, force: bool, dry_run: bool) -> AnyResult<()> {
    let mut s = parse_spec(&spec)?;
    if quant.is_some() {
        s.quant = quant;
    }
    if file.is_some() {
        s.file = file;
    }
    let tok = token();
    note!("Looking up {} on Hugging Face ...", s.repo);
    let detail = hub::repo(&http()?, &s.repo, "main", tok.as_deref()).await.map_err(|e| {
        let m = e.to_string();
        if m.contains("hub_auth") {
            format!("{}: access denied (gated or private; set HF_TOKEN)", s.repo)
        } else if m.contains("hub_not_found") {
            format!("{}: repository not found", s.repo)
        } else {
            m
        }
    })?;
    let pick = choose(&detail, s.quant.as_deref(), s.file.as_deref())?;
    if !pick.complete {
        return Err(format!("{} is missing some of its parts on the Hub", pick.label).into());
    }
    let mut wanted: Vec<String> = pick.files.clone();
    // Vision models need their projector; take the F16 one (or the only one).
    let mmproj = detail.options.iter().filter(|o| o.kind == "mmproj").min_by_key(|o| if o.quant.as_deref() == Some("F16") { 0 } else { 1 });
    if pick.kind == "model" && !no_mmproj {
        if let Some(m) = mmproj {
            wanted.extend(m.files.clone());
        }
    }
    let files: Vec<hub::RepoFile> = detail.files.iter().filter(|f| wanted.contains(&f.path)).cloned().collect();
    let total: u64 = files.iter().map(|f| f.size).sum();
    note!("{}: {} ({}{})", detail.id, pick.label, out::human_bytes(total), if files.len() > 1 { format!(", {} files", files.len()) } else { String::new() });
    if dry_run {
        return out::print_json(&json!({ "repo": detail.id, "option": pick, "files": files, "size": total }));
    }
    let root = hub::download_root(&db);
    let dl = downloader(&db, segments)?;
    let rep = dl.enqueue(&detail.id, "main", &files, &root, &library(&db)?, force).map_err(|e| {
        let m = e.to_string();
        match m.strip_prefix("insufficient_space:") {
            Some(rest) => {
                let v: Vec<u64> = rest.split(':').filter_map(|x| x.parse().ok()).collect();
                format!("not enough disk space in {}: need {}, free {}", root.display(), out::human_bytes(*v.first().unwrap_or(&0)), out::human_bytes(*v.get(1).unwrap_or(&0)))
            }
            None => m,
        }
    })?;
    let mut ids = rep.added.clone();
    let mut paths = Vec::new();
    for sk in &rep.skipped {
        match sk.reason.as_str() {
            "already_queued" => {
                // Paused or interrupted earlier: continue it.
                if let Some(t) = dl.list().into_iter().find(|t| Some(&t.dest) == sk.path.as_ref() && matches!(t.state.as_str(), "paused" | "failed" | "queued")) {
                    if hub::locked_elsewhere(&t.dest) {
                        return Err(format!("{} is being downloaded by the desktop app or another runllama", t.file).into());
                    }
                    note!("Resuming {} from {}.", t.file, out::human_bytes(t.downloaded));
                    dl.resume(&t.id);
                    ids.push(t.id);
                } else if let Some(p) = &sk.path {
                    if hub::locked_elsewhere(p) {
                        return Err(format!("{} is being downloaded by the desktop app or another runllama", sk.file).into());
                    }
                }
            }
            _ => {
                note!("{} is already downloaded: {}", sk.file, sk.path.clone().unwrap_or_default());
                paths.extend(sk.path.clone());
            }
        }
    }
    let tasks = if ids.is_empty() { Vec::new() } else { follow(&dl, &ids).await? };
    paths.extend(tasks.iter().map(|t| t.dest.clone()));
    // Make sure the library knows the files even if they were skipped.
    for p in &paths {
        if let Some(dir) = std::path::Path::new(p).parent() {
            let _ = models::refresh_folder(&db, dir);
        }
    }
    let main_file = paths.iter().find(|p| !p.to_lowercase().contains("mmproj")).cloned();
    if out::json() {
        out::print_json(&json!({ "status": "done", "repo": detail.id, "files": paths, "model": main_file, "tasks": tasks }))?;
    } else {
        for t in &tasks {
            println!("Downloaded {} ({}{})", t.dest, out::human_bytes(t.size), if t.verified { ", SHA-256 verified" } else { "" });
        }
        if let Some(m) = main_file {
            let name = std::path::Path::new(&m).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            note!("Run it with `runllama run {name}`.");
        }
    }
    Ok(())
}

pub fn cmd_downloads_list(db: &Db) -> AnyResult<()> {
    let tasks = hub::stored_tasks(db);
    let rows: Vec<serde_json::Value> = tasks
        .iter()
        .map(|t| {
            let active_elsewhere = matches!(t.state.as_str(), "running" | "queued" | "verifying") && hub::locked_elsewhere(&t.dest);
            let downloaded = if t.state == "done" { t.size } else { hub::partial_bytes(&t.dest, t.size) };
            json!({ "id": t.id, "repo": t.repo, "file": t.file, "dest": t.dest, "size": t.size, "downloaded": downloaded,
                    "state": if active_elsewhere { "running" } else if matches!(t.state.as_str(), "running" | "queued" | "verifying") { "paused" } else { t.state.as_str() },
                    "error": t.error, "verified": t.verified, "created_at": t.created_at, "finished_at": t.finished_at })
        })
        .collect();
    if out::json() {
        return out::print_json(&rows);
    }
    if rows.is_empty() {
        println!("No downloads.");
        return Ok(());
    }
    println!("{:<8} {:<10} {:>18}  {}", "ID", "STATE", "PROGRESS", "FILE");
    for r in &rows {
        let size = r["size"].as_u64().unwrap_or(0);
        let done = r["downloaded"].as_u64().unwrap_or(0);
        println!(
            "{:<8} {:<10} {:>18}  {}/{}",
            &r["id"].as_str().unwrap_or("")[..8.min(r["id"].as_str().unwrap_or("").len())],
            r["state"].as_str().unwrap_or(""),
            format!("{} / {}", out::human_bytes(done), out::human_bytes(size)),
            r["repo"].as_str().unwrap_or(""),
            r["file"].as_str().unwrap_or("")
        );
    }
    Ok(())
}

fn find_ids(dl: &Downloader, id: &str, states: &[&str]) -> AnyResult<Vec<DlTask>> {
    let all: Vec<DlTask> = dl.list().into_iter().filter(|t| states.contains(&t.state.as_str())).collect();
    let hits: Vec<DlTask> = if id == "all" { all } else { all.into_iter().filter(|t| t.id.starts_with(id)).collect() };
    if hits.is_empty() {
        return Err(format!("no download matches '{id}' (see `runllama downloads`)").into());
    }
    Ok(hits)
}

pub async fn cmd_downloads_resume(db: Arc<Db>, id: String, segments: Option<u32>) -> AnyResult<()> {
    let dl = downloader(&db, segments)?;
    let hits = find_ids(&dl, &id, &["paused", "failed", "queued"])?;
    let mut ids = Vec::new();
    for t in hits {
        if hub::locked_elsewhere(&t.dest) {
            note!("Skipping {}: the desktop app or another runllama is downloading it.", t.file);
            continue;
        }
        dl.resume(&t.id);
        ids.push(t.id);
    }
    if ids.is_empty() {
        return Ok(());
    }
    let tasks = follow(&dl, &ids).await?;
    if out::json() {
        return out::print_json(&json!({ "status": "done", "tasks": tasks }));
    }
    for t in &tasks {
        println!("Downloaded {}", t.dest);
    }
    Ok(())
}

pub async fn cmd_downloads_cancel(db: Arc<Db>, id: String) -> AnyResult<()> {
    let dl = downloader(&db, None)?;
    let hits = find_ids(&dl, &id, &["paused", "failed", "queued"])?;
    for t in &hits {
        if hub::locked_elsewhere(&t.dest) {
            note!("Skipping {}: it is downloading in another RunLlama process; cancel it there.", t.file);
            continue;
        }
        dl.cancel(&t.id);
        note!("Cancelled {} (partial file deleted).", t.file);
    }
    // cancel() deletes the partial file on a helper thread.
    tokio::time::sleep(Duration::from_millis(600)).await;
    if out::json() {
        out::print_json(&json!({ "cancelled": hits.iter().map(|t| &t.id).collect::<Vec<_>>() }))?;
    }
    Ok(())
}

pub fn cmd_downloads_clear(db: Arc<Db>) -> AnyResult<()> {
    let dl = downloader(&db, None)?;
    let mut n = 0;
    for t in dl.list() {
        if matches!(t.state.as_str(), "done" | "cancelled" | "failed") && dl.remove(&t.id) {
            n += 1;
        }
    }
    if out::json() {
        return out::print_json(&json!({ "removed": n }));
    }
    println!("Removed {n} finished, failed or cancelled entr{} from the list (files kept).", if n == 1 { "y" } else { "ies" });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_parse_like_people_type_them() {
        let p = parse_spec("mradermacher/llama2.c-stories15M-GGUF:Q4_K_M").unwrap();
        assert_eq!((p.repo.as_str(), p.quant.as_deref(), p.file.as_deref()), ("mradermacher/llama2.c-stories15M-GGUF", Some("Q4_K_M"), None));
        let p = parse_spec("hf.co/unsloth/Qwen3-4B-GGUF").unwrap();
        assert_eq!((p.repo.as_str(), p.quant), ("unsloth/Qwen3-4B-GGUF", None));
        let p = parse_spec("https://huggingface.co/a/b/blob/main/sub/x-Q8_0.gguf").unwrap();
        assert_eq!((p.repo.as_str(), p.file.as_deref()), ("a/b", Some("sub/x-Q8_0.gguf")));
        let p = parse_spec("a/b/x.gguf").unwrap();
        assert_eq!(p.file.as_deref(), Some("x.gguf"));
        assert!(parse_spec("justaname").is_err());
        assert!(parse_spec("../x/y").is_err());
    }

    fn detail(files: &[(&str, u64)]) -> RepoDetail {
        let f: Vec<hub::RepoFile> = files
            .iter()
            .map(|(p, s)| hub::RepoFile {
                path: p.to_string(),
                size: *s,
                sha256: None,
                kind: if p.contains("mmproj") { "mmproj".into() } else { "model".into() },
                quant: hub::quant_of(p),
                shard: None,
            })
            .collect();
        RepoDetail { id: "a/b".into(), revision: "main".into(), gated: "false".into(), license: None, architecture: None, params: None, context_length: None, vision: false, options: hub::file_options(&f), files: f }
    }

    #[test]
    fn default_pick_prefers_q4_k_m() {
        let d = detail(&[("m-Q8_0.gguf", 80), ("m-Q4_K_M.gguf", 40), ("m-Q2_K.gguf", 20), ("mmproj-F16.gguf", 5)]);
        assert_eq!(choose(&d, None, None).unwrap().quant.as_deref(), Some("Q4_K_M"));
        assert_eq!(choose(&d, Some("q8_0"), None).unwrap().quant.as_deref(), Some("Q8_0"));
        assert!(choose(&d, Some("Q6_K"), None).unwrap_err().contains("Available"));
        assert_eq!(choose(&d, None, Some("m-Q2_K.gguf")).unwrap().quant.as_deref(), Some("Q2_K"));
        let d = detail(&[("m-Q8_0.gguf", 80), ("m-Q6_K.gguf", 60)]);
        assert_eq!(choose(&d, None, None).unwrap().quant.as_deref(), Some("Q6_K"));
    }

    #[test]
    fn progress_bar_is_bounded() {
        assert!(bar(50, 100, 10).starts_with("[#####-----]"));
        assert!(bar(200, 100, 10).contains("100.0%"));
        assert!(bar(0, 0, 4).contains("100.0%"));
    }
}
