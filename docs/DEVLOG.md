# RunLlama 開發紀錄

每個階段記錄：修改內容、測試方式與結果、尚未實測的部分、已知問題、下一步。
所有數字都是在開發機上實際量測；估算值會明確標示。

開發機：AMD Ryzen 7 7445HS（8C/16T）、NVIDIA RTX 4050 Laptop 6GB + Radeon 740M、32GB RAM、Windows 11 25H2、llama.cpp build 12125（CUDA）。

---

## 2026-12-04 · 階段 1（v0.1.0-alpha）

### 修改內容

- Rust workspace：`runllama-core`（核心）、`runllama-cli`（`runllama`）、`src-tauri`（桌面程式），CLI 與 GUI 共用核心。
- 本地模型管理、llama.cpp 後端管理、AI 聊天、真實效能統計、Benchmark、硬體監控、API 服務頁、設定、三語系與主題。詳見 [CHANGELOG](../CHANGELOG.md)。

### 測試結果（GUI 實機驗收）

以 WebView2 遠端除錯（只在 `automation` 測試建置啟用）驅動真實程式，所有操作都打到真正的 llama-server。

| 項目 | 結果 |
|---|---|
| 所有頁面以真實資料呈現 | 通過 |
| 切換推理引擎、移除模型資料夾 | 通過 |
| 啟動設定：記憶體估算、指令預覽、保留參數（如 `--host`）被拒 | 通過 |
| 串流聊天：Markdown 表格、程式碼高亮、KaTeX | 通過 |
| 多輪記憶、重新生成、編輯後重送、停止生成 | 通過 |
| System Prompt、文字檔附件；無 mmproj 的模型拒收圖片 | 通過 |
| 視覺模型（Qwen3.5-4B + mmproj）：紅藍雙色測試圖 | 通過，回答「The left half is red and the right half is blue.」 |
| API：無金鑰 `GET /v1/models` | 401 |
| API：有金鑰 `GET /v1/models`、`POST /v1/chat/completions` | 200，回覆「Pong.」 |
| API 金鑰不出現在命令列 | 通過 |
| GUI Benchmark（Qwen3-4B，2 × 128 tokens）與 JSON/CSV/log 匯出 | 60.3 tok/s；三種檔案皆產生 |
| 無效自訂參數 → llama-server 結束 → 失敗對話框顯示真實原因與日誌 | 通過（`error: invalid argument: --definitely-not-a-flag`） |
| 語言（繁中／簡中／英）、主題（淺／深／跟隨系統） | 通過 |
| 最小視窗 940 × 600 | 修正後通過（見下方） |

---

## 2026-12-04 · 修正：模型載入流程、UI 卡頓、重複載入

使用者回報兩個問題：載入模型時 UI 像是卡死；在本地模型載入後進入聊天還要再載入一次。

### 根本原因

先量測再修改。在舊版載入 Qwen3.5-9B（11 秒）期間，每 50 ms 量一次 JS 主執行緒延遲、並持續呼叫同步與非同步指令：

- 主執行緒最大延遲 14 ms、沒有任何 long task；同步指令 `server_log` 最慢 4 ms。**Rust 後端沒有阻塞 UI 執行緒。**
- 真正的問題在狀態設計：
  1. `server_start` 這個 IPC 呼叫會一直掛著，直到模型就緒（逾時上限 30 分鐘）。UI 只能從「呼叫還沒回來」知道正在載入，沒有階段、沒有已耗時間、也沒有取消按鈕，所以看起來像當掉。
  2. 前端各自保存「目前載入哪個模型」，只用自己發出的呼叫結果更新。聊天頁的模型選單會直接觸發載入；載入中也可以從別頁再發起一次；相同模型相同設定的請求一律重啟 llama-server。
  3. llama.cpp 日誌一行一個事件送進 WebView（每次載入數百行）。

### 修改

- `ModelManager`（`crates/runllama-core/src/server.rs`）成為 llama-server 程序與狀態的唯一擁有者：`idle → loading(stage) → ready`、`unloading`、`failed`。每次變更都以 `model-state` 事件推送，所有頁面只讀這一份狀態。
- `server_start` 只驗證並排入背景工作，立即返回。
- 相同模型＋相同設定：已就緒或正在載入時不重啟。不同請求：先結束並回收舊程序，再啟動新程序。
- 載入階段取自 llama.cpp 實際日誌（配置 GPU 層數、讀取權重、建立上下文、暖機、視覺投影模型）。llama.cpp 不提供百分比，所以使用不定進度條並顯示實際已耗時間，不顯示假百分比。
- 可取消載入；失敗時顯示真實原因、指令與日誌尾段；可從對話框或模型列重試。
- 本地模型列表每列顯示：未載入／載入中（含已耗時間）／已就緒／卸載中／載入失敗。
- 日誌每 120 ms 批次送出；單一實例保護；啟動時不再等待 NVML/PDH 初始化與殘留程序清理。
- Windows 檔名不分大小寫，`RunLlama.exe`（GUI）與 `runllama.exe`（CLI）在建置資料夾其實是同一個檔案、會互相覆蓋。桌面程式改名為 `runllama-desktop.exe`（安裝後捷徑仍為 RunLlama）。

