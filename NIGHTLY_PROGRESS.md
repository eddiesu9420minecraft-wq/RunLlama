# 夜間自主開發進度（v0.2.0-alpha）

分支：`nightly`（從 `main` 的 b3efd81 分出；`main` 未變動）
開始：2026-12-04 夜間
規則摘要：每個模組實測後才 commit；不偽造數據；不下載大型模型；不做破壞性操作；需要使用者決定的事項列在「等你確認」。

## 等你確認（已跳過的步驟）

| 項目 | 原因 |
|---|---|
| GitHub 推送、PR、CI、Pre-release | 專案目前**沒有設定 Git 遠端**（`git remote -v` 為空）。授權範圍是 Push、PR 和 Release，但不包含「建立新的儲存庫」，而且建立公開儲存庫會公開完整的 commit 歷史。請建立或指定儲存庫（例如 `gh repo create` 或提供網址）後，我再推送 `nightly` 並開 PR。 |
| 你原本開著的 RunLlama | 調查效能時我正常關閉了它（當時沒有載入模型）。`target/release/runllama-desktop.exe` 已重新建置成含修復的版本。 |

## 任務狀態

| # | 項目 | 狀態 | Commit |
|---|---|---|---|
| 0 | 效能回退調查與修復（mmproj 佔 VRAM） | 完成，已實測；27.5 目標在無干擾環境下尚未重測 | c9bc9df |
| 0 | File Engine 核心（解析、分塊、BM25、隔離） | 核心完成（5 項測試），尚未接入聊天 | 7c196cb |
| 1 | Hugging Face 模型探索 | 完成，已實測（GUI） | 125a805 |
| 2 | 下載：暫停、續傳、SHA256、空間檢查、並行、限速 | 完成，已實測（整合測試 + GUI） | 125a805 |
| 3 | 多模型同時載入與記憶體預算 | 完成，已實測（小模型） | b01bcfb |
| 4 | 上傳與 mmproj 動態載入 | 動態載入與卸載完成，已實測；常駐與動態比較見 `docs/VISION_MODES.md`；File Engine 尚未接入聊天 | c9bc9df、19a35ad |
| 5 | `ssd://` 持久化儲存 | 完成，已實測（單元測試 + GUI 搬移） | d4e955d |
| 6 | 更新後舊版 EXE 殘留清理 | 完成，已實測（單元測試 + 模擬安裝資料夾 GUI） | 02d6f82 |
| 7 | AutoTune（含 64 位元 token 統計） | 完成 | 見下方 commit |
| 8 | Rust 推論引擎（正確性優先） | 實驗性完成（只有 CLI） | 見下方 commit；`docs/RUST_ENGINE.md` |
| 9 | Agent、MCP、創作功能 | 未開始 | |
| 10 | 整體測試、效能驗收、更新日誌 | 未開始 | |

## 工作紀錄

- 效能調查：詳見 `docs/PERF_REGRESSION_2026-12-04.md`。
  - 原生 llama.cpp：不帶 mmproj 27.72 tok/s；帶 mmproj 24.92 tok/s。
  - RunLlama 修復前後（同實例交錯測試）：22.01 → 25.12、22.59 → 25.02 tok/s。
  - 自動判斷交給 `llama-fit-params` 預演；它偏向保守（已記錄於報告）。
- 已知：Python 腳本在 Windows 以文字模式寫檔會產生 CRLF；`.gitattributes` 在 commit 時會正規化，不影響儲存庫內容。
- HF 探索與下載（後端）：`crates/runllama-core/src/hub.rs`。
  - 搜尋與倉庫檔案清單使用 HF 公開 API；SHA256 取自 LFS oid。
  - 下載：`.part` 續傳（Range）、重啟後恢復、SHA256 校驗、並行 1–6、限速、重試 5 次、空間檢查（保留 2 GiB）、不重複下載（佇列、已下載、模型庫已有）。
  - 權杖存放在 Windows 認證管理員（keyring），不寫入資料庫或日誌。
  - 實測：`live_hub` 整合測試（約 20 MB 的公開模型）通過，用時 17 秒。
