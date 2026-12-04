//! Detection of software that is already installed (llama.cpp, Ollama,
//! ComfyUI) and of folders that already contain GGUF models, so nothing is
//! downloaded twice.

use crate::quiet_command;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlamaInstall {
    pub dir: String,
    pub server_exe: String,
    /// Compute backends found next to the executable (by library presence).
    pub backends: Vec<String>,
    pub modified: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub total_mib: u64,
    pub free_mib: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlamaProbe {
    pub version: String,
    pub devices: Vec<DeviceInfo>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Discovery {
    pub llama: Vec<LlamaInstall>,
    pub ollama_exe: Option<String>,
    pub ollama_models_dir: Option<String>,
    pub comfyui_dirs: Vec<String>,
    /// Folders that directly contain at least one sizeable `.gguf` file.
    pub gguf_dirs: Vec<String>,
}

const SERVER_NAMES: &[&str] = &["llama-server.exe", "llama-server"];
const SKIP_DIRS: &[&str] = &[
    "windows", "program files", "program files (x86)", "programdata", "$recycle.bin",
    "system volume information", "node_modules", ".git", "appdata", "target", "__pycache__",
    ".venv", "venv", "site-packages", "recovery", "msocache", "perflogs",
];

fn mtime(p: &Path) -> i64 {
    std::fs::metadata(p)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn describe_install(server_exe: &Path) -> Option<LlamaInstall> {
    if !server_exe.is_file() {
        return None;
    }
    let dir = server_exe.parent()?;
    let has = |names: &[&str]| names.iter().any(|n| dir.join(n).exists());
    let mut backends = Vec::new();
    if has(&["ggml-cuda.dll", "libggml-cuda.so"]) {
        backends.push("CUDA".to_string());
    }
    if has(&["ggml-vulkan.dll", "libggml-vulkan.so", "libggml-vulkan.dylib"]) {
        backends.push("Vulkan".to_string());
    }
    if has(&["libggml-metal.dylib"]) || cfg!(target_os = "macos") {
        backends.push("Metal".to_string());
    }
    backends.push("CPU".to_string());
    Some(LlamaInstall {
        dir: dir.to_string_lossy().into_owned(),
        server_exe: server_exe.to_string_lossy().into_owned(),
        backends,
        modified: mtime(server_exe),
    })
}

fn search_roots() -> Vec<(PathBuf, usize)> {
    let mut roots: Vec<(PathBuf, usize)> = Vec::new();
    if let Some(home) = dirs::home_dir() {
        for sub in ["Desktop", "Downloads", "Documents", ".lmstudio", ".cache/lm-studio", "models", "llama.cpp"] {
            roots.push((home.join(sub), 4));
        }
    }
    #[cfg(windows)]
    for letter in b'C'..=b'Z' {
        let root = PathBuf::from(format!("{}:\\", letter as char));
        if root.exists() {
            roots.push((root, 4));
        }
    }
    #[cfg(not(windows))]
    for p in ["/opt", "/usr/local/bin", "/usr/local/share"] {
        roots.push((PathBuf::from(p), 3));
    }
    roots
}

fn which(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for n in names {
            let p = dir.join(n);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Walks common locations (bounded depth, system folders skipped) looking for
/// llama-server binaries, ComfyUI checkouts and GGUF model folders.
/// This only reads directory listings; nothing is executed or modified.
pub fn discover() -> Discovery {
    let mut servers: BTreeSet<PathBuf> = BTreeSet::new();
    let mut comfy: BTreeSet<String> = BTreeSet::new();
    let mut gguf_dirs: BTreeSet<String> = BTreeSet::new();

    if let Some(p) = which(SERVER_NAMES) {
        servers.insert(p);
    }

    for (root, depth) in search_roots() {
        if !root.is_dir() {
            continue;
        }
        let walker = WalkDir::new(&root)
            .max_depth(depth)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                if e.depth() == 0 || !e.file_type().is_dir() {
                    return true;
                }
                let name = e.file_name().to_string_lossy().to_lowercase();
                !SKIP_DIRS.contains(&name.as_str()) && !name.starts_with('$')
            });
        for entry in walker.flatten() {
            let ft = entry.file_type();
            let name = entry.file_name().to_string_lossy();
            if ft.is_file() {
                let lower = name.to_lowercase();
                if SERVER_NAMES.contains(&lower.as_str()) {
                    servers.insert(entry.path().to_path_buf());
                } else if lower.ends_with(".gguf") {
                    let big = entry.metadata().map(|m| m.len() > 50 * 1024 * 1024).unwrap_or(false);
                    if big {
                        if let Some(parent) = entry.path().parent() {
                            gguf_dirs.insert(parent.to_string_lossy().into_owned());
                        }
                    }
                } else if lower == "main.py" {
                    if let Some(parent) = entry.path().parent() {
                        if parent.join("comfy").is_dir() && parent.join("nodes.py").is_file() {
                            comfy.insert(parent.to_string_lossy().into_owned());
                        }
                    }
                }
            }
        }
    }

    // GGUF files inside a ComfyUI checkout are diffusion models, not LLMs.
    let gguf_dirs: Vec<String> = gguf_dirs
        .into_iter()
        .filter(|d| !comfy.iter().any(|c| Path::new(d).starts_with(c)))
        .collect();

    let mut llama: Vec<LlamaInstall> = servers.iter().filter_map(|p| describe_install(p)).collect();
    llama.sort_by(|a, b| {
        let gpu = |i: &LlamaInstall| i.backends.iter().any(|b| b != "CPU");
        gpu(b).cmp(&gpu(a)).then(b.modified.cmp(&a.modified))
    });

    let ollama_exe = which(&["ollama.exe", "ollama"]).or_else(|| {
        dirs::data_local_dir()
            .map(|d| d.join("Programs").join("Ollama").join("ollama.exe"))
            .filter(|p| p.is_file())
    });
    let ollama_models_dir = std::env::var("OLLAMA_MODELS")
        .ok()
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".ollama").join("models")))
        .filter(|p| p.is_dir());

    Discovery {
        llama,
        ollama_exe: ollama_exe.map(|p| p.to_string_lossy().into_owned()),
        ollama_models_dir: ollama_models_dir.map(|p| p.to_string_lossy().into_owned()),
        comfyui_dirs: comfy.into_iter().collect(),
        gguf_dirs,
    }
}

