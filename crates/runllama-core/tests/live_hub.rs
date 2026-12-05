//! Live test against huggingface.co with a ~20 MB public model.
//! Run with: cargo test -p runllama-core --test live_hub -- --ignored --nocapture

use runllama_core::db::Db;
use runllama_core::hub::{self, DlConfig, Downloader};
use std::sync::Arc;
use std::time::{Duration, Instant};

const REPO: &str = "mradermacher/llama2.c-stories15M-GGUF";

async fn wait_for(dl: &Downloader, id: &str, states: &[&str], secs: u64) -> hub::DlTask {
    let start = Instant::now();
    loop {
        let t = dl.list().into_iter().find(|t| t.id == id).unwrap();
        if states.contains(&t.state.as_str()) {
            return t;
        }
        assert!(start.elapsed() < Duration::from_secs(secs), "timeout waiting for {states:?}, task is {t:?}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn search_list_download_pause_resume_verify() {
    let http = reqwest::Client::new();
    let found = hub::search(&http, "stories15M", "downloads", 20, None).await.unwrap();
    assert!(found.iter().any(|r| r.id == REPO), "search did not return {REPO}");

    let detail = hub::repo(&http, REPO, "main", None).await.unwrap();
    println!("{} files, {} options, arch {:?}", detail.files.len(), detail.options.len(), detail.architecture);
    let q4 = detail.files.iter().find(|f| f.quant.as_deref() == Some("Q4_K_M")).unwrap().clone();
    let q8 = detail.files.iter().find(|f| f.quant.as_deref() == Some("Q8_0")).unwrap().clone();
    assert!(q4.sha256.is_some() && q8.sha256.is_some());

    let dir = std::env::temp_dir().join(format!("runllama-hub-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = Arc::new(Db::open(&dir.join("t.db")).unwrap());
    let dl = Downloader::new(db.clone(), http.clone());
    // 4 MB/s over both files so pausing mid-way is reliable.
    dl.set_config(DlConfig { max_parallel: 2, limit_bps: 4 * 1024 * 1024, ..Default::default() });

    let rep = dl.enqueue(REPO, "main", &[q4.clone(), q8.clone()], &dir, &[], false).unwrap();
    assert_eq!(rep.added.len(), 2);
    let (a, b) = (rep.added[0].clone(), rep.added[1].clone());

    // Pause the first one part-way.
    let t0 = Instant::now();
    loop {
        let t = dl.list().into_iter().find(|t| t.id == a).unwrap();
        if t.downloaded > 3 * 1024 * 1024 {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(60), "no progress: {t:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let total: u64 = dl.list().iter().filter(|t| t.id == a || t.id == b).map(|t| t.downloaded).sum();
    let rate = total as f64 / t0.elapsed().as_secs_f64();
    println!("combined rate before pause: {:.2} MB/s (limit 4)", rate / 1048576.0);
    assert!(rate <= 4.0 * 1048576.0 * 1.15, "speed limit exceeded: {rate}");
    dl.pause(&a);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let paused = dl.list().into_iter().find(|t| t.id == a).unwrap();
    let part = std::fs::metadata(format!("{}.part", paused.dest)).unwrap().len();
    println!("paused at {} bytes (part file {part}) of {}", paused.downloaded, paused.size);
    assert_eq!(paused.state, "paused");
    assert!(part > 0 && part < q4.size);

    let other = wait_for(&dl, &b, &["done", "failed"], 120).await;
    assert_eq!(other.state, "done", "{other:?}");
    assert!(other.verified);

    // A fresh downloader (as after an app restart) resumes from the part file.
    drop(dl);
    let dl = Downloader::new(db.clone(), http.clone());
    dl.set_config(DlConfig { max_parallel: 2, limit_bps: 0, ..Default::default() });
    let restored = dl.list().into_iter().find(|t| t.id == a).unwrap();
    assert_eq!(restored.state, "paused");
    assert_eq!(restored.downloaded, part);
    dl.resume(&a);
    let done = wait_for(&dl, &a, &["done", "failed"], 120).await;
    assert_eq!(done.state, "done", "{done:?}");
    assert!(done.verified, "sha256 must have been checked");
    assert_eq!(std::fs::metadata(&done.dest).unwrap().len(), q4.size);
    assert!(!std::path::Path::new(&format!("{}.part", done.dest)).exists());

    // Same files again: skipped, nothing downloaded twice.
    let again = dl.enqueue(REPO, "main", &[q4.clone()], &dir, &[], false).unwrap();
    assert!(again.added.is_empty());
    assert_eq!(again.skipped[0].reason, "already_downloaded");
    // Already in the library under another folder.
    let lib = vec![(r"E:\elsewhere\llama2.c-stories15M.Q4_K_M.gguf".to_string(), q4.size)];
    let dir2 = dir.join("other-root");
    let dup = dl.enqueue(REPO, "main", &[q4.clone()], &dir2, &lib, false).unwrap();
    assert_eq!(dup.skipped[0].reason, "already_in_library");

    // Wrong checksum: rejected, nothing left behind.
    let mut bad = dl_file(&detail, "Q2_K");
    bad.sha256 = Some("0".repeat(64));
    let r = dl.enqueue(REPO, "main", &[bad], &dir, &[], false).unwrap();
    let failed = wait_for(&dl, &r.added[0], &["done", "failed"], 120).await;
    println!("bad checksum -> {:?}", failed.error);
    assert_eq!(failed.state, "failed");
    assert!(failed.error.unwrap().starts_with("sha256_mismatch"));
    assert!(!std::path::Path::new(&failed.dest).exists());

    // Cancel removes the partial file.
    dl.set_config(DlConfig { max_parallel: 2, limit_bps: 1024 * 1024, ..Default::default() });
    let c = dl.enqueue(REPO, "main", &[dl_file(&detail, "Q6_K")], &dir, &[], false).unwrap();
    let id = c.added[0].clone();
    wait_for(&dl, &id, &["running"], 30).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    dl.cancel(&id);
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let ct = dl.list().into_iter().find(|t| t.id == id).unwrap();
    assert_eq!(ct.state, "cancelled");
    assert!(!std::path::Path::new(&format!("{}.part", ct.dest)).exists(), "part file left after cancel");

    // Not enough space: refused before anything starts.
    let mut huge = dl_file(&detail, "F16");
    huge.size = u64::MAX / 4;
    let err = dl.enqueue(REPO, "main", &[huge], &dir, &[], false).unwrap_err().to_string();
    assert!(err.starts_with("insufficient_space"), "{err}");

    drop(dl);
    let _ = std::fs::remove_dir_all(&dir);
}

fn dl_file(d: &hub::RepoDetail, quant: &str) -> hub::RepoFile {
    d.files.iter().find(|f| f.quant.as_deref() == Some(quant)).unwrap().clone()
}
