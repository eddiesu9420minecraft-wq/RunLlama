//! Registry of running llama-server instances, shared by every RunLlama
//! process (desktop app and CLI) that uses the same data directory.
//!
//! Each loaded model writes one small file, `<data>/instances/<pid>.json`,
//! when it becomes ready and removes it when it is unloaded. Another process
//! reads the folder to find a model that is already loaded and uses that
//! instance instead of loading the model a second time.
//!
//! The file also holds the instance's API key, because llama-server only
//! accepts requests that carry it. The key is never part of [`Instance`]
//! (what `ps`, `status` and `--json` print); it is read separately with
//! [`key_for`]. On Unix the file is created with mode 0600. On Windows the
//! folder sits in the user's profile, which other users cannot read.

use crate::server::{LaunchParams, ServerInfo};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Owner {
    /// `gui` (runllama-desktop), `cli` (runllama) or `other`.
    pub kind: String,
    pub pid: u32,
}

/// What other processes may know about a loaded model. Contains no secret.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Instance {
    /// llama-server process id.
    pub pid: u32,
    pub model_path: String,
    pub model_name: String,
    pub host: String,
    pub port: u16,
    pub base_url: String,
    pub owner: Owner,
    pub n_ctx: Option<u32>,
    pub offloaded_layers: Option<String>,
    pub multimodal: bool,
    pub has_api_key: bool,
    pub started_at: String,
    pub load_ms: Option<u64>,
    /// Launch parameters without the API key.
    pub params: LaunchParams,
}

#[derive(Serialize, Deserialize)]
struct Record {
    instance: Instance,
    #[serde(default)]
    key: Option<String>,
}

pub fn dir() -> PathBuf {
    crate::paths::data_dir().join("instances")
}

fn file_in(d: &Path, pid: u32) -> PathBuf {
    d.join(format!("{pid}.json"))
}

fn file_for(pid: u32) -> PathBuf {
    file_in(&dir(), pid)
}

/// `gui` for the desktop app, `cli` for the command line tool.
pub fn owner_kind() -> String {
    let stem = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    owner_kind_of(&stem).to_string()
}

fn owner_kind_of(exe_stem: &str) -> &'static str {
    if exe_stem.contains("desktop") || exe_stem == "runllama-app" {
        "gui"
    } else if exe_stem == "runllama" || exe_stem.starts_with("runllama-cli") {
        "cli"
    } else {
        "other"
    }
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        use std::io::Write;
        let mut f = o.open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

/// Records a ready instance owned by this process. Errors are ignored by the
/// caller: a missing record only means other processes cannot reuse it.
pub fn register(info: &ServerInfo, api_key: Option<&str>) -> std::io::Result<()> {
    register_in(&dir(), info, api_key)
}

fn register_in(d: &Path, info: &ServerInfo, api_key: Option<&str>) -> std::io::Result<()> {
    std::fs::create_dir_all(d)?;
    let mut params = info.params.clone();
    params.api_key = None;
    let rec = Record {
        instance: Instance {
            pid: info.pid,
            model_path: info.model_path.clone(),
            model_name: info.model_name.clone(),
            host: info.host.clone(),
            port: info.port,
            base_url: info.base_url.clone(),
            owner: Owner { kind: owner_kind(), pid: std::process::id() },
            n_ctx: info.n_ctx,
            offloaded_layers: info.offloaded_layers.clone(),
            multimodal: info.multimodal,
            has_api_key: api_key.is_some(),
            started_at: info.started_at.clone(),
            load_ms: info.load_ms,
            params,
        },
        key: api_key.map(str::to_string),
    };
    let text = serde_json::to_string_pretty(&rec).map_err(std::io::Error::other)?;
    write_private(&file_in(d, info.pid), &text)
}

pub fn unregister(pid: u32) {
    let _ = std::fs::remove_file(file_for(pid));
}

fn read(path: &Path) -> Option<Record> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn is_llama_server(sys: &sysinfo::System, pid: u32) -> bool {
    sys.process(sysinfo::Pid::from_u32(pid))
        .map(|p| p.name().to_string_lossy().to_lowercase().contains("llama-server"))
        .unwrap_or(false)
}

fn records() -> Vec<Record> {
    records_in(&dir())
}