fn run_capture(exe: &Path, arg: &str) -> Option<String> {
    let out = quiet_command(exe)
        .arg(arg)
        .current_dir(exe.parent()?)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    Some(s)
}

/// Runs `llama-server --version` and `--list-devices`. Slower than
/// `describe_install` because the GPU runtime gets initialised.
pub fn probe(server_exe: &Path) -> Option<LlamaProbe> {
    let ver_out = run_capture(server_exe, "--version")?;
    let version = ver_out
        .lines()
        .find_map(|l| l.trim().strip_prefix("version:").map(|v| v.trim().to_string()))
        .unwrap_or_else(|| "unknown".into());
    let dev_out = run_capture(server_exe, "--list-devices").unwrap_or_default();
    Some(LlamaProbe {
        version,
        devices: parse_devices(&dev_out),
    })
}

/// Parses lines such as
/// `  CUDA0: NVIDIA GeForce RTX 4050 Laptop GPU (6140 MiB, 5080 MiB free)`.
pub fn parse_devices(out: &str) -> Vec<DeviceInfo> {
    let mut devices = Vec::new();
    let mut in_list = false;
    for line in out.lines() {
        if line.contains("Available devices") {
            in_list = true;
            continue;
        }
        if !in_list {
            continue;
        }
        let line = line.trim();
        let Some((id, rest)) = line.split_once(": ") else { continue };
        if id.contains(' ') {
            continue;
        }
        let (name, mem) = match rest.rfind(" (") {
            Some(i) => (&rest[..i], &rest[i + 2..]),
            None => (rest, ""),
        };
        let nums: Vec<u64> = mem
            .split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse().ok())
            .collect();
        devices.push(DeviceInfo {
            id: id.to_string(),
            name: name.to_string(),
            total_mib: nums.first().copied().unwrap_or(0),
            free_mib: nums.get(1).copied().unwrap_or(0),
        });
    }
    devices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_device_list() {
        let out = "Available devices:\n  CUDA0: NVIDIA GeForce RTX 4050 Laptop GPU (6140 MiB, 5080 MiB free)\n";
        let d = parse_devices(out);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].id, "CUDA0");
        assert_eq!(d[0].name, "NVIDIA GeForce RTX 4050 Laptop GPU");
        assert_eq!(d[0].total_mib, 6140);
        assert_eq!(d[0].free_mib, 5080);
    }
}
