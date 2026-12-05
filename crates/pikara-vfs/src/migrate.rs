//! Rewriting stored legacy names (`ssd://…`) to the current scheme
//! (`vault://…`), with a backup and rollback.
//!
//! Only the scheme prefix changes; the path after it stays byte for byte the
//! same, so old and new names resolve to the same file and no data file is
//! ever moved, copied or downloaded again.

use crate::{Alias, Error, Result};
use std::path::{Path, PathBuf};

/// Replaces `alias://` with `target://` wherever it starts a name: at the
/// start of the text or after a character that cannot be part of a scheme
/// (so `xssd://` or `my-ssd://` are left alone). Returns `None` when nothing
/// changed.
pub fn rewrite_legacy(text: &str, aliases: &[Alias]) -> Option<String> {
    let mut out = String::with_capacity(text.len() + 8);
    let mut changed = false;
    let bytes = text.as_bytes();
    let mut i = 0;
    'outer: while i < text.len() {
        let boundary = i == 0 || {
            let p = bytes[i - 1];
            !(p.is_ascii_alphanumeric() || p == b'-' || p == b'_' || p == b'+' || p == b'.')
        };
        if boundary {
            for a in aliases {
                let pat = format!("{}://", a.name);
                if text[i..].len() >= pat.len() && text.is_char_boundary(i + pat.len()) && text[i..i + pat.len()].eq_ignore_ascii_case(&pat) {
                    out.push_str(a.target.prefix());
                    i += pat.len();
                    changed = true;
                    continue 'outer;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    changed.then_some(out)
}

/// Copies `path` to `<path>.<tag>.bak` (or `.bak2`, … if that exists) and
/// checks the size. Returns the backup's path.
pub fn backup_file(path: &Path, tag: &str) -> Result<PathBuf> {
    let name = path.file_name().ok_or_else(|| Error::Invalid(format!("no file name: {}", path.display())))?.to_string_lossy().into_owned();
    let mut n = 1;
    let mut bak = path.with_file_name(format!("{name}.{tag}.bak"));
    while bak.exists() {
        n += 1;
        bak = path.with_file_name(format!("{name}.{tag}.bak{n}"));
    }
    let len = std::fs::metadata(path)?.len();
    if std::fs::copy(path, &bak)? != len || std::fs::metadata(&bak)?.len() != len {
        let _ = std::fs::remove_file(&bak);
        return Err(Error::Invalid(format!("backup check failed for {}", path.display())));
    }
    Ok(bak)
}

/// Writes `data` to `path` through a temporary file and a rename.
pub fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_file_name(format!("{}.tmp-migrate", path.file_name().unwrap_or_default().to_string_lossy()));
    std::fs::write(&tmp, data)?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FileMigration {
    /// Files rewritten, with their backups.
    pub changed: Vec<(PathBuf, PathBuf)>,
    /// Files that had nothing to rewrite.
    pub unchanged: Vec<PathBuf>,
}

/// Rewrites legacy names in small text/JSON config files. Each changed file
/// is backed up first. If any file fails, every file already changed is put
/// back from its backup (rollback) and the error is returned; the backups
/// stay on disk either way. `fail_after` makes the n-th write fail (tests).
pub fn migrate_text_files(files: &[PathBuf], aliases: &[Alias], tag: &str) -> Result<FileMigration> {
    migrate_text_files_inner(files, aliases, tag, None)
}

#[doc(hidden)]
pub fn migrate_text_files_inner(files: &[PathBuf], aliases: &[Alias], tag: &str, fail_after: Option<usize>) -> Result<FileMigration> {
    let mut rep = FileMigration::default();
    let result = (|| -> Result<()> {
        for f in files {
            let Ok(text) = std::fs::read_to_string(f) else {
                continue; // missing or not text: not a config file we manage
            };
            let Some(new) = rewrite_legacy(&text, aliases) else {
                rep.unchanged.push(f.clone());
                continue;
            };
            let bak = backup_file(f, tag)?;
            rep.changed.push((f.clone(), bak));
            if fail_after.is_some_and(|n| rep.changed.len() > n) {
                return Err(Error::Invalid("simulated failure".into()));
            }
            write_atomic(f, new.as_bytes())?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        rollback(&rep);
        return Err(e);
    }
    Ok(rep)
}

/// Puts every changed file back from its backup.
pub fn rollback(rep: &FileMigration) {
    for (f, bak) in rep.changed.iter().rev() {
        if let Ok(data) = std::fs::read(bak) {
            let _ = write_atomic(f, &data);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::legacy_ssd;
    use crate::tests::tmp;

    #[test]
    fn rewrites_only_scheme_prefixes() {
        let a = [legacy_ssd()];
        assert_eq!(rewrite_legacy("ssd://models/a.gguf", &a).unwrap(), "vault://models/a.gguf");
        assert_eq!(
            rewrite_legacy(r#"{"saved_to":"ssd://benchmarks/autotune-1.json","x":"SSD://a"}"#, &a).unwrap(),
            r#"{"saved_to":"vault://benchmarks/autotune-1.json","x":"vault://a"}"#
        );
        assert_eq!(rewrite_legacy("see ssd://a and ssd://b", &a).unwrap(), "see vault://a and vault://b");
        assert_eq!(rewrite_legacy("xssd://a my-ssd://b ssd:/c ssd", &a), None);
        assert_eq!(rewrite_legacy("vault://a", &a), None);
        assert_eq!(rewrite_legacy("中文ssd://模型/甲", &a).unwrap(), "中文vault://模型/甲");
        assert_eq!(rewrite_legacy("", &a), None);
    }

    #[test]
    fn files_are_backed_up_and_rolled_back_on_failure() {
        let d = tmp("migrate-files");
        let f1 = d.join("a.json");
        let f2 = d.join("b.json");
        let f3 = d.join("c.json");
        std::fs::write(&f1, r#"{"p":"ssd://x"}"#).unwrap();
        std::fs::write(&f2, r#"{"p":"ssd://y"}"#).unwrap();
        std::fs::write(&f3, r#"{"p":"D:\\plain"}"#).unwrap();
        let files = vec![f1.clone(), f2.clone(), f3.clone(), d.join("missing.json")];

        // Second changed file fails: the first goes back to how it was.
        let err = migrate_text_files_inner(&files, &[legacy_ssd()], "pre-vault", Some(1)).unwrap_err();
        assert!(err.to_string().contains("simulated"));
        assert_eq!(std::fs::read_to_string(&f1).unwrap(), r#"{"p":"ssd://x"}"#);
        assert_eq!(std::fs::read_to_string(&f2).unwrap(), r#"{"p":"ssd://y"}"#);

        let rep = migrate_text_files(&files, &[legacy_ssd()], "pre-vault").unwrap();
        assert_eq!(rep.changed.len(), 2);
        assert_eq!(rep.unchanged, vec![f3.clone()]);
        assert_eq!(std::fs::read_to_string(&f1).unwrap(), r#"{"p":"vault://x"}"#);
        assert_eq!(std::fs::read_to_string(&rep.changed[0].1).unwrap(), r#"{"p":"ssd://x"}"#, "backup keeps the original");
        // Running again changes nothing.
        assert!(migrate_text_files(&files, &[legacy_ssd()], "pre-vault").unwrap().changed.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
