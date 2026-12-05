//! status, update and path.

use crate::out::{self, note, AnyResult};
use runllama_core::db::Db;
use runllama_core::{hub, instances, models, paths, runtime, update};
use serde_json::json;

pub fn cmd_status(db: &Db) -> AnyResult<()> {
    let inst = instances::list();
    let gui = instances::gui_pids();
    let tasks = hub::stored_tasks(db);
    let active: Vec<&hub::DlTask> = tasks.iter().filter(|t| matches!(t.state.as_str(), "running" | "queued" | "verifying") && hub::locked_elsewhere(&t.dest)).collect();
    let paused = tasks.iter().filter(|t| matches!(t.state.as_str(), "paused" | "failed") || (matches!(t.state.as_str(), "running" | "queued" | "verifying") && !hub::locked_elsewhere(&t.dest))).count();
    let model_count = models::list(db).map(|m| m.iter().filter(|m| !m.is_mmproj).count()).unwrap_or(0);
    let server = runtime::server_exe(db).map(|p| p.display().to_string());
    let v = json!({
        "version": runllama_core::VERSION,
        "data_dir": paths::data_dir(),
        "database": paths::db_path(),
        "llama_server": server.as_ref().ok(),
        "llama_server_error": server.as_ref().err().map(|e| e.to_string()),
        "models": model_count,
        "download_dir": hub::download_root(db),
        "desktop_app_running": !gui.is_empty(),
        "desktop_app_pids": gui,
        "loaded": inst,
        "downloads_active": active.len(),
        "downloads_paused": paused,
        "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
    });
    if out::json() {
        return out::print_json(&v);
    }
    println!("RunLlama {}  ({})", runllama_core::VERSION, v["platform"].as_str().unwrap_or(""));
    println!("Data directory : {}", paths::data_dir().display());
    println!("Database       : {}", paths::db_path().display());
    println!("Downloads to   : {}", hub::download_root(db).display());
    match &server {
        Ok(p) => println!("llama-server   : {p}"),
        Err(e) => println!("llama-server   : not found ({e})"),
    }
    println!("Models         : {model_count} in the library");
    println!("Desktop app    : {}", if gui.is_empty() { "not running".to_string() } else { format!("running (pid {})", gui.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(", ")) });
    if inst.is_empty() {
        println!("Loaded models  : none");
    } else {
        println!("Loaded models  :");
        for i in &inst {
            println!("  {}  {}  [{} pid {}]", i.model_name, i.base_url, i.owner.kind, i.owner.pid);
        }
    }
    println!("Downloads      : {} active, {} paused or failed", active.len(), paused);
    Ok(())
}

pub async fn cmd_update(stable_only: bool) -> AnyResult<()> {
    let http = reqwest::Client::builder().build()?;
    let c = update::check(&http, !stable_only).await?;
    if out::json() {
        return out::print_json(&c);
    }
    println!("Installed: RunLlama {}", c.current);
    match &c.latest {
        None => println!("No published release was found at {}.", c.releases_url),
        Some(l) if c.update_available => {
            println!("Available: RunLlama {} ({}{})", l.version, if l.prerelease { "pre-release, " } else { "" }, l.published_at.clone().unwrap_or_default());
            println!("\nRunLlama does not download or replace itself. To update:");
            println!("  1. Open {}", if l.url.is_empty() { &c.releases_url } else { &l.url });
            println!("  2. Download the installer (RunLlama_<version>_x64-setup.exe) or the portable zip,");
            println!("     and check it against SHA256SUMS.txt.");
            println!("  3. Close RunLlama (and `runllama stop` anything the CLI started), then run the installer.");
            println!("     Your models, settings and chats stay where they are.");
        }
        Some(l) => println!("You have the newest release ({}).", l.tag),
    }
    Ok(())
}

// ---- PATH --------------------------------------------------------------------

fn exe_dir() -> AnyResult<std::path::PathBuf> {
    let exe = std::env::current_exe()?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let dir = exe.parent().ok_or("cannot tell where runllama is installed")?.to_path_buf();
    let s = dir.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    Ok(std::path::PathBuf::from(s))
}

/// Entries of a PATH string equal to `dir` (case-insensitive on Windows,
/// trailing separators ignored).
pub fn path_contains(path: &str, dir: &str, sep: char) -> bool {
    let norm = |s: &str| {
        let t = s.trim().trim_matches('"').trim_end_matches(['\\', '/']).to_string();
        if cfg!(windows) { t.to_lowercase() } else { t }
    };
    let d = norm(dir);
    path.split(sep).any(|e| !e.trim().is_empty() && norm(e) == d)
}

/// `path` with `dir` appended (unless present) or removed. Every other entry
/// is kept exactly as it was, empty ones included.
pub fn path_edit(path: &str, dir: &str, sep: char, add: bool) -> String {
    if add {
        if path_contains(path, dir, sep) {
            return path.to_string();
        }
        if path.is_empty() || path.ends_with(sep) {
            return format!("{path}{dir}");
        }
        return format!("{path}{sep}{dir}");
    }
    let kept: Vec<&str> = path.split(sep).filter(|e| e.trim().is_empty() || !path_contains(e, dir, sep)).collect();
    kept.join(&sep.to_string())
}

#[cfg(windows)]
mod user_path {
    use winreg::enums::{RegType, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE};
    use winreg::{RegKey, RegValue};

