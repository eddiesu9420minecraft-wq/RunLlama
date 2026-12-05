# CLI 實作與測試報告（2026-12-05）

分支 `feat/cli`（以 `origin/nightly` d4f4312 為基礎），PR 目標 `nightly`。不屬於 v0.2.0-alpha。
使用說明見 [CLI.md](CLI.md)。

## 做了什麼

| 範圍 | 內容 |
|---|---|
| core `instances` | 已載入模型的跨程序登錄（`<data>/instances/<pid>.json`）。`ModelManager` 在模型就緒時寫入、卸載／當機時刪除；另一個程序已載入同一模型時拒絕再載入（`loaded_elsewhere`）。桌面版不用改程式就會寫入登錄並套用這個拒絕規則。 |
| core `hub` | 大檔（≥ 32 MiB）多連線分段下載（預設 4 段，可設 1–16），每段進度存在 `<dest>.part.segs`，暫停、當機、重開都能續傳；完成後對整個檔案做 SHA-256 驗證。`<dest>.part.lock` 檔案鎖防止桌面版與 CLI 同時寫同一個檔案。新增唯讀的 `stored_tasks`；`download_root`／`index_download` 移入 core 共用。 |
| core `update` | 查 GitHub Releases、依語意化版本比較（含 alpha 等預發行標記）。 |
| CLI | `list`、`search`、`pull`、`downloads`、`run`、`load`、`unload`、`ps`、`rm`、`serve`（`-d`）、`stop`、`status`、`update`、`completions`、`path`；保留原有的 `benchmark`、`autotune`、`engine`、`monitor`、`config`。全域選項 `--json`、`--quiet`、`--data-dir`。推理參數可與桌面版的啟動設定檔共用（`--save-profile`／`--no-profile`）。 |
| 安裝檔 | `beforeBundleCommand` 建置 CLI；NSIS 掛勾 `src-tauri/windows/hooks.nsh` 把 `runllama.exe` 裝到程式資料夾，並詢問是否加入目前使用者的 PATH（靜默安裝用 `/ADDTOPATH`）；解除安裝時移除 PATH 與檔案。 |
| CI | Windows 與 macOS/Linux 工作都加上 `cargo test -p runllama-cli`。 |

**不相容變更**：`benchmark --json <檔案>` 改名為 `--json-file <檔案>`，因為 `--json` 已成為全域旗標。

## 自動化測試

- `cargo test -p runllama-core`：76 通過、1 忽略（live 測試）。新增的測試涵蓋：登錄不外洩金鑰、過期紀錄自動清除、分段範圍切分、分段紀錄驗證、下載鎖互斥、版本比較、選出最新 Release。
- `cargo test -p runllama-cli`：9 個單元測試，加上 4 個執行真實二進位檔的整合測試（`--help`／`--version`、四種 shell 補全、空資料目錄的 `--json` 輸出、錯誤以 JSON 輸出且結束代碼非零、`serve` 綁定非本機位址時沒有金鑰會被拒絕、`stop`）。整合測試不需要模型或網路。
- `cargo check -p runllama-app`：通過。

## 實機測試（Windows 11、RTX 4050 Laptop 6 GB；`RUNLLAMA_DATA_DIR` 指向暫存資料夾）

| 項目 | 結果 |
|---|---|
| `search stories15M` | 回傳 Hugging Face 結果 |
| `pull mradermacher/llama2.c-stories15M-GGUF:Q8_0`（25 MiB，單一連線） | 下載完成、SHA-256 驗證通過、自動加入模型庫 |
| `pull …:f16`（47 MiB，4 段） | 下載到約 8 MB 時強制結束程序；`.segs` 只記錄已寫入磁碟的 4.0 MiB。再執行同一個 `pull` 從 4.0 MiB 續傳完成，SHA-256 驗證通過，`.part`、`.segs`、`.lock` 都清除 |
| `downloads` / `downloads clear` / 不存在的 id | 列表正確；清除 2 筆；錯誤訊息正確 |
| `run stories15M "Once upon a time" -n 40 --temp 0` | 臨時載入（0.7 s、7/7 層 GPU），串流輸出、統計，結束後卸載 |
| `run … --json` | 輸出內容與統計的 JSON |
| `load qwen3-4b --ctx 4096 --kv q8_0 --flash-attn on` | 背景載入，37/37 層、ctx 4096；`load` 指令本身結束後模型仍保持載入 |
| `ps`／`ps --json` | 列出實例；JSON 與日誌中都找不到金鑰 |
| `echo … \| run qwen3-4b` 及 `run -i` 互動模式（`/clear`、`/bye`） | 直接使用已載入的實例，**沒有再載入一次** |
| 再次 `load`／`serve` 同一模型 | 回報 `already_loaded`，不重複載入 |
| 模型已載入時跑 `benchmark` | core 拒絕：`loaded_elsewhere` |
| `unload qwen3-4b --json` | 卸載，`ps` 為空 |
| `serve qwen3-4b --port 18080 -d` | 背景啟動；不帶金鑰請求得到 HTTP 401 |
| `serve … --host 0.0.0.0` 未提供金鑰 | 拒絕 |
| 前景 `serve`（金鑰由 `RUNLLAMA_API_KEY` 提供） | 帶金鑰的 `/v1/models` 正常；日誌中沒有金鑰 |
| 強制結束前景 `serve` 的程序（模擬當機） | llama-server 跟著結束，登錄紀錄在下一次 `ps` 時被清除 |
| `stop` | 停止 CLI 啟動的實例 |
| `status` | 顯示資料夾、llama-server、模型數、桌面版是否在執行、已載入模型、下載狀態 |
| `update` | 查詢成功；目前 GitHub 上沒有已發布的 Release（只有草稿），因此回報「找不到」 |
| `path add`／`status`／`remove` | 在真實 HKCU PATH 上測試前先備份；新增後移除，值逐位元相同，登錄類型（REG_SZ）保留 |
| `tauri build --bundles nsis` | 成功；掛勾已編入，`File` 指令找不到 `runllama.exe` 時會讓建置失敗，因此建置成功即表示 CLI 已放進安裝檔 |

