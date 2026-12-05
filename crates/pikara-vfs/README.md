# pikara-vfs

Storage URIs for every Pikara program. MIT licensed, free forever.

| Scheme     | Meaning                                                         | Updater / uninstaller / cleaner |
|------------|-----------------------------------------------------------------|---------------------------------|
| `res://`   | Program resources. May be replaced by an update.                | Replaced on update              |
| `vault://` | Persistent data: databases, models, chats, settings, results.   | **Never deleted or overwritten** |
| `cache://` | Cache that can be rebuilt or downloaded again.                  | Safe to clear                   |
| `temp://`  | Temporary files.                                                | Safe to delete                  |

> **`vault://` means persistent, not encrypted.** Vault files are ordinary
> files in an ordinary folder. Anyone who can read that folder can read them.
> The name promises only that updates, uninstalls and cleanups leave them alone.

Planned users: RunLlama (first), Create Your World, PikaraScienceStudio,
PikaraVoiceStudio, CraftServer, XAgent, RunX IDE.

## Use

```rust
use pikara_vfs::{legacy_ssd, ProductSpec, Vfs};

let spec = ProductSpec {
    dir_name: "RunLlama".into(),
    vault_env: Some("RUNLLAMA_DATA_DIR".into()),      // tests / portable use
    vault_base_env: Some("RUNLLAMA_STORAGE_BASE".into()),
};
let vfs = Vfs::for_product(&spec).with_alias(legacy_ssd()); // ssd:// = vault://
let db = vfs.resolve("vault://runllama.db")?;
assert_eq!(vfs.resolve("ssd://runllama.db")?, db);
assert_eq!(vfs.to_uri(&db).as_deref(), Some("vault://runllama.db"));
```

### Default roots (one set per product)

| Scheme  | Windows                              | macOS                                  | Linux                                     |
|---------|--------------------------------------|----------------------------------------|-------------------------------------------|
| `vault` | `%APPDATA%\<dir>`                    | `~/Library/Application Support/<dir>`  | `$XDG_DATA_HOME/<dir>` (`~/.local/share`)  |
| `cache` | `%LOCALAPPDATA%\Pikara\<dir>\cache`  | `~/Library/Caches/Pikara/<dir>`        | `$XDG_CACHE_HOME/Pikara/<dir>`            |
| `temp`  | `%TEMP%\Pikara\<dir>`                | `$TMPDIR/Pikara/<dir>`                 | `$TMPDIR/Pikara/<dir>`                    |
| `res`   | the program's folder                 | `<App>.app/Contents/Resources`         | the program's folder                      |

Users can move a product's vault root (`location::request_move`). The default
location keeps a `storage.json` pointer to the new root. The move happens at
the next start: a rename on the same volume, or a size-checked copy on another
volume, with rollback if anything fails. `vault://` names stay valid after the move.

## Safety

* **Path traversal.** `..`, absolute paths, drive letters, UNC paths, `:` and
  names Windows cannot store are refused.
* **Links.** Every component is checked. A symlink or Windows junction on the
  way is refused, so a link planted inside a root cannot lead out of it. Size
  counts, moves and copies never follow links.
* **Deleting.** `guard::DeleteGuard` refuses to delete a vault root, anything
  inside one, or a folder that contains one. It compares the written path and
  the real location, so another name for the vault (a junction, a symlink, or
  different letter case) is caught too. A link found while deleting is removed
  as a link; what it points to is never entered.
* **Migration.** `migrate::rewrite_legacy` changes only the scheme
  (`ssd://x` to `vault://x`), so old and new names point to the same file.
  `migrate::migrate_text_files` backs up each changed file first and restores
  them all if any write fails. Data files are never moved, copied or
  downloaded again.

## Rules for Pikara programs

1. Store user data only under `vault://`. Store derived data under `cache://`.
2. Never delete under `vault://` from an updater, uninstaller or cleaner. Always delete through `DeleteGuard`.
3. An uninstaller keeps `vault://` by default. To delete vault data, the user removes the folder themselves.
4. Save names (`vault://…`), not absolute paths, wherever you can. Names stay valid when the user moves the vault.
