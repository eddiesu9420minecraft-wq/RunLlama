# 夜間開發交付報告：v0.2.0-alpha（2026-12-04 至 12-05）

分支：`nightly`（`main` 未變動、未合併）。每項的詳細過程與原始數據在 `NIGHTLY_PROGRESS.md`。

## 1. 交付物

| 檔案 | 大小 | SHA-256 |
|---|---|---|
| `target/release/bundle/nsis/RunLlama_0.2.0-alpha_x64-setup.exe`（安裝檔） | 9.16 MiB | `e7d6f0a968dfa9e999f4ac11316c37776bf1ccf13e61ce892f779ae17c180909` |
| `target/release/runllama-desktop.exe`（桌面程式） | 25.2 MiB | `d17a8ff316a11a35831241c59808825bce8bbc1bfa4deb499891ae25dde2726a` |
| `target/release/runllama.exe`（CLI） | 7.3 MiB | `4e7c631432899b52d7cefbca9a9a325f468688dcd4704b00d23a4676a3b1de7f` |

- 發行版 EXE 已用獨立的暫存資料夾啟動驗證：視窗有回應、資料庫建立在暫存資料夾、能正常關閉。沒有碰你的 `%APPDATA%\RunLlama`。
- 安裝檔只建置，沒有實際安裝。

## 2. 完成與未完成

| # | 項目 | 狀態 | Commit |
|---|---|---|---|
| 0 | 效能回退修復（mmproj 佔 VRAM） | ✅ 完成；重測 **27.89 tok/s**，達到 27.5 目標 | 70e8114 |
| 1 | Hugging Face 模型探索 | ✅ GUI 實測 | 5b8dcf7 |
| 2 | 下載：暫停、續傳、SHA256、空間檢查、並行、限速 | ✅ 整合測試 + GUI 實測 | 5b8dcf7 |
| 3 | 多模型同時載入與記憶體預算 | ✅ 用小模型實測 | d770694 |
| 4 | 上傳與 mmproj 動態載入、卸載 | ✅ GUI 實測 | 70e8114、dd5facf |
| 5 | `ssd://` 持久化儲存 | ✅ 單元測試 + GUI 搬移 | e52994e |
| 6 | 更新後舊版 EXE 殘留清理 | ✅ 單元測試 + 模擬安裝資料夾 GUI | 924f93f |
| 7 | AutoTune（含 64 位元 token 統計） | ✅ GUI 實測（4B 模型） | a6652a5 |
| 8 | Rust 推論引擎 | 🧪 實驗性完成（只有 CLI），已與 llama.cpp 對照 | b2452ae |
| 9a | File Engine 接入聊天（長文件問答與來源） | ✅ GUI 實測 | af847da |
| 9b | Agent（本機唯讀工具） | ✅ GUI 實測 | d1f21c1 |
| 9c | MCP 用戶端（stdio） | ✅ 整合測試 + GUI 實測 | d1f21c1 |
| 9d | 創作功能（圖片、影片、語音） | ❌ 未開始：需要額外執行環境與模型下載 | — |
| 10 | 整體測試、效能驗收、更新日誌、交付 | ✅ | 本報告的 commit |

## 3. Commit 清單（`main..nightly`，舊到新）

```
bdf81cb File Engine core: parsing, chunking, BM25 search and per-owner index
70e8114 Fix generation slowdown caused by always loading the vision projector
5b8dcf7 Hugging Face model explore and download manager
eede74c Nightly progress: HF explore/download tested
d770694 Load extra models next to the main one, with a memory budget
04e7971 Nightly progress: multi-model loading
dd5facf Unload the vision projector again after on-demand use; document modes
e52994e ssd:// storage root: movable, link-safe, never inside the program folder
924f93f Clean up files an older version left in the program folder
e808271 Nightly progress: storage and cleanup
a6652a5 AutoTune: measure launch settings that keep output identical
b2452ae Experimental Rust inference engine (CPU, llama architecture)
af847da File Engine in chat: send matching parts of long documents with sources
d1f21c1 Agent with local read-only tools, and an MCP client (stdio)
（最後一個 commit：版本 0.2.0-alpha、CHANGELOG、README、本報告）
```

## 4. 測試報告

### 自動化測試（最後一次執行）
- `runllama-core` 單元測試：**67 通過**；另有 1 項需要真實模型、預設略過（已手動執行通過）。
- 整合測試：
  - `mcp_node`（用 Node 寫的 MCP 測試伺服器）：通過。
  - `live_hub`（真實 Hugging Face 下載 + 限速）：稍早通過（14 秒，限 4 MB/s，實測 2.98 MB/s）。最後一輪沒有重跑，以免重複下載。
- 前端型別檢查（`tsc --noEmit`）：沒有錯誤。

### GUI 測試
以自動化建置，透過 WebView2 遠端除錯操作真實介面，使用獨立的資料夾。