    /// The user's own PATH (HKCU\Environment\Path) and its registry type.
    pub fn read() -> std::io::Result<(String, RegType)> {
        let env = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags("Environment", KEY_READ)?;
        match env.get_raw_value("Path") {
            Ok(v) => {
                let words: Vec<u16> = v.bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                let s = String::from_utf16_lossy(&words).trim_end_matches('\0').to_string();
                Ok((s, v.vtype))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((String::new(), RegType::REG_EXPAND_SZ)),
            Err(e) => Err(e),
        }
    }

    pub fn write(value: &str, vtype: RegType) -> std::io::Result<()> {
        let env = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags("Environment", KEY_READ | KEY_WRITE)?;
        let mut bytes: Vec<u8> = value.encode_utf16().chain(std::iter::once(0)).flat_map(|w| w.to_le_bytes()).collect();
        if bytes.is_empty() {
            bytes = vec![0, 0];
        }
        // Keep REG_EXPAND_SZ so entries like %USERPROFILE%\bin keep working.
        let vtype = if matches!(vtype, RegType::REG_SZ | RegType::REG_EXPAND_SZ) { vtype } else { RegType::REG_EXPAND_SZ };
        env.set_raw_value("Path", &RegValue { bytes: bytes.into(), vtype })?;
        broadcast();
        Ok(())
    }

    /// Tells Explorer and new terminals that the environment changed.
    fn broadcast() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE};
        let name: Vec<u16> = "Environment\0".encode_utf16().collect();
        let mut result = 0usize;
        unsafe {
            SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, name.as_ptr() as isize, SMTO_ABORTIFHUNG, 2000, &mut result);
        }
    }
}

pub fn cmd_path(action: &str) -> AnyResult<()> {
    let dir = exe_dir()?;
    let dir_s = dir.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        let (cur, vtype) = user_path::read()?;
        let present = path_contains(&cur, &dir_s, ';');
        match action {
            "status" => {
                if out::json() {
                    out::print_json(&json!({ "dir": dir_s, "in_user_path": present }))?;
                } else {
                    println!("{} is {}in your user PATH.", dir_s, if present { "" } else { "not " });
                }
                if !present {
                    std::process::exit(1);
                }
            }
            "add" => {
                if present {
                    note!("Already in your user PATH: {dir_s}");
                } else {
                    user_path::write(&path_edit(&cur, &dir_s, ';', true), vtype)?;
                    note!("Added {dir_s} to your user PATH. Open a new terminal to use `runllama`.");
                }
            }
            "remove" => {
                if present {
                    user_path::write(&path_edit(&cur, &dir_s, ';', false), vtype)?;
                    note!("Removed {dir_s} from your user PATH.");
                } else {
                    note!("Not in your user PATH: {dir_s}");
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        // On macOS and Linux: a symlink in ~/.local/bin (no root needed).
        let home = std::env::var_os("HOME").ok_or("HOME is not set")?;
        let bin = std::path::Path::new(&home).join(".local").join("bin");
        let link = bin.join("runllama");
        let exe = std::env::current_exe()?;
        let ours = std::fs::read_link(&link).map(|t| t == exe).unwrap_or(false);
        let in_path = std::env::var("PATH").map(|p| path_contains(&p, &bin.to_string_lossy(), ':')).unwrap_or(false);
        match action {
            "status" => {
                if out::json() {
                    out::print_json(&json!({ "dir": dir_s, "link": link, "linked": ours, "bin_in_path": in_path }))?;
                } else {
                    println!("{} {}", link.display(), if ours { "points to this runllama" } else { "is not set up" });
                }
                if !ours {
                    std::process::exit(1);
                }
            }
            "add" => {
                std::fs::create_dir_all(&bin)?;
                if link.symlink_metadata().is_ok() && !ours {
                    return Err(format!("{} already exists and points elsewhere; remove it first", link.display()).into());
                }
                if !ours {
                    std::os::unix::fs::symlink(&exe, &link)?;
                }
                note!("Linked {} -> {}", link.display(), exe.display());
                if !in_path {
                    note!("Add {} to PATH in your shell profile (e.g. export PATH=\"$HOME/.local/bin:$PATH\").", bin.display());
                }
            }
            "remove" => {
                if ours {
                    std::fs::remove_file(&link)?;
                    note!("Removed {}", link.display());
                } else {
                    note!("Nothing to remove.");
                }
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_editing_keeps_other_entries() {
        let p = r"C:\Windows;%USERPROFILE%\bin;C:\Tools\";
        assert!(path_contains(p, r"C:\Tools", ';'));
        let added = path_edit(p, r"C:\Apps\RunLlama", ';', true);
        assert_eq!(added, r"C:\Windows;%USERPROFILE%\bin;C:\Tools\;C:\Apps\RunLlama");
        assert_eq!(path_edit(&added, r"C:\Apps\RunLlama", ';', true), added);
        assert_eq!(path_edit(&added, r"C:\Apps\RunLlama\", ';', false), r"C:\Windows;%USERPROFILE%\bin;C:\Tools\");
        assert_eq!(path_edit("", "/x", ':', true), "/x");
        assert_eq!(path_edit("a;;b;", "c", ';', true), "a;;b;c");
        assert_eq!(path_edit("a;;c;b", "c", ';', false), "a;;b");
        if cfg!(windows) {
            assert!(path_contains(r"c:\apps\runllama", r"C:\Apps\RunLlama", ';'));
        }
    }
}
