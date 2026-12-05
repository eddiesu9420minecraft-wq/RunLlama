# RunLlama 的資料存放位置：`vault://`

RunLlama 依照 Pikara 儲存 URI 規範（Create Your World `docs/dev-spec/STORAGE_URIS.md`），用共用的 `pikara-vfs` crate（`crates/pikara-vfs`，MIT）解析位置。

| URI | RunLlama 放什麼 | 更新／解除安裝／清理 |
| --- | --- | --- |
| `vault://` | 資料庫 `runllama.db`（聊天紀錄、設定、啟動設定、跑分、AutoTune 結果）、`models/`、`attachments/`、`benchmarks/` | **絕不刪除、絕不覆寫** |
| `res://` | 程式資料夾 | 更新時被取代 |
| `cache://`、`temp://` | 目前沒有使用 | 可清除 |

> **`vault://` 代表「永久保存」，不代表「加密」。** 檔案是一般檔案，能讀這個資料夾的人就能讀。

## 位置

- 預設位置：Windows `%APPDATA%\RunLlama`，macOS `~/Library/Application Support/RunLlama`，Linux `~/.local/share/RunLlama`。都在程式資料夾之外。
- 可以在「設定 → 儲存空間」搬移，例如移到更快的 SSD。搬移在下次啟動時進行：同一個磁碟只改名；跨磁碟先複製並核對大小，成功後才刪除舊的；失敗會 rollback。`vault://` 名稱在搬移後仍然有效。
- `RUNLLAMA_DATA_DIR` 可以直接指定位置（測試、可攜版），設定後不能在設定頁搬移。`RUNLLAMA_STORAGE_BASE` 會取代預設位置，只給搬移測試用。

## 舊名稱 `ssd://`

0.2.0-alpha 以前叫 `ssd://`。現在：

- `ssd://x` 和 `vault://x` 解析到**完全相同**的路徑，舊名稱可以繼續使用。
- 啟動時會把儲存的舊名稱自動改寫成 `vault://`，只會做一次：
  1. vault 根目錄裡的 `*.json` 設定檔先備份成 `<檔名>.pre-vault.bak`，再改寫。
  2. 資料庫需要改寫時，先用 `VACUUM INTO` 備份成 `runllama.db.pre-vault.bak`，再在同一個交易裡改寫：`settings`（例如 `autotune_last` 的 `saved_to`）、`launch_profiles`、`messages.attachments_json` / `stats_json`、`benchmarks`，以及模型路徑欄位。
  3. 任何一步失敗：交易回滾，設定檔從備份還原，舊名稱照常可用，下次啟動再試。
- 只改 scheme 前綴，路徑一個位元組都不變。**不會移動、複製或重新下載任何模型或資料檔**，也不會刪除任何資料。備份檔保留，不會自動刪除。
- 你自己輸入的聊天內容和標題，就算寫了 `ssd://` 也不會被改。

## 安全

- 名稱不能離開 vault：`..`、絕對路徑、磁碟代號、UNC、`:`、Windows 不能存的字元都會被拒絕。路上遇到 symlink 或 junction 也會被拒絕。
- 程式資料夾的清理功能透過 `DeleteGuard` 刪除。vault 裡的檔案永遠不會被列出或刪除。
- NSIS 解除安裝程式的「刪除應用程式資料」只會刪除 Tauri 的 `app.pikara.runllama` 資料夾，不包含 vault。

## CLI 與 API

```
runllama storage info [--json]     vault:// 位置、用量，以及名稱是否已遷移
runllama storage resolve <uri>     印出路徑（ssd:// 也可以，會註明這是舊名稱）
runllama storage migrate-uris      立刻遷移（平常啟動時就會自動執行）
```

Tauri 指令：`storage_info`（含 `scheme`）、`storage_resolve(uri)`、`storage_move`、`storage_cancel_move`。
