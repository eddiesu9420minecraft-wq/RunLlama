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
| 3 | 多模型同時載入與記憶體預算 | 未開始 | |
| 4 | 上傳與 mmproj 動態載入 | 動態載入已完成（c9bc9df）；卸載與常駐比較未做 | |
| 5 | `ssd://` 持久化儲存 | 未開始 | |
| 6 | 更新後舊版 EXE 殘留清理 | 未開始 | |
| 7 | AutoTune | 未開始 | |
| 8 | Rust 推論引擎 | 未開始 | |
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
