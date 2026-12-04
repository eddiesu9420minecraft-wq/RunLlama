# RunLlama 開發進度（接續用）

> 給下一個工作階段：先讀這份文件，再讀 `docs/DEVLOG.md`（詳細測試紀錄）。
> 規則：未經實測不得標記完成；不得捏造測試結果；每完成一個階段就 commit；未經使用者同意不得發布正式版本。
> 授權：MIT（已由使用者選定）。保留橘色品牌風格。

## 目前狀態

- 版本：`0.1.0-alpha`（未發布）
- 最後更新：2026-12-04
- 建置：`npm run tauri build`（桌面版 `target/release/runllama-desktop.exe`、安裝檔 `target/release/bundle/nsis/`）、`cargo build --release -p runllama-cli`（`runllama.exe`）
- 測試建置：`node node_modules/@tauri-apps/cli/tauri.js build --no-bundle --features automation`，以環境變數 `RUNLLAMA_CDP_PORT=9333` 啟動後可用 DevTools Protocol 自動操作（腳本放在工作階段暫存區，未納入 repo）
- 開發機 PATH 有一筆 `C:\Program Files\GitHub CLI"`（多一個引號），在 PowerShell 先執行 `$env:PATH = ($env:PATH -replace '"','')` 才能呼叫 node

## 需求佇列（使用者 2026-12-04 指定的順序）

| 階段 | 內容 | 狀態 |
|---|---|---|
| P0 | 核心 Bug：多模型同時載入、視覺模型載入、圖片/文字/檔案上傳、載入/卸載/切換的記憶體釋放、思考內容串流解析、多模型連接埠衝突、VRAM/RAM 不足防護 | 進行中 |
| Gateway | 內網 API Gateway：`sk-` API Key（雜湊儲存、權限、期限）、用量統計（SQLite、圖表、CSV/JSON）、用量限制（各時間窗、RPM/TPM/並行、429 + Retry-After） | 未開始 |
| P1 | llama.cpp 管理中心：偵測、從官方 GitHub Releases 下載安裝（驗證完整性）、**檢查更新、一鍵更新、版本切換、回滾**、多版本共存/降級/移除、匯入自編譯版本、啟停服務、日誌；**更新前檢查硬體相容性（CUDA/Vulkan/CPU 版本與驅動），保留可運作的舊版本，不破壞現有推理環境** | 未開始（使用者 2026-12-04 再次確認納入本輪） |
| P2 | Hugging Face 模型中心：搜尋/排序/篩選、相容性估算、下載佇列（續傳、分片 GGUF、mmproj、容量檢查、完整性驗證）、Token 安全儲存；**預設直接使用 Hugging Face 官方來源，不加人為限速、付費加速、會員限制或廣告** | 未開始（使用者 2026-12-04 再次確認納入本輪） |
| P3 | UI：預設 120%、80–200% 全域縮放、聊天正文 18px、Noto Sans TC、高 DPI、增量渲染 | 未開始 |
| 追加 1 | 附件預覽、自訂右鍵選單、移除瀏覽器痕跡、WebView2 評估 | **大部分完成並實測**，見下方「附件預覽與右鍵選單」；未實測項目已列出 |
| 追加 2 | File Engine 與智慧上下文：附件不再整份塞進上下文；分塊、索引、關鍵字搜尋、可選本地 Embedding RAG；file_list/file_info/file_search/file_read/file_page 工具；不支援工具呼叫的模型自動檢索；來源檔名/頁碼/行號引用；文件內容視為不可信資料；剩餘上下文計算與附件 Token 顯示；全文摘要分段處理；全文讀取前確認容量；內網 API 支援與 API Key 權限隔離；CYW Mod SDK 解析器擴充介面；驗收：大型 PDF、多文件、大型程式碼專案、4096/8192/16384 上下文、檢索準確率、記憶體、速度 | 未開始（使用者 2026-12-04 追加，排在下一步） |
| P4 | 驗收：真實模型、多模型、視覺、llama.cpp 安裝/更新/回滾、HF 下載中斷恢復、修改前後資源占用與速度比較 | 未開始 |

## Gateway 路由規範（使用者指定，2026-12-04）

- Base URL `http://<IP>:<PORT>/api/v1`，預設埠 8080（可自訂），預設只監聽 127.0.0.1。
- 推理 API 相容 OpenAI SDK；`Authorization: Bearer sk-...`。
- 用量查詢、剩餘額度、重置時間。
- 內網存取必須手動啟用並設定 API Key；跨裝置建議 HTTPS（API Key 不明文傳輸）。
- 管理端點獨立：`/api/admin/v1`，需要管理員權限。
- API 管理中心：一鍵複製 Base URL、API Key、呼叫範例。
- 未來 XAgent、PikaraScienceStudio、RunX IDE 統一使用此 API。
- 永久免費：沒有付款、充值、訂閱或付費解鎖。

## P0 調查結果（根因）

