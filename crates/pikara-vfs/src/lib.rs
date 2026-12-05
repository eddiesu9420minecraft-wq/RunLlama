//! # pikara-vfs: Pikara storage URIs
//!
//! Every Pikara program names its files with four URI schemes instead of
//! hard-coded folders:
//!
//! | Scheme     | What lives there                                   | Updates / uninstall / cleanup        |
//! |------------|----------------------------------------------------|--------------------------------------|
//! | `res://`   | Program resources shipped with the program          | Replaced by every update             |
//! | `vault://` | Persistent user data: databases, models, chats, ... | **Never deleted or overwritten**     |
//! | `cache://` | Data that can be rebuilt or downloaded again        | Safe to clear at any time            |
//! | `temp://`  | Scratch files for one run                           | Safe to delete when nothing runs     |
//!
//! **`vault://` means persistent, not encrypted.** Files under it are plain
//! files in a folder the user can open. The name says that updaters,
//! uninstallers and cleaners must leave them alone, nothing more.
//!
//! Each product has its own roots ([`ProductSpec`]); the user may move a
//! product's vault root to another folder or drive ([`location`]). A name
//! such as `vault://models/a.gguf` stays valid after such a move.
//!
//! Resolving a name refuses anything that could leave its root: `..`,
//! absolute parts, drive or UNC prefixes, characters Windows cannot store,
//! and any symlink or Windows junction on the way ([`safety`]).
//!
//! Legacy schemes (RunLlama's `ssd://`) can be registered as aliases. An
//! alias resolves to exactly the same path as its target scheme, and
//! [`migrate`] rewrites stored names to the new scheme with a backup and
//! rollback.
//!
//! Programs that delete files (updaters, uninstallers, cache cleaners) use
//! [`guard::DeleteGuard`], which refuses any deletion that touches a vault
//! root.

pub mod guard;
pub mod location;
pub mod migrate;
pub mod safety;

use std::borrow::Cow;
use std::fmt;
use std::path::{Component, Path, PathBuf};

/// Errors. `Invalid` carries a short, stable message (often a code such as
/// `storage_not_empty`) that front ends may translate.
#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Invalid(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "I/O error: {e}"),
            Error::Invalid(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(e) => Some(e),
            Error::Invalid(_) => None,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// The four storage schemes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Scheme {
    /// Program resources; may be replaced on update.
    Res,
    /// Persistent data; never deleted or overwritten on update. Not encrypted.
    Vault,
    /// Cache; safe to clear.
    Cache,
    /// Temporary files.
    Temp,
}

impl Scheme {
    pub const ALL: [Scheme; 4] = [Scheme::Res, Scheme::Vault, Scheme::Cache, Scheme::Temp];

    /// `res`, `vault`, `cache` or `temp`.
    pub fn name(self) -> &'static str {
        match self {
            Scheme::Res => "res",
            Scheme::Vault => "vault",
            Scheme::Cache => "cache",
            Scheme::Temp => "temp",
        }
    }

    /// `vault://` and so on.
    pub fn prefix(self) -> &'static str {
        match self {
            Scheme::Res => "res://",
            Scheme::Vault => "vault://",
            Scheme::Cache => "cache://",
            Scheme::Temp => "temp://",
        }
    }

    /// Whether updaters, uninstallers and cleaners must keep this data.
    pub fn is_persistent(self) -> bool {
        self == Scheme::Vault
    }

    /// Whether a cleaner may delete this data without asking about each file.
    pub fn is_clearable(self) -> bool {
        matches!(self, Scheme::Cache | Scheme::Temp)
    }

    pub fn from_name(name: &str) -> Option<Scheme> {
        Scheme::ALL.into_iter().find(|s| s.name().eq_ignore_ascii_case(name))
    }
}

impl fmt::Display for Scheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.prefix())
    }
}

/// An older scheme name that means the same as a current one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alias {
    /// Without `://`, e.g. `ssd`.
    pub name: String,
    pub target: Scheme,
}

/// RunLlama's name for its persistent storage before `vault://` (0.2.0-alpha and earlier).
pub fn legacy_ssd() -> Alias {
    Alias { name: "ssd".into(), target: Scheme::Vault }
}

/// A parsed storage name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uri<'a> {
    pub scheme: Scheme,
    /// Relative path inside the root, with `/` separators. May be empty
    /// (the root itself); [`Vfs::resolve`] refuses that.
    pub rel: Cow<'a, str>,
    /// The legacy alias the name was written with, if any.
    pub legacy: Option<&'a str>,
}