### 驗收結果（新版，實機）

量測方式：`automation` 測試建置以 DevTools Protocol 點擊真實按鈕；正式版（無除錯埠）以 Windows UI Automation 操作真實按鈕與輸入框；llama-server 程序數以 `tasklist` 每輪取樣；VRAM 以 NVML 讀取驅動回報的使用量。

**載入期間連續切換頁面**

| 情境 | 點擊到就緒 | llama.cpp 回報載入 | 載入期間切頁次數 | 最慢一次切頁 | UI 主執行緒最大延遲 | 同時存在的 llama-server |
|---|---|---|---|---|---|---|
| Qwen3-4B，從本地模型載入（連點 5 次） | 3.2 s | 2.7 s | 4 | 265 ms¹ | 13 ms | 1 |
| Qwen3.5-9B（+mmproj），從本地模型載入 | 6.7 s | 6.6 s | 9 | 271 ms¹ | 16 ms | 1 |
| 聊天頁從 4B 切換到 9B | — | 11.8 s | — | — | 14 ms | 1 |
| **正式版** Qwen3-4B（UI Automation，連點 3 次） | 3.7 s | 2.7 s | 16 | 21 ms² | — | 1 |

¹ 包含測試腳本等待頁面切換完成的輪詢時間。² UI Automation `Invoke` 的返回時間。

狀態事件序列（實際收到）：`loading:starting → fit → tensors → context → warmup → (mmproj) → ready`。

**從本地模型載入後直接聊天（不再載入）**

| 模型 | 首 Token | 生成速度 | llama-server PID 不變 | 程序數 |
|---|---|---|---|---|
| Qwen3-4B（測試建置） | 58 ms | 55.3 tok/s | 是 | 1 |
| Qwen3-4B（**正式版**） | 39 ms | 54.5 tok/s | 是 | 1 |
| Qwen3.5-9B（測試建置） | 484 ms³ | 10.7 tok/s | 是 | 1 |

³ Qwen3.5 是推理模型，首 Token 是思考內容的第一個 token。這題（「天空通常是什麼顏色？只用一個詞回答。」）它先思考了 1530 tokens 才回答「藍色」。

**其他**

- 相同模型＋相同設定再次請求：狀態序號不變、PID 不變，未重啟。
- 切換 4B → 9B：舊程序 663 ms 後結束、新程序 683 ms 時出現；全程沒有兩個 llama-server 同時存在。顯存：載入 4B 時 5069 MiB → 釋放後 1382 MiB → 載入 9B 後 5309 MiB（整張卡，含其他程式約 1.4 GB）。
- 取消載入：126 ms 回到未載入，llama-server 程序 0 個。
- 載入失敗：列顯示「載入失敗 · 查看原因」，對話框顯示 llama.cpp 的錯誤；修正參數後從列上「重試」成功（37/37，1.9 s）。
- 正式版從 UI 卸載後 llama-server 程序 0 個。

**冷啟動**（從啟動 exe 到首頁顯示資料，測試建置，以 50 ms 間隔輪詢，誤差約 ±50 ms）

| | 修改前 | 修改後 |
|---|---|---|
| 重建後第一次啟動 | 4.4 s | 1.5 s |
| 之後的啟動 | 1.9–2.0 s | 0.66–0.94 s |

正式版沒有除錯埠，無法量到「首頁顯示資料」的時間；只量到視窗建立時間（58 ms），這不代表介面已可用。

### CLI 重新測速

CLI 已改用新的 `ModelManager`，`runllama benchmark` 正常。結果見 README 與 `docs/benchmarks/`。Qwen3-4B 兩次相同設定的測試分別為 34.4 與 54.9 tok/s：第 1 次 GPU 平均功耗只有 56 W（第 2 次 74 W），而且當時有一個與 RunLlama 無關的 `ffmpeg.exe` 正在使用 GPU。兩次都保留。

---

## 2026-12-04 · 專案授權

專案擁有者選定 MIT 授權：新增 `LICENSE`，並寫入 Cargo workspace 與 `package.json`。

---

## 2026-12-04 · P0：視覺模型載入與附件上傳

### 根本原因

