//! Runs the real `runllama` binary against a throw-away data directory.
//! Needs no model, no GPU and no network, so it runs in CI on every platform.

use std::path::PathBuf;
use std::process::{Command, Output};

fn data_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("runllama-cli-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run(dir: &PathBuf, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_runllama"))
        .args(args)
        .env("RUNLLAMA_DATA_DIR", dir)
        .env_remove("RUNLLAMA_API_KEY")
        .output()
        .expect("run runllama")
}

fn json(o: &Output) -> serde_json::Value {
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(&o.stdout)))
}

#[test]
fn help_version_and_completions() {
    let d = data_dir("help");
    let o = run(&d, &["--version"]);
    assert!(o.status.success());
    assert!(String::from_utf8_lossy(&o.stdout).contains(env!("CARGO_PKG_VERSION")));
    let help = String::from_utf8_lossy(&run(&d, &["--help"]).stdout).to_string();
    for c in ["list", "search", "pull", "run", "load", "unload", "ps", "rm", "serve", "stop", "status", "update", "completions"] {
        assert!(help.contains(&format!("  {c} ")), "--help does not list {c}");
    }
    for shell in ["bash", "zsh", "fish", "powershell"] {
        let o = run(&d, &["completions", shell]);
        assert!(o.status.success() && o.stdout.len() > 500, "completions {shell}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn json_status_ps_downloads_on_an_empty_data_dir() {
    let d = data_dir("json");
    let s = json(&run(&d, &["status", "--json"]));
    assert_eq!(s["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(PathBuf::from(s["data_dir"].as_str().unwrap()), d);
    assert!(s["loaded"].as_array().unwrap().is_empty());
    assert!(d.join("runllama.db").is_file(), "the CLI uses the shared database in the data directory");
    assert_eq!(json(&run(&d, &["ps", "--json"])), serde_json::json!([]));
    assert_eq!(json(&run(&d, &["downloads", "--json"])), serde_json::json!([]));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn errors_are_json_and_nonzero() {
    let d = data_dir("err");
    let o = run(&d, &["unload", "no-such-model", "--json"]);
    assert!(!o.status.success());
    assert!(json(&o)["error"].as_str().unwrap().contains("no-such-model"));
    let o = run(&d, &["pull", "not-a-repo", "--json"]);
    assert!(!o.status.success());
    assert!(json(&o)["error"].is_string());
    // A public address without an API key is refused before anything loads.
    let o = run(&d, &["serve", "x.gguf", "--host", "0.0.0.0"]);
    assert!(!o.status.success());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn stop_with_nothing_running() {
    let d = data_dir("stop");
    let o = run(&d, &["stop", "--json"]);
    assert!(o.status.success());
    assert_eq!(json(&o)["stopped"], serde_json::json!([]));
    let _ = std::fs::remove_dir_all(&d);
}