| 問題 | 根因（已確認的證據） | 狀態 |
|---|---|---|
| 視覺模型無法載入 | 使用者 16:43 才把 Qwen3.6-35B-A3B 的 `mmproj-F16.gguf` 放進資料夾，但模型索引只在程式啟動時掃描（16:34），索引裡沒有這個 mmproj，載入時就不帶 `--mmproj`，模型變成純文字、圖片被拒收。 | **已修復**：載入前重新索引模型所在資料夾（`models::refresh_folder`），本地模型頁開啟時也會重新掃描。實測：先建立只有 LLM 的資料夾並索引（mmproj 為空），之後才放入 mmproj、不重新掃描，直接載入 → 指令帶 `--mmproj`、multimodal=true，正確回答紅藍圖片。使用者的 Qwen3.6-35B-A3B-UD-Q2_K_XL + mmproj-F16：14.1 s 載入、41/41 層、正確回答「上綠下黃」、23.3 tok/s。 |
| 無法上傳圖片與檔案 | (1) Tauri 預設攔截拖放，網頁收不到拖進來的檔案；(2) 不支援貼上圖片；(3) WebP 在選單中可選，但 llama.cpp 的圖片解碼器（stb_image）不支援 WebP；(4) 文字檔一律用 UTF-8 讀取，Big5 等編碼會亂碼；PDF/DOCX 不支援；(5) 沒載入模型時附件按鈕停用；非視覺模型直接拒收圖片。 | **已修復**：後端 `attach.rs` 依檔案內容判斷類型；PNG/JPEG 原樣傳送，WebP/GIF/BMP/TIFF 轉 PNG；文字檔偵測 BOM/UTF-8/UTF-16/Big5 等編碼；擷取 PDF 文字層與 DOCX 文字；拒收二進位檔。前端改用系統檔案對話框、Tauri 拖放事件、貼上；沒有載入模型也能先加附件；送出時才檢查視覺能力並說明原因。實測（測試建置 + Qwen3.5-4B）：WebP、TIFF 圖片回答正確；Big5 TXT、PDF、DOCX 內容回答正確；EXE 被拒並提示；非視覺模型送出圖片時不送出、附件保留、顯示 mmproj 說明。**未實測**：系統檔案對話框與實際從檔案總管拖放（無法以自動化觸發，貼上測試使用合成的 paste 事件）。 |
| 記憶體釋放 | 正常關閉視窗時 llama-server 會結束（實測：顯存 5426 → 1160 MiB）。但 RunLlama 被強制結束或崩潰時，llama-server 會留在背景並持續占用顯存（舊版重現：強制結束後顯存維持 4895 MiB）。 | **已修復**：Job Object（`procjob.rs`）。CLI 實測：強制結束後 llama-server 立即結束，顯存 4893 → 1188 MiB。桌面版待重新建置後實測。 |
| 思考內容串流解析 | 使用者資料庫中 12 則回覆都沒有 `<think>` 標籤混入正文（伺服器端已拆出 `reasoning_content`）。前端只在正文「開頭」是 `<think>` 時才拆分；遇到標籤被切成兩段、缺少開頭標籤（只有 `</think>`）等情況會把思考內容顯示成正文；Rust 端儲存與 CLI 完全沒有拆分。 | **已修復**：`src/lib/think.ts`（52 項檢查，含逐字元切分串流）與 `chat.rs::split_think`（6 項單元測試）。實機：Qwen3.5-4B 加上 `--reasoning-format none` 時正文帶原始 `<think>`，拆分後答案「42」、思考 580 字元；整合測試 `tests/live_reasoning.rs`。GUI 串流畫面待實測。 |
| 推理效能回退（Qwen3.6-35B-A3B：27.5 → 23 tok/s） | 視覺修復後一律帶 `--mmproj`；llama.cpp 為它預留約 1.1 GB VRAM，`-ngl auto` 因此把 MoE 專家溢出層數從 33 增加到 38（介面仍顯示 41/41）。llama.cpp 版本、FA、KV、`-lv 4`、UI 渲染、請求參數都已逐項排除。完整數據見 `docs/PERF_REGRESSION_2026-12-04.md`。 | **已修復**：新增「視覺模組位置」設定（自動／GPU／CPU）。自動模式在顯示卡放不下時先不載入 mmproj，送出圖片時才重新載入（實測 8.7 s，圖片辨識正確）。同一實例交錯實測：22.01 → 25.12、22.59 → 25.02 tok/s。**27.5 目標尚未證實**：測試期間 Firefox 播放影片（約 1.6 核 CPU、26% GPU），同時段原生 llama.cpp 也只有 26.2–26.5；需要在安靜的機器上重測。 |
| 無法同時載入多個模型 | 架構限制：`ModelManager` 只管理一個 llama-server，載入新模型會先關掉舊的。 | 待修 |
| 連接埠衝突 | 目前只有一個實例。多實例時 `free_port()` 綁定後釋放再交給 llama-server，兩個同時載入可能拿到同一個埠；指定固定埠時也沒有檢查是否被其他實例占用。 | 待修 |
| VRAM/RAM 不足導致崩潰 | 尚未實測。llama.cpp 的 `--fit` 會依剩餘顯存配置層數；RAM 沒有任何載入前檢查。 | 待修 |

