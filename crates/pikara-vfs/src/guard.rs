//! The delete guard: deletions that would touch `vault://` data are refused.
//!
//! Updaters, uninstallers and cleaners register every vault root they know of
//! and delete only through [`DeleteGuard::remove_dir_all`] /
//! [`DeleteGuard::remove_file`]. A deletion is refused when the target
//!
//! * is a vault root,
//! * is inside a vault root, or
//! * contains a vault root (for example a user moved their vault into a
//!   program folder),
//!
//! comparing both the written paths and the real locations, so a link or
//! junction that is another name for a vault folder is caught as well.
//! Links found while deleting are removed as links; what they point to is
//! never entered.

use crate::safety::{inside, is_link, overlaps, real_path};
use crate::{Error, Result};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct DeleteGuard {
    protected: Vec<(PathBuf, PathBuf)>,
}

/// Why a deletion was refused.
pub const REFUSED: &str = "vault_protected";

impl DeleteGuard {
    pub fn new() -> Self {
        Self::default()
    }

    /// Protects `root` (and everything in it).
    pub fn protect(&mut self, root: impl Into<PathBuf>) -> &mut Self {
        let root = root.into();
        if root.as_os_str().is_empty() {
            return self;
        }
        let real = real_path(&root);
        if !self.protected.iter().any(|(p, _)| p == &root) {
            self.protected.push((root, real));
        }
        self
    }

    pub fn with(mut self, root: impl Into<PathBuf>) -> Self {
        self.protect(root);
        self
    }

    pub fn protected(&self) -> impl Iterator<Item = &Path> {
        self.protected.iter().map(|(p, _)| p.as_path())
    }

    /// The protected root `target` overlaps, if any.
    pub fn conflict(&self, target: &Path) -> Option<&Path> {
        let real = real_path(target);
        self.protected.iter().find(|(p, rp)| overlaps(target, p) || overlaps(&real, rp) || overlaps(&real, p) || overlaps(target, rp)).map(|(p, _)| p.as_path())
    }

    /// Ok when `target` may be deleted.
    pub fn check(&self, target: &Path) -> Result<()> {
        match self.conflict(target) {
            Some(p) => Err(Error::Invalid(format!("{REFUSED}: refusing to delete {} because it overlaps persistent vault:// data at {}", target.display(), p.display()))),
            None => Ok(()),
        }
    }

    /// `std::fs::remove_dir_all` behind the guard. A missing target is fine.
    /// A target that is itself a link is removed as a link only.
    pub fn remove_dir_all(&self, target: &Path) -> Result<()> {
        if is_link(target) {
            // Removing the link itself never touches what it points to, but a
            // link *at* a vault root's own path is still that root's name.
            if self.protected.iter().any(|(p, _)| inside(target, p)) {
                return self.check(target);
            }
            return remove_link(target);
        }
        if !target.exists() {
            return Ok(());
        }
        self.check(target)?;
        // Walk first: any link inside that leads into a vault is removed as a
        // link before the tree goes, so nothing can reach through it.
        remove_inner_links(target)?;
        std::fs::remove_dir_all(target)?;
        Ok(())
    }

    /// `std::fs::remove_file` behind the guard.
    pub fn remove_file(&self, target: &Path) -> Result<()> {
        if is_link(target) {
            if self.protected.iter().any(|(p, _)| inside(target, p)) {
                return self.check(target);
            }
            return remove_link(target);
        }
        self.check(target)?;
        match std::fs::remove_file(target) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            r => Ok(r?),
        }
    }
}

fn remove_link(p: &Path) -> Result<()> {
    // A directory junction / dir symlink is removed with remove_dir on
    // Windows; a file symlink (and any symlink on Unix) with remove_file.
    if std::fs::remove_dir(p).is_ok() {
        return Ok(());
    }
    std::fs::remove_file(p)?;
    Ok(())
}

fn remove_inner_links(dir: &Path) -> Result<()> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if is_link(&p) {
                remove_link(&p)?;
            } else if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                stack.push(p);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safety::make_dir_link;
    use crate::tests::tmp;

    fn vault_with_data(name: &str) -> PathBuf {
        let v = tmp(name);
        std::fs::create_dir_all(v.join("models")).unwrap();
        std::fs::write(v.join("models").join("big.gguf"), vec![9u8; 2048]).unwrap();
        std::fs::write(v.join("app.db"), b"chats").unwrap();
        v
    }

    #[test]
    fn refuses_the_vault_inside_it_and_around_it() {
        let parent = tmp("guard-parent");
        let vault = parent.join("vault");
        std::fs::create_dir_all(vault.join("models")).unwrap();
        std::fs::write(vault.join("models/a.gguf"), b"m").unwrap();
        let program = parent.join("program");
        std::fs::create_dir_all(&program).unwrap();
        std::fs::write(program.join("app.exe"), b"x").unwrap();
        let g = DeleteGuard::new().with(&vault);

        assert!(g.remove_dir_all(&vault).is_err());
        assert!(g.remove_dir_all(&vault.join("models")).is_err());
        assert!(g.remove_file(&vault.join("models/a.gguf")).is_err());
        assert!(g.remove_dir_all(&parent).is_err(), "a folder holding the vault is refused");
        // Different spelling of the same path.
        let shouty = PathBuf::from(vault.to_string_lossy().to_uppercase());
        if cfg!(windows) {
            assert!(g.remove_dir_all(&shouty).is_err());
        }
        assert!(g.check(&shouty).is_err(), "case is ignored on every platform");
        assert!(vault.join("models/a.gguf").exists());

        // Everything else may go.
        g.remove_dir_all(&program).unwrap();
        assert!(!program.exists());
        g.remove_dir_all(&parent.join("missing")).unwrap();
        let _ = std::fs::remove_dir_all(&parent);
    }

    #[test]
    fn a_link_to_the_vault_is_removed_as_a_link_only() {
        let vault = vault_with_data("guard-linked-vault");
        let program = tmp("guard-program");
        std::fs::write(program.join("app.exe"), b"x").unwrap();
        let link = program.join("data");
        if !make_dir_link(&link, &vault) {
            eprintln!("cannot create a directory link here; case not exercised");
            return;
        }
        let g = DeleteGuard::new().with(&vault);
        // The link itself is another name for the vault: deleting "through" it is refused.
        assert!(g.check(&link).is_err());
        // Deleting the program folder removes the link, not the vault.
        g.remove_dir_all(&program).unwrap();
        assert!(!program.exists());
        assert_eq!(std::fs::read(vault.join("models/big.gguf")).unwrap().len(), 2048);
        assert_eq!(std::fs::read(vault.join("app.db")).unwrap(), b"chats");
        let _ = std::fs::remove_dir_all(&vault);
    }

    #[test]
    fn even_without_registration_std_does_not_follow_links() {
        // Documents the behaviour the guard relies on as a second line.
        let vault = vault_with_data("guard-unregistered");
        let program = tmp("guard-program2");
        if !make_dir_link(&program.join("data"), &vault) {
            return;
        }
        DeleteGuard::new().remove_dir_all(&program).unwrap();
        assert!(vault.join("models/big.gguf").exists());
        let _ = std::fs::remove_dir_all(&vault);
    }
}
