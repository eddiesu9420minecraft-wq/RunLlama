//! Output helpers. Human-readable status goes to stderr so stdout stays clean
//! for answers and for `--json`, which programs (XAgent, Studio, scripts) parse.

use serde::Serialize;
use std::sync::OnceLock;

pub type AnyResult<T> = Result<T, Box<dyn std::error::Error>>;

static JSON: OnceLock<bool> = OnceLock::new();
static QUIET: OnceLock<bool> = OnceLock::new();

pub fn init(json: bool, quiet: bool) {
    let _ = JSON.set(json);
    let _ = QUIET.set(quiet);
}

pub fn json() -> bool {
    *JSON.get().unwrap_or(&false)
}

pub fn quiet() -> bool {
    *QUIET.get().unwrap_or(&false)
}

/// Status line for people (stderr). Silent with `--quiet`.
macro_rules! note {
    ($($t:tt)*) => {
        if !$crate::out::quiet() {
            eprintln!($($t)*);
        }
    };
}
pub(crate) use note;

/// Prints a value as pretty JSON on stdout.
pub fn print_json<T: Serialize + ?Sized>(v: &T) -> AnyResult<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

/// Replaces every occurrence of a secret in `line` with `***`.
pub fn redact(line: &str, secrets: &[&str]) -> String {
    let mut s = line.to_string();
    for k in secrets.iter().filter(|k| k.len() >= 4) {
        s = s.replace(*k, "***");
    }
    // Anything that looks like a bearer token or api-key flag value.
    for marker in ["Bearer ", "--api-key ", "api_key=", "LLAMA_API_KEY="] {
        let mut out = String::with_capacity(s.len());
        let mut rest = s.as_str();
        while let Some(i) = rest.find(marker) {
            let after = i + marker.len();
            out.push_str(&rest[..after]);
            let tail = &rest[after..];
            let end = tail.find(|c: char| c.is_whitespace() || c == '"' || c == '\'').unwrap_or(tail.len());
            // Placeholders and prose ("(or ...)", "<KEY>", "--port") are not secrets.
            let prose = tail.starts_with(['(', '<', '-', '*', '$', '%']);
            if end > 0 && !prose {
                out.push_str("***");
            } else {
                out.push_str(&tail[..end]);
            }
            rest = &tail[end..];
        }
        out.push_str(rest);
        s = out;
    }
    s
}

pub fn gib(b: u64) -> String {
    format!("{:.2} GiB", b as f64 / 1073741824.0)
}

pub fn mib(b: u64) -> String {
    format!("{:.0} MiB", b as f64 / 1048576.0)
}

pub fn human_bytes(b: u64) -> String {
    if b >= 1 << 30 {
        gib(b)
    } else if b >= 1 << 20 {
        format!("{:.1} MiB", b as f64 / 1048576.0)
    } else {
        format!("{:.0} KiB", b as f64 / 1024.0)
    }
}

pub fn opt_f(v: Option<f64>, unit: &str) -> String {
    v.map(|x| format!("{x:.2} {unit}")).unwrap_or_else(|| "n/a".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_hides_known_and_shaped_secrets() {
        let k = "rl-0123456789abcdef";
        assert_eq!(redact(&format!("key {k} used"), &[k]), "key *** used");
        assert_eq!(redact("Authorization: Bearer sk-live-xyz ok", &[]), "Authorization: Bearer *** ok");
        assert_eq!(redact("llama-server --api-key hunter22 --port 1", &[]), "llama-server --api-key *** --port 1");
        assert_eq!(redact("LLAMA_API_KEY=abc", &[]), "LLAMA_API_KEY=***");
        assert_eq!(redact("nothing secret", &[]), "nothing secret");
        assert_eq!(redact("pass --api-key (or RUNLLAMA_API_KEY)", &[]), "pass --api-key (or RUNLLAMA_API_KEY)");
    }
}