## 附件預覽與右鍵選單（2026-12-04）

實作：
- 附件存放：`attach.rs` 的本地附件庫（`%APPDATA%/RunLlama/attachments/<sha256>.orig|.payload`）。訊息只存檔名、大小、類型、縮圖（最長邊 320 px）；內容在送出或預覽時才讀取。啟動時清除沒有任何訊息引用、超過 24 小時的檔案。
- 損毀或不支援的檔案以「檔案資訊」附加（名稱、大小、偵測類型、SHA-256、原因），送給模型時只附一行說明，不會失敗或崩潰。
- 預覽（`AttachmentPreview.tsx`，開啟時才載入）：圖片（縮放／實際大小）、PDF（pdf.js 逐頁繪製、上下頁、擷取文字分頁）、Markdown（渲染／原始碼）、JSON（格式化＋高亮）、CSV/TSV（表格，前 500 列）、程式碼（highlight.js）、大型文字（停用高亮、分段顯示）。預覽可另存新檔、複製圖片、移除、重新選擇。
- 右鍵選單（`OverlayHost.tsx`）：輸入框（剪下/複製/貼上/復原/全選）、聊天訊息（複製/複製整則/全選/重新生成）、圖片（預覽/複製圖片/另存圖片）、附件（預覽/另存/重新選擇/移除）、對話（重新命名/匯出 Markdown/JSON/刪除）、本地模型（啟動/停止/設定/開啟所在資料夾/移除）。方向鍵、Home/End、Enter、Esc、Shift+F10。
- 瀏覽器痕跡：見 `docs/WEBVIEW2.md`。

實測結果：
| 項目 | 結果 |
|---|---|
| 單元測試（附件庫：縮圖尺寸、損毀 PNG、EXE、路徑穿越 id、清理） | 7/7 通過 |
| 預覽：Markdown（KaTeX 1、高亮 5）、JSON 格式化、CSV 501 列表格、JS/HTML 只高亮 | 通過；預覽 `script.js`、`page.html` 後 `document.title` 仍為 RunLlama（未執行） |
| 300 頁 PDF（1.4 MB）| 逐頁繪製；方向鍵與按鈕翻到第 5 頁；擷取文字分頁正常 |
| 損毀 PDF、截斷 PNG、非 Word 的 ZIP | 顯示檔案資訊與原因 |
| 40 MB 檔案 | 拒收並提示上限 |
| 3.3 MB 程式碼 | 停用高亮、分段顯示，文字截斷於 40 萬字元並標示 |
| 右鍵選單（測試建置，事件送進真實處理函式） | 全部選單項目正確；剪下→剪貼簿、復原、貼上、全選、複製整則訊息、重新命名（自訂對話框）、刪除確認（自訂對話框，取消後仍在）、複製圖片（剪貼簿 256×256） |
| **正式版、真實滑鼠右鍵** | 輸入框 → RunLlama 編輯選單；對話 → 重新命名/匯出/刪除；側邊欄 → 無選單；**沒有出現 Edge 預設選單** |
| **正式版、真實鍵盤** F12、Ctrl+Shift+I、Ctrl+Shift+J、Ctrl+P、Ctrl+F、Ctrl+U | 沒有開出任何視窗（DevTools、列印、尋找、原始碼），程式持續回應 |
| 150% 縮放（測試建置以 DevTools 模擬 devicePixelRatio 1.5，1280×820 與 940×600，四個頁面） | 無水平溢出、無截斷 |
| 記憶體（RunLlama + WebView2 私有記憶體，同一實例） | 聊天頁 303–382 MiB；加入 5 個附件（含 1.4 MB PDF、3.3 MB 程式碼）+0～18 MiB；開啟 PDF 預覽並翻 10 頁 +200～270 MiB（主要在 WebView2 GPU 程序）；關閉後回到 446–544 MiB；連續三輪不持續增加 |
| 推理速度 | 預覽與選單不在推理路徑上；本輪未重新量測 tok/s |

未實測（需要使用者實機或無法自動化）：
- 正式版「本地模型」列的真實右鍵與「開啟所在資料夾」（UI Automation 找不到表格列；測試建置中選單內容正確，但沒有實際執行開啟資料夾）。
- 中文輸入法實際組字輸入。
- Windows 系統層級 150% DPI（需要登出；只做了 devicePixelRatio 模擬）。
- 系統檔案對話框、從檔案總管拖放、匯出對話的儲存對話框。

## 已完成（含實測）

- 階段 1 全部功能，見 `docs/DEVLOG.md`。
- 單一模型的背景載入、狀態同步、取消、失敗重試（2026-12-04，已實測）。

## 下一步

依上表 P0 順序逐項修復，每項實測與回歸測試後 commit，並更新本文件。