impl Uri<'_> {
    /// The name with the current scheme: `ssd://a/b` becomes `vault://a/b`.
    pub fn canonical(&self) -> String {
        format!("{}{}", self.scheme.prefix(), self.rel)
    }
}

/// Splits `scheme://rest`. The scheme part is matched case-insensitively.
fn split_scheme(uri: &str) -> Option<(&str, &str)> {
    let i = uri.find("://")?;
    let (s, rest) = (&uri[..i], &uri[i + 3..]);
    if s.is_empty() || !s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    Some((s, rest))
}

/// Where each scheme's files are on this machine, for one product.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roots {
    pub res: PathBuf,
    pub vault: PathBuf,
    pub cache: PathBuf,
    pub temp: PathBuf,
}

impl Roots {
    pub fn get(&self, s: Scheme) -> &Path {
        match s {
            Scheme::Res => &self.res,
            Scheme::Vault => &self.vault,
            Scheme::Cache => &self.cache,
            Scheme::Temp => &self.temp,
        }
    }
}

/// How a product finds its roots.
///
/// Defaults (each product its own folder, named by `dir_name`):
///
/// | Scheme  | Windows                              | macOS                                         | Linux                                    |
/// |---------|--------------------------------------|-----------------------------------------------|------------------------------------------|
/// | vault   | `%APPDATA%\<dir>`                    | `~/Library/Application Support/<dir>`         | `$XDG_DATA_HOME/<dir>` (`~/.local/share`) |
/// | cache   | `%LOCALAPPDATA%\Pikara\<dir>\cache`  | `~/Library/Caches/Pikara/<dir>`               | `$XDG_CACHE_HOME/Pikara/<dir>`           |
/// | temp    | `%TEMP%\Pikara\<dir>`                | `$TMPDIR/Pikara/<dir>`                        | `$TMPDIR` or `/tmp` + `/Pikara/<dir>`    |
/// | res     | the program's folder                 | `<App>.app/Contents/Resources`                | the program's folder                     |
///
/// The vault default is also where the pointer file lives that records a
/// user-chosen location ([`location`]).
#[derive(Debug, Clone, Default)]
pub struct ProductSpec {
    /// Folder name, e.g. `RunLlama`.
    pub dir_name: String,
    /// Environment variable that replaces the vault root outright (tests,
    /// portable use). Moves are disabled while it is set.
    pub vault_env: Option<String>,
    /// Environment variable that replaces the *default* vault location, where
    /// the pointer file lives (tests of moves).
    pub vault_base_env: Option<String>,
}

impl ProductSpec {
    pub fn new(dir_name: &str) -> Self {
        Self { dir_name: dir_name.into(), ..Default::default() }
    }

    fn env(name: &Option<String>) -> Option<PathBuf> {
        name.as_ref().and_then(std::env::var_os).filter(|v| !v.is_empty()).map(PathBuf::from)
    }

    /// The fixed default vault location (pointer file lives here).
    pub fn vault_base(&self) -> PathBuf {
        if let Some(p) = Self::env(&self.vault_base_env) {
            return p;
        }
        dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join(&self.dir_name)
    }

    /// Whether the vault root is overridden by `vault_env`.
    pub fn vault_overridden(&self) -> bool {
        Self::env(&self.vault_env).is_some()
    }

    /// The current vault root: the override, else the location the pointer
    /// file names, else the default.
    pub fn vault_root(&self) -> PathBuf {
        if let Some(p) = Self::env(&self.vault_env) {
            return p;
        }
        location::resolve_root(&self.vault_base())
    }

    pub fn cache_root(&self) -> PathBuf {
        let base = dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("Pikara").join(&self.dir_name);
        // On Windows the cache folder is %LOCALAPPDATA%, which also holds
        // per-user installs; keep the cache in its own subfolder.
        if cfg!(windows) {
            base.join("cache")
        } else {
            base
        }
    }

    pub fn temp_root(&self) -> PathBuf {
        std::env::temp_dir().join("Pikara").join(&self.dir_name)
    }

    /// The program's resource folder, from the running executable.
    pub fn res_root(&self) -> PathBuf {
        let exe = std::env::current_exe().ok();
        res_root_for(exe.as_deref())
    }

    pub fn roots(&self) -> Roots {
        Roots { res: self.res_root(), vault: self.vault_root(), cache: self.cache_root(), temp: self.temp_root() }
    }
}