### 桌面版與 CLI 同時運作（13:09–13:13）

用本分支的 automation release 建置啟動桌面版（`RUNLLAMA_DATA_DIR` 指向同一個暫存資料夾、CDP 9777），用 DevTools Protocol 呼叫桌面版的 `server_start`、`server_stop`、`model_state`；同時在終端機執行 CLI。這次測試沒有其他 RunLlama 在執行，也持有鎖。

| 項目 | 結果 |
|---|---|
| 桌面版載入 stories15M Q8_0 → CLI `ps` | 顯示該實例，擁有者為 `desktop app (pid 40700)` |
| CLI `run stories15M.Q8 "Once upon a time"` | 「Using … already loaded by the desktop app」；用桌面版自動產生的金鑰正常回答，**沒有第二個 llama-server** |
| CLI `load`／`serve` 同一模型 | 回報 `already_loaded`，不載入 |
| CLI `unload`（不加 `--force`） | 拒絕卸載桌面版的模型，結束代碼 1 |
| 桌面版卸載後，CLI `load` 同一模型，桌面版再 `server_start` 同一模型 | 桌面版收到 `{"kind":"loaded_elsewhere","message":"this model is already loaded by RunLlama CLI (pid 14432) at http://127.0.0.1:57197; …"}`，狀態維持 `idle`，llama-server 只有一個 |
| 桌面版載入另一個模型（f16） | 允許；`ps` 同時列出 CLI 與桌面版各一個實例 |
| CLI `unload stories15M.f16 --force` | 桌面版狀態變成 `failed`（`crashed`），符合 llama-server 被外部結束時的既有行為 |
| 收尾 | `stop` 之後關閉測試用的桌面版；llama-server 0 個，`instances/` 為空 |

未測：桌面版畫面上如何顯示 `loaded_elsewhere`（測試是直接呼叫指令，沒有截圖）。前端 `LoadFailure` 會顯示 `message` 文字，但沒有針對這個 kind 的在地化文案。

測試中發現並修正：

1. **管線卡住**：`serve -d`／`load` 的背景程序會繼承呼叫端的 stdout 管線，例如 `runllama serve -d \| tail` 會一直等到模型卸載才結束。現在產生背景程序前，會先把標準輸入、輸出、錯誤的控制代碼設為不可繼承。
2. 錯誤訊息裡的 `--api-key (or …)` 被遮蔽程式誤判成金鑰；已修正並補上測試。

## 尚未完成／未實測

- 桌面版沒有針對 `loaded_elsewhere` 的在地化文案（目前顯示英文訊息）。
- **安裝檔的 PATH 選項與安裝／解除安裝**：未實測。安裝會關閉所有 runllama-desktop.exe 並覆蓋使用者的安裝，因此由整合者在發布前統一測試。底層的 `runllama path add/remove` 已實測。
- **`runllama keys`（API 金鑰建立、重設、撤銷、額度、用量）**：等「多金鑰 API 管理」分支（`feat/api-management`，`runllama_core::gateway::keys::KeyStore`）合併到 `nightly` 後再接上，目前尚未提供。
- **`release.yml`**：`release/v0.2.0-assets` 分支還沒合併到 `nightly`。合併後，安裝版會透過 `beforeBundleCommand` 自動包含 CLI，不需要再改 workflow。屆時再檢查一次。
- **macOS／Linux**：只透過 CI 編譯並執行單元與整合測試，未在實機上測試。`path add` 在這兩個平台上是在 `~/.local/bin` 建立符號連結。
- **桌面版尚未讀取 CLI 新增的下載**：桌面版的下載佇列只在啟動時讀取資料庫，所以 CLI 在桌面版執行期間新增的下載，要等桌面版重新啟動才會出現在它的下載頁。模型完成後會進入共用的模型庫。