- 視覺：模型索引只在程式啟動時掃描。使用者在 RunLlama 執行後才放入 mmproj，索引不知道它，載入時不帶 `--mmproj`。
- 附件：Tauri 攔截了作業系統的拖放、不支援貼上、llama.cpp（stb_image）無法解碼 WebP/TIFF、文字檔一律以 UTF-8 讀取、不支援 PDF/DOCX、未載入模型時附件按鈕停用。

### 修改

- `models::refresh_folder`：載入前重新索引模型所在資料夾；本地模型頁開啟時重新掃描。
- `attach.rs`：依內容（magic bytes）判斷類型，圖片轉檔、文字編碼偵測（chardetng）、PDF 文字層、DOCX 文字；大小上限 32 MB（純文字 4 MB），文字超過 40 萬字元會截斷並告知；PDF 解析器 panic 時以錯誤回報，不會讓程式結束。
- 聊天頁：系統檔案對話框、Tauri 拖放事件、貼上（原始位元組經 IPC 送到後端）、送出時檢查視覺能力。

### 測試結果（測試建置，實際推理）

| 項目 | 結果 |
|---|---|
| 單元測試 `attach`（Big5、UTF-8/BOM/UTF-16、二進位拒收、WebP→PNG 像素比對、DOCX XML、截斷） | 6/6 通過 |
| 讀取 9 種檔案 | Big5 TXT（偵測為 Big5）、DOCX、PDF 文字正確；WebP/BMP/GIF/TIFF → PNG；PNG 原樣；EXE 拒收 |
| Qwen3.5-4B + mmproj：WebP（上綠下黃） | 「The top half is green and the bottom half is yellow.」 |
| Qwen3.5-4B + mmproj：TIFF（左紅右藍） | 「The left half is red and the right half is blue.」 |
| Big5 會議紀錄 | 「日期：十二月十八日星期五 地點：台北第三會議室」 |
| PDF 祕密數字 | 「7391」 |
| DOCX | 「Project codename: PIKARA-ORANGE, launch budget: 4,200 dollars & 3 people.」 |
| Qwen3-4B（無 mmproj）送出圖片 | 未送出、附件保留、顯示 mmproj 說明 |
| 先索引、後放入 mmproj、不重新掃描直接載入 | 指令帶 `--mmproj`，回答紅藍正確 |
| 使用者的 Qwen3.6-35B-A3B-UD-Q2_K_XL + mmproj-F16 | 載入 14.1 s、41/41 層、回答「上綠下黃」、生成 23.3 tok/s、首 Token 2.61 s |

未實測：系統檔案對話框、從檔案總管實際拖放（無法自動化）；貼上測試使用合成的 paste 事件（處理函式與 IPC 為真實程式碼）。

---

## 尚未實測

- Vulkan 後端（本機沒有 Vulkan 版 llama.cpp）、多 GPU、MoE 專家卸載、`/v1/embeddings`、區網（LAN）模式。
- 真正的記憶體不足（OOM）載入失敗：判斷邏輯有單元測試，但沒有在實機上觸發。
- 儲存檔案對話框（Benchmark 匯出）：匯出功能本身已測，系統對話框無法自動化。
- macOS、Linux：從未建置或測試。
- 正式版的畫面截圖：用 Windows 截圖 API 擷取失敗（得到空白影像）。文件中的截圖都來自 `automation` 測試建置，前端程式碼與正式版相同。

## 已知問題 {#known-issues}

- 記憶體建議是估算值，偏保守：例如建議 Qwen3-4B 放 29/37 層，而 llama.cpp 的自動配置實際放了 37/37 層。已改用 NVML 回報的可用顯存，但尚未重新比對。
- 940 × 600 最小視窗下，本地模型表格的刪除按鈕需要水平捲動才看得到。
- 新產生的 exe 第一次啟動偶爾出現「存取被拒」，幾秒後重試即可，推測是防毒軟體正在掃描新檔案。未更動任何防毒設定。
- Qwen3.5 系列推理模型即使問簡單問題也會先長時間思考；這是模型行為，RunLlama 目前沒有提供關閉思考的選項。
- 開發過程中曾執行 `ollama list`，意外啟動了 Ollama 程式；RunLlama 本身從不執行 Ollama。
- 使用者 PATH 中有一筆 `C:\Program Files\GitHub CLI"`（多一個引號），會讓 cmd 找不到 node；建置時以暫時移除引號的方式繞過，系統 PATH 未修改。

## 下一步

1. 重新比對記憶體估算與 llama.cpp 實際配置，縮小差距。
2. 在可控環境實測 OOM 失敗與自動恢復建議。
3. v0.2.0-alpha：Hugging Face 搜尋與下載、下載管理（續傳、雜湊驗證、路徑安全）。