/// `res://` root for an executable path: `Contents/Resources` inside a macOS
/// app bundle, else the executable's folder.
pub fn res_root_for(exe: Option<&Path>) -> PathBuf {
    let Some(dir) = exe.and_then(Path::parent) else { return PathBuf::from(".") };
    if dir.file_name().is_some_and(|n| n == "MacOS") {
        if let Some(contents) = dir.parent().filter(|c| c.file_name().is_some_and(|n| n == "Contents")) {
            return contents.join("Resources");
        }
    }
    dir.to_path_buf()
}

/// The resolver for one product.
#[derive(Debug, Clone)]
pub struct Vfs {
    roots: Roots,
    aliases: Vec<Alias>,
}

impl Vfs {
    pub fn new(roots: Roots) -> Self {
        Self { roots, aliases: Vec::new() }
    }

    /// Roots from [`ProductSpec`] defaults and the vault pointer.
    pub fn for_product(spec: &ProductSpec) -> Self {
        Self::new(spec.roots())
    }

    /// Accepts `alias://` as another spelling of `alias.target`.
    pub fn with_alias(mut self, alias: Alias) -> Self {
        self.aliases.push(alias);
        self
    }

    pub fn roots(&self) -> &Roots {
        &self.roots
    }

    pub fn root(&self, s: Scheme) -> &Path {
        self.roots.get(s)
    }

    pub fn aliases(&self) -> &[Alias] {
        &self.aliases
    }

    /// Parses a storage name without touching the disk.
    pub fn parse<'a>(&'a self, uri: &'a str) -> Result<Uri<'a>> {
        let (s, rest) = split_scheme(uri).ok_or_else(|| Error::Invalid(format!("not a storage name (res://, vault://, cache://, temp://): {uri}")))?;
        if let Some(scheme) = Scheme::from_name(s) {
            return Ok(Uri { scheme, rel: Cow::Borrowed(rest), legacy: None });
        }
        if let Some(a) = self.aliases.iter().find(|a| a.name.eq_ignore_ascii_case(s)) {
            return Ok(Uri { scheme: a.target, rel: Cow::Borrowed(rest), legacy: Some(a.name.as_str()) });
        }
        Err(Error::Invalid(format!("unknown storage scheme {s}:// in {uri} (use res://, vault://, cache:// or temp://)")))
    }

    /// The same name with the current scheme (`ssd://x` → `vault://x`).
    /// Names that are not storage names are returned unchanged.
    pub fn canonical<'a>(&self, uri: &'a str) -> Cow<'a, str> {
        match self.parse(uri) {
            Ok(u) if u.legacy.is_some() => Cow::Owned(u.canonical()),
            _ => Cow::Borrowed(uri),
        }
    }

    /// Turns a storage name into a path under its root. Refuses anything that
    /// could leave the root (see [`safety::join_checked`]).
    pub fn resolve(&self, uri: &str) -> Result<PathBuf> {
        let u = self.parse(uri)?;
        let shown = u.canonical();
        safety::join_checked(self.root(u.scheme), &u.rel).map_err(|e| match e {
            Error::Invalid(m) => Error::Invalid(format!("{m}: {shown}")),
            other => other,
        })
    }

    /// The storage name for a path inside one of the roots (the most specific
    /// root wins if they are nested), always with the current scheme.
    pub fn to_uri(&self, path: &Path) -> Option<String> {
        let mut best: Option<(usize, String)> = None;
        for s in Scheme::ALL {
            if let Some(u) = to_uri_in(s, self.root(s), path) {
                let depth = self.root(s).components().count();
                if best.as_ref().map_or(true, |(d, _)| depth > *d) {
                    best = Some((depth, u));
                }
            }
        }
        best.map(|(_, u)| u)
    }

    /// The storage name for a path inside the root of `scheme`.
    pub fn to_uri_in(&self, scheme: Scheme, path: &Path) -> Option<String> {
        to_uri_in(scheme, self.root(scheme), path)
    }
}