fn records_in(d: &Path) -> Vec<Record> {
    let Ok(rd) = std::fs::read_dir(d) else { return vec![] };
    let files: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false))
        .collect();
    if files.is_empty() {
        return vec![];
    }
    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    let mut out = Vec::new();
    for f in files {
        match read(&f) {
            // The process is gone (crash, reboot) or the pid now belongs to
            // something else: the record is stale.
            Some(r) if is_llama_server(&sys, r.instance.pid) => out.push(r),
            _ => {
                let _ = std::fs::remove_file(&f);
            }
        }
    }
    out.sort_by(|a, b| a.instance.started_at.cmp(&b.instance.started_at));
    out
}

/// Every running instance, oldest first. Stale records are removed.
pub fn list() -> Vec<Instance> {
    records().into_iter().map(|r| r.instance).collect()
}

/// The API key of a running instance, for talking to it. Never print it.
pub fn key_for(pid: u32) -> Option<String> {
    read(&file_for(pid)).and_then(|r| r.key)
}

fn same_path(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.replace('/', "\\").eq_ignore_ascii_case(&b.replace('/', "\\"))
    } else {
        a == b
    }
}

/// An instance of `model_path` owned by another process, if one is running.
pub fn loaded_elsewhere(model_path: &str) -> Option<Instance> {
    let me = std::process::id();
    list().into_iter().find(|i| i.owner.pid != me && same_path(&i.model_path, model_path))
}

/// Any running instance of `model_path`, including this process's own.
pub fn find_model(model_path: &str) -> Option<Instance> {
    list().into_iter().find(|i| same_path(&i.model_path, model_path))
}

/// Stops a running instance by killing its llama-server and removes its
/// record. The owning process notices the exit on its own.
pub fn kill(pid: u32) -> bool {
    let mut sys = sysinfo::System::new();
    let spid = sysinfo::Pid::from_u32(pid);
    sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[spid]), true);
    let killed = match sys.process(spid) {
        Some(p) if p.name().to_string_lossy().to_lowercase().contains("llama-server") => p.kill(),
        _ => false,
    };
    if killed {
        // Wait (up to 10 s) until the process is really gone and its memory freed.
        for _ in 0..100 {
            sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[spid]), true);
            if sys.process(spid).is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    unregister(pid);
    killed
}

/// Is a process with this pid running at all.
pub fn process_alive(pid: u32) -> bool {
    let mut sys = sysinfo::System::new();
    let spid = sysinfo::Pid::from_u32(pid);
    sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[spid]), true);
    sys.process(spid).is_some()
}

/// Process ids of running RunLlama desktop apps.
pub fn gui_pids() -> Vec<u32> {
    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    sys.processes()
        .iter()
        .filter(|(_, p)| p.name().to_string_lossy().to_lowercase().starts_with("runllama-desktop"))
        .map(|(pid, _)| pid.as_u32())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_kinds() {
        assert_eq!(owner_kind_of("runllama-desktop"), "gui");
        assert_eq!(owner_kind_of("runllama"), "cli");
        assert_eq!(owner_kind_of("cargo"), "other");
    }

    #[test]
    fn paths_compare_like_the_os() {
        assert!(same_path("a/b.gguf", "a/b.gguf"));
        if cfg!(windows) {
            assert!(same_path("C:/M/a.GGUF", "c:\\m\\a.gguf"));
        }
    }

    #[test]
    fn records_never_expose_the_key_and_stale_ones_vanish() {
        let tmp = std::env::temp_dir().join(format!("rl-inst-{}", uuid::Uuid::new_v4().simple()));
        // A pid that is certainly not llama-server: this test process.
        let info = ServerInfo {
            pid: std::process::id(),
            host: "127.0.0.1".into(),
            port: 1,
            base_url: "http://127.0.0.1:1".into(),
            model_path: "m.gguf".into(),
            model_name: "m".into(),
            server_exe: String::new(),
            command_line: String::new(),
            status: "ready".into(),
            load_ms: None,
            n_ctx: None,
            offloaded_layers: None,
            multimodal: false,
            has_api_key: true,
            started_at: "x".into(),
            params: LaunchParams { api_key: Some("secret-key".into()), ..Default::default() },
        };
        register_in(&tmp, &info, Some("secret-key")).unwrap();
        let rec = read(&file_in(&tmp, info.pid)).unwrap();
        assert_eq!(rec.key.as_deref(), Some("secret-key"));
        let public = serde_json::to_string(&rec.instance).unwrap();
        assert!(!public.contains("secret-key"));
        // Not a llama-server process, so list() treats it as stale and deletes it.
        assert!(records_in(&tmp).is_empty());
        assert!(!file_in(&tmp, info.pid).exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