| 測試 | 結果 |
|---|---|
| 全部 14 個頁面巡覽 | 都有內容，0 個 JS 錯誤，版本顯示 0.2.0-alpha |
| HF 搜尋與下載 | 12 個量化版本；限速 1 MB/s 時實測 1.07 MB/s；暫停與續傳正常，SHA256 ✓，自動加入模型庫 |
| 多模型 | 兩個模型同時載入，聊天分別路由；預算不足時拒絕（需要 28.1 GB，可用 20.5 GB） |
| 視覺模組 | 動態載入 3.4 秒、卸載 2.7 秒（4B）；35B 重新載入 8.7 秒 |
| `ssd://` 搬移 | 三種不合法目標被拒絕；同磁碟改名搬移；對話與路徑都保留 |
| 舊版殘留清理 | 找到 2 個，`notes.tmp` 略過，偽造的路徑被拒絕 |
| AutoTune | 修正連線重試後，6 組全部成功，選出 ubatch-1024（pp +8.9%） |
| 長文件問答 | 10.4 萬 tokens 的文件只送出 313 tokens；答案正確並標示來源行號；追問正確；短文件整份送出 |
| Agent | 計算與日期正確；兩步驟文件搜尋與閱讀正確 |
| MCP | .cmd 被拒絕；列出工具；只允許 1 個；Agent 呼叫結果正確（17+25=42）；關閉程式後沒有殘留行程 |

### 效能驗收
- Qwen3.6-35B-A3B Q2_K_XL：`runllama benchmark`，ctx 16384，400 tokens × 3。
- 結果：27.43 / 28.11 / 28.14 tok/s，平均 **27.89**，目標 27.5，**已達到**。
- 沒有載入視覺模組（「自動」模式的結果）。沒有用 GUI 聊天頁重測。

## 5. llama.cpp 與 Rust 引擎比較

詳見 `docs/RUST_ENGINE.md`。模型為 stories15M Q8_0 / Q6_K（本機唯一的 llama 架構模型）；llama.cpp 版本為 b12032。

**正確性**（逐步評分，3 個提示 × 96 步 = 288 步）

| 比較 | 首選 token 一致 | 平均 \|Δ log-prob\| |
|---|---|---|
| Rust vs llama.cpp CPU（f32 KV） | 285–286 / 288 | 0.0105–0.0121 |
| llama.cpp CPU vs llama.cpp GPU（llama.cpp 自身的差異） | — | 0.0145 |

- Rust 引擎與 llama.cpp 的差距，小於 llama.cpp 自己在不同設定之間的差距。
- 不一致的位置都是 llama.cpp 自己前兩名差距不到 0.12 的近似平手。
- 分詞器：llama.cpp 官方 SPM 測試集 47/47 一致。

**速度**（CPU，15M 模型，生成 tok/s）

| 引擎 | 生成 tok/s |
|---|---|
| llama.cpp | 2156–2409 |
| Rust | 605–622 |

- Rust 引擎約慢 3.5–4 倍。
- 提示處理約慢 15 倍，因為還沒有批次處理。

## 6. SSD（`ssd://`）報告

- **預設位置：** `%APPDATA%\RunLlama`，在程式資料夾之外。更新或解除安裝都不會刪除。
- **可搬移：** 同一磁碟直接改名；跨磁碟先複製並逐檔核對，再刪除舊的。失敗會復原，資料庫中的路徑會自動改寫。
- **拒絕的目標：** 程式資料夾、系統資料夾、磁碟根目錄、連結（junction 或 symlink）、非空資料夾。
- **測試：** 7 項單元測試，加上 GUI 同磁碟搬移實測（使用暫存資料夾）。
- **未測：** 跨磁碟搬移的 GUI 流程。為了不在你的其他磁碟上建立測試資料夾，只用單元測試涵蓋複製路徑。

## 7. 已知問題

1. ~~在生成途中重新整理頁面，不會取消後端正在進行的生成。~~ 已修正（2026-12-05）：重新整理時 IPC 會把仍在執行的 `chat_send` 再送一次，原本只取消了重送的那份；現在會停止所有進行中的聊天與 Agent 請求。實測下一個請求 0.53 秒回應（修正前要等 16–44 秒）。
2. `llama-fit-params` 估算的計算緩衝區比實際大，所以「自動」模式可能讓小模型延後載入視覺模組，即使其實放得下。
3. 額外載入的模型沒有顯示在「API 服務」頁與日誌抽屜。
4. Rust 引擎只支援 llama 架構與 SentencePiece 分詞器，沒有 mmap（整個檔案讀進記憶體）。
5. MCP 只支援 stdio；工具採預先允許清單，不會每次呼叫前詢問。

## 8. 等你確認

- **GitHub 推送、PR、CI、Pre-release：沒有執行。**
  - 原因：專案沒有設定 Git 遠端（`git remote -v` 為空）。
  - 授權範圍包含推送、PR 與發布，但不包含建立新的儲存庫，而且建立公開儲存庫會公開完整的 commit 歷史。
  - 請提供儲存庫網址或建立儲存庫後，我再推送 `nightly`、開 PR，並在驗收後發布 v0.2.0-alpha Pre-release。
- **創作功能（圖片、影片、語音）：** 需要下載 stable-diffusion.cpp、whisper.cpp 等執行環境與模型，請決定要採用哪些元件。

## 9. 下一步建議

1. 推送與 PR（等你提供遠端）。
2. 用真實的安裝流程驗證 0.1.0 → 0.2.0 升級：殘留清理與資料保留。
3. 實測跨磁碟 `ssd://` 搬移。
4. Rust 引擎：mmap、批次提示處理、執行緒池；支援 qwen2/qwen3 架構與 BPE 分詞器。
5. MCP：支援 HTTP 傳輸，並可選擇每次呼叫前詢問。
6. 創作功能的元件選型。