/// `scheme://rel` for a path inside `root`.
pub fn to_uri_in(scheme: Scheme, root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    if rel.as_os_str().is_empty() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    Some(format!("{}{}", scheme.prefix(), rel.to_string_lossy().replace('\\', "/")))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pikara-vfs-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn vfs(base: &Path) -> Vfs {
        Vfs::new(Roots { res: base.join("res"), vault: base.join("vault"), cache: base.join("cache"), temp: base.join("temp") }).with_alias(legacy_ssd())
    }

    #[test]
    fn every_scheme_resolves_into_its_root() {
        let b = tmp("schemes");
        let v = vfs(&b);
        for s in Scheme::ALL {
            let p = v.resolve(&format!("{}x/y.bin", s.prefix())).unwrap();
            assert_eq!(p, b.join(s.name()).join("x").join("y.bin"));
            assert_eq!(v.to_uri(&p).unwrap(), format!("{}x/y.bin", s.prefix()));
        }
        assert!(Scheme::Vault.is_persistent() && !Scheme::Cache.is_persistent());
        assert!(Scheme::Cache.is_clearable() && Scheme::Temp.is_clearable() && !Scheme::Vault.is_clearable() && !Scheme::Res.is_clearable());
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn legacy_ssd_resolves_exactly_like_vault() {
        let b = tmp("legacy");
        let v = vfs(&b);
        for rel in ["models/org__m/a.gguf", "runllama.db", "benchmarks/autotune-20261205-101010.json", "a/./b"] {
            let old = v.resolve(&format!("ssd://{rel}")).unwrap();
            let new = v.resolve(&format!("vault://{rel}")).unwrap();
            assert_eq!(old, new, "{rel}");
            assert_eq!(v.canonical(&format!("ssd://{rel}")), format!("vault://{rel}"));
        }
        assert_eq!(v.canonical("vault://x"), "vault://x");
        assert_eq!(v.canonical("C:\\plain\\path"), "C:\\plain\\path");
        // Scheme names are case-insensitive, like any URI scheme.
        assert_eq!(v.resolve("SSD://a").unwrap(), v.resolve("Vault://a").unwrap());
        // The same refusals apply to the alias.
        for bad in ["ssd://../x", "ssd://", "ssd://C:/Windows"] {
            assert!(v.resolve(bad).is_err(), "{bad}");
        }
        // Without the alias registered, ssd:// is unknown.
        let plain = Vfs::new(v.roots().clone());
        assert!(plain.resolve("ssd://a").unwrap_err().to_string().contains("unknown storage scheme"));
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn names_stay_inside_the_root() {
        let b = tmp("inside");
        let v = vfs(&b);
        for bad in [
            "vault://../x",
            "vault://models/../../x",
            "vault://C:/Windows",
            "vault:///etc/passwd",
            "vault://\\\\server\\share\\x",
            "vault://a/b?.gguf",
            "vault://",
            "file://x",
            "vault://a\\..\\..\\x",
            "vault://con. ",
            "vault://a/b\0c",
            "nope",
            "://x",
        ] {
            assert!(v.resolve(bad).is_err(), "{bad} must be refused");
        }
        assert_eq!(v.to_uri(Path::new("/elsewhere/a.gguf")), None);
        assert_eq!(v.to_uri(&b.join("vault")), None, "the root itself has no name");
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn res_root_inside_a_mac_bundle() {
        let exe = Path::new("/Applications/RunLlama.app/Contents/MacOS/RunLlama");
        assert_eq!(res_root_for(Some(exe)), Path::new("/Applications/RunLlama.app/Contents/Resources"));
        assert_eq!(res_root_for(Some(Path::new("/opt/runllama/runllama"))), Path::new("/opt/runllama"));
    }

    #[test]
    fn product_defaults_are_per_product_and_separate() {
        let a = ProductSpec::new("RunLlama").roots();
        let b = ProductSpec::new("CraftServer").roots();
        assert_ne!(a.vault, b.vault);
        assert!(a.vault.ends_with("RunLlama"));
        for s in [Scheme::Cache, Scheme::Temp] {
            assert!(!safety::overlaps(a.get(s), &a.vault), "{s} must not overlap the vault");
        }
    }

    #[test]
    fn vault_env_overrides() {
        let b = tmp("env");
        let spec = ProductSpec { dir_name: "X".into(), vault_env: Some("PIKARA_VFS_TEST_VAULT_ENV".into()), vault_base_env: None };
        std::env::set_var("PIKARA_VFS_TEST_VAULT_ENV", &b);
        assert_eq!(spec.vault_root(), b);
        assert!(spec.vault_overridden());
        std::env::remove_var("PIKARA_VFS_TEST_VAULT_ENV");
        assert!(!spec.vault_overridden());
        let _ = std::fs::remove_dir_all(&b);
    }
}