- HF 探索與下載（介面）：`src/pages/Explore.tsx`、`src/pages/Downloads.tsx`，已接上路由並移除「規劃中」標籤；設定頁的隱私說明已改為說明會連線到 huggingface.co。
  - GUI 實測（自動化建置，獨立資料夾）：
    - 搜尋 stories15M 後開啟倉庫，列出 12 個量化版本。
    - 以 1 MB/s 限速下載 Q6_K（25 MB），實測 1.07 MB/s。
    - 暫停後 2 秒內位元組數不變；按「繼續」後 22.5 秒完成，SHA256 ✓，並自動加入模型庫（arch=llama，quant=Q6_K）。
    - 再次下載同一檔案被略過（already_downloaded），按鈕顯示「已在模型庫」並停用。
    - 超大檔案被拒絕（insufficient_space）。
  - 修正：限速的令牌桶原本允許 1 秒的突發流量，導致開始或繼續後短時間超速，已縮小為 1/8 秒；整合測試新增限速斷言（限 4 MB/s，實測 2.98 MB/s）。
  - 未測：需授權（gated）模型的權杖流程（沒有測試用的權杖，不使用你的帳號）；代理伺服器環境。
- 多模型同時載入（`crates/runllama-core/src/pool.rs`）：
  - 設計：主模型照舊；另外最多 3 個額外模型，各自是獨立的 llama-server（只聽 127.0.0.1、隨機埠、隨機 API Key）。
  - 預算：權重 + 視覺投影 + KV + 緩衝區，必須小於「可用 VRAM − 0.5 GB」加「可用 RAM − 2 GB」。有其他模型正在載入時拒絕，因為那時讀到的可用記憶體不準。
  - GUI 實測（兩個 25 MB 的 stories15M）：
    - 兩個模型同時就緒，主模型 PID 不變。
    - 聊天分別路由到兩者：與額外模型聊天時，主模型的日誌沒有新增；與主模型聊天時新增 5 行。
    - 預算拒絕：需要 28.1 GB，可用 20.5 GB。
    - 卸載額外模型後主模型仍在；程式關閉後沒有殘留的 llama-server。
  - 未測：兩個大型模型同時佔用 6 GB 顯示卡（為避免長時間高負載與大量記憶體佔用而未做）；額外模型尚未顯示在「API 服務」頁與日誌抽屜（只顯示主模型）。
- 視覺模組卸載：在聊天中隨圖片動態載入視覺模組後，聊天列會出現「卸載視覺模組」按鈕。
  - GUI 實測（Qwen3.5-4B）：載入 3.4 秒；卸載 2.7 秒（之後的指令列不含 `--mmproj`）；按鈕只在動態載入後出現，卸載後消失。
  - 模型的推理內容正確描述了圖片左半邊為紅色。這次 max_tokens=60 全用在思考，沒有產生最終回答，屬測試設定，不是功能問題。
- `ssd://` 儲存（`crates/runllama-core/src/storage.rs`）：
  - 預設根目錄 `%APPDATA%\RunLlama`，在安裝資料夾之外。Tauri NSIS 解除安裝程式的「刪除應用程式資料」只刪除以識別碼 `app.pikara.runllama` 命名的資料夾，不包含 `RunLlama`；更新時也不會刪除資料。
  - 搬移時：同一磁碟改名、不複製；跨磁碟先複製並核對，再刪除舊的。失敗會復原，搬移後自動改寫資料庫中的路徑。
  - 測試：7 項單元測試，包含 junction 不跟隨、檔案被鎖定時改名失敗並完整復原、路徑改寫。
  - GUI 實測（以 `RUNLLAMA_STORAGE_BASE` 指向暫存資料夾，未碰你的真實資料）：
    - 三種不合法的目標都被拒絕。
    - 要求搬移後重新啟動，搬移以同磁碟改名完成（3 個檔案）。
    - 對話保留；下載資料夾與模型資料夾的路徑都已改寫；舊資料夾只剩 `storage.json`。
  - 未測：跨磁碟搬移的 GUI 流程（只有單元測試涵蓋複製路徑；不想在你的其他磁碟上建立測試資料夾）。
