//! Path checks shared by the resolver, moves and the delete guard.

use crate::{Error, Result};
use std::path::{Component, Path, PathBuf};

/// True for a symlink, or on Windows any reparse point (junctions included).
/// A missing path is not a link.
pub fn is_link(p: &Path) -> bool {
    match std::fs::symlink_metadata(p) {
        Ok(m) => {
            if m.file_type().is_symlink() {
                return true;
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
                if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return true;
                }
            }
            false
        }
        Err(_) => false,
    }
}

/// A single name Windows, macOS and Linux can all store and that cannot
/// change meaning: no trailing dot or space, no `<>"|?*:`, no control chars.
pub fn portable_name(s: &str) -> bool {
    !s.is_empty() && !s.ends_with('.') && !s.ends_with(' ') && !s.chars().any(|ch| "<>\"|?*:".contains(ch) || ch.is_control())
}

/// Joins `rel` (with `/` or `\` separators) under `root`, refusing `..`,
/// absolute parts, drive and UNC prefixes, non-portable names, and any
/// symlink or junction on the way (checked component by component, so a link
/// planted inside the root cannot lead out of it).
pub fn join_checked(root: &Path, rel: &str) -> Result<PathBuf> {
    let rel = rel.replace('\\', "/");
    let invalid = || Error::Invalid("invalid storage name".into());
    if rel.is_empty() || rel.contains(':') || rel.starts_with('/') {
        return Err(invalid());
    }
    let mut out = root.to_path_buf();
    let mut any = false;
    for c in Path::new(&rel).components() {
        match c {
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                if !portable_name(&s) {
                    return Err(invalid());
                }
                out.push(part);
                any = true;
                if is_link(&out) {
                    return Err(Error::Invalid("storage name goes through a link".into()));
                }
            }
            Component::CurDir => {}
            _ => return Err(invalid()),
        }
    }
    if !any {
        return Err(invalid());
    }
    Ok(out)
}

/// Lexical form for comparisons: `/` separators, no trailing separator,
/// lower case. Case is ignored on every platform on purpose: for a safety
/// check a false "same folder" is harmless, a missed one is not.
pub fn norm(p: &Path) -> String {
    let mut s = p.to_string_lossy().replace('\\', "/");
    // Verbatim prefixes from canonicalize on Windows.
    if let Some(rest) = s.strip_prefix("//?/UNC/") {
        s = format!("//{rest}");
    } else if let Some(rest) = s.strip_prefix("//?/") {
        s = rest.to_string();
    }
    while s.len() > 1 && s.ends_with('/') {
        s.pop();
    }
    s.to_lowercase()
}

/// `child` is `parent` or inside it (lexically).
pub fn inside(child: &Path, parent: &Path) -> bool {
    let (c, p) = (norm(child), norm(parent));
    c == p || c.starts_with(&(p.clone() + "/")) || (p.ends_with('/') && c.starts_with(&p))
}

/// One path contains the other (or they are the same).
pub fn overlaps(a: &Path, b: &Path) -> bool {
    inside(a, b) || inside(b, a)
}

/// Like [`overlaps`], also comparing the real locations when both exist, so
/// a link or junction that is another name for a protected folder is caught.
pub fn overlaps_real(a: &Path, b: &Path) -> bool {
    if overlaps(a, b) {
        return true;
    }
    let real = |p: &Path| real_path(p);
    overlaps(&real(a), &real(b))
}

/// The real location of `p`: canonicalized if it exists, else its nearest
/// existing ancestor canonicalized with the rest appended.
pub fn real_path(p: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(p) {
        return c;
    }
    let mut tail = Vec::new();
    let mut cur = p.to_path_buf();
    while let Some(name) = cur.file_name().map(|n| n.to_os_string()) {
        tail.push(name);
        if !cur.pop() {
            break;
        }
        if let Ok(c) = std::fs::canonicalize(&cur) {
            let mut out = c;
            for n in tail.iter().rev() {
                out.push(n);
            }
            return out;
        }
    }
    p.to_path_buf()
}

/// Total bytes and files under `dir`, not following links.
pub fn dir_size(dir: &Path) -> (u64, u64) {
    let mut bytes = 0;
    let mut files = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if is_link(&p) {
                continue;
            }
            match e.metadata() {
                Ok(m) if m.is_dir() => stack.push(p),
                Ok(m) => {
                    bytes += m.len();
                    files += 1;
                }
                Err(_) => {}
            }
        }
    }
    (bytes, files)
}

/// Creates a directory junction (Windows) or symlink (elsewhere) for tests.
/// Returns false when the system does not allow it.
#[cfg(test)]
pub(crate) fn make_dir_link(link: &Path, target: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J", &link.to_string_lossy(), &target.to_string_lossy()])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::tmp;

    #[test]
    fn comparisons() {
        assert!(inside(Path::new("C:\\A\\b"), Path::new("c:/a")));
        assert!(!inside(Path::new("C:\\Ab"), Path::new("C:\\A")));
        assert!(overlaps(Path::new("/x"), Path::new("/x/y/z")));
        assert!(!overlaps(Path::new("/x/y"), Path::new("/x/z")));
        assert_eq!(norm(Path::new(r"\\?\C:\Users\X\")), "c:/users/x");
        assert!(inside(Path::new("/anything"), Path::new("/")));
    }

    #[test]
    fn links_are_never_followed() {
        let root = tmp("safety-link");
        let outside = tmp("safety-link-outside");
        std::fs::write(outside.join("secret.txt"), b"x").unwrap();
        if make_dir_link(&root.join("models"), &outside) {
            assert!(is_link(&root.join("models")));
            assert!(join_checked(&root, "models/secret.txt").is_err());
            assert_eq!(dir_size(&root).0, 0);
            // The link is another name for `outside`.
            assert!(overlaps_real(&root.join("models"), &outside));
            let _ = std::fs::remove_dir(root.join("models"));
            #[cfg(unix)]
            let _ = std::fs::remove_file(root.join("models"));
        } else {
            eprintln!("cannot create a directory link here; link case not exercised");
        }
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }
}