- 舊版 EXE 殘留清理（`crates/runllama-core/src/cleanup.rs`）：
  - 範圍：只檢查程式本身所在、且由安裝程式建立的資料夾（有 `uninstall.exe`）；開發版與免安裝版不檢查。
  - 判定：只認列舊版程式名稱清單，以及 `runllama*` 開頭的 `.old`、`.bak`、`.tmp` 檔案。
  - 刪除：使用者確認後才刪；後端會重新掃描，只刪除仍在掃描結果中的檔案。
  - GUI 實測（把測試版複製到模擬的安裝資料夾）：
    - 找到 2 個殘留檔案，`notes.tmp` 正確略過。
    - 偽造的刪除要求（`C:\Windows
otepad.exe`）被拒絕。
    - 確認對話框列出檔案；清理後重新掃描為空。
  - 未測：真實的 NSIS 版本升級流程（目前只有 0.1.0 一個安裝版本）。
- AutoTune（`crates/runllama-core/src/autotune.rs`、`src/components/AutoTune.tsx`，位在「效能測試」頁）：
  - 只試不改變輸出的設定：目前設定、Flash Attention 開/關、ubatch 512/1024/2048、執行緒數 = 實體核心數。不改 ctx、KV 量化或模型量化。
  - 每組實際載入並量測：pp（約 786 token 的長提示）、tg（2 次 × 128 token，seed 42）、TTFT、載入時間、載入時的磁碟讀取量、VRAM/RAM 峰值、CPU/GPU 使用率。
  - 選擇方式：tg 最高；tg 差距在 1% 以內時比 pp。
  - GUI 實測（Qwen3.5-4B Q4_K_M，ctx 4096，共 50 秒）：6 組都成功，選出 ubatch-1024（tg 54.15，pp 2619，目前設定為 54.14 / 2406）；結束後模型狀態為閒置，不會留下載入中的模型。
  - 修正：第一次實測 6 組裡有 2 組在生成請求時出現「error sending request」，llama-server 日誌顯示請求根本沒有送達（沒有崩潰）。原因是重用了伺服器剛關閉的 keep-alive 連線。改為：送出前就失敗的請求重試一次（只要收到任何回應都不重試），並把閒置連線保留時間縮短為 4 秒。之後連續 3 輪共 6 組、加上完整 6 組，全部成功。
  - 載入磁碟讀取量是整個磁碟區的讀取量（llama.cpp 以 mmap 載入，行程 I/O 計數看不到），模型已在系統快取時會是 0 MB，介面上有說明。
  - 64 位元 token 統計：File Engine 的 Chunk/Hit/Excerpt token 數與文件行數改為 u64；新增測試確認 50 億可正確存取資料庫。
  - 未測：大型模型（35B MoE）上的 AutoTune（每組重新載入約 9 秒，全部約 2–3 分鐘，未在夜間模式執行以免長時間高負載）；部分 GPU 卸載的模型。
- Rust 推論引擎（`crates/runllama-core/src/engine/`，CLI：`runllama engine`；詳見 `docs/RUST_ENGINE.md`）：
  - 支援：GGUF 完整讀取（所有長度與偏移都做邊界檢查）、F32/F16/BF16/Q4_0/Q4_1/Q5_0/Q5_1/Q8_0/Q4_K/Q5_K/Q6_K、SentencePiece 分詞器、llama 架構、貪婪生成、逐步評分。
  - 分詞器：llama.cpp 自帶的 SPM 測試集 47/47 完全一致。
  - 前向計算（stories15M Q8_0/Q6_K，用 llama.cpp 的貪婪結果逐步比對，共 288 步）：
    - 首選 token 一致 285–286/288。平均 |Δ log-prob| 為 0.0105–0.0121。
    - llama.cpp 自己 CPU 和 GPU 設定之間的差異是 0.0145–0.0152，所以 Rust 引擎的差異在 llama.cpp 自身的變動範圍內。
    - 不一致的位置都是 llama.cpp 自己前兩名差距小於 0.12 的近似平手。
  - 損壞檔案測試：66 個損壞的模型副本，沒有任何一個造成崩潰。
  - 速度（CPU，15M 模型）：生成 605–622 tok/s，llama.cpp 為 2156–2409 tok/s（約慢 3.5–4 倍）；提示處理慢約 15 倍（尚未批次處理）。
  - 未做：其他架構、BPE 分詞器、GPU、mmap、非貪婪取樣；未在大於 25 MB 的模型上測試（本機沒有 llama 架構的大模型，夜間模式也不下載大型模型）。
