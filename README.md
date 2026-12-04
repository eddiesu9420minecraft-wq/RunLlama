# RunLlama — by Pikara

> **Your hardware. Your AI. Your freedom.**

RunLlama 是一個在你自己電腦上管理與執行本地 AI 模型的桌面應用程式與 CLI。
永久免費、沒有帳號、沒有訂閱、沒有廣告、沒有遙測。所有推理都在本機完成。

**目前狀態：`v0.1.0-alpha`（開發中的第一階段，尚未正式發布）。**
這份文件只描述已經實作並實測的功能；尚未完成的部分在[功能狀態](#功能狀態)中明確標示。

English summary: [see below](#english).

---

## 這個版本能做什麼

- **本地模型管理**：自動尋找本機的 GGUF 模型資料夾、手動匯入、讀取 GGUF 中繼資料（架構、量化、上下文長度、授權、MoE、mmproj 配對）、從清單移除或刪除檔案。
- **llama.cpp 後端管理**：使用你已安裝的 llama.cpp（不重複下載），以圖形介面設定 GPU Layers、Context、Batch、Threads、Flash Attention、KV Cache 量化、MoE 權重卸載、多 GPU 分配與自訂參數，並可查看完整啟動指令與原始 llama.cpp 日誌。
- **統一的模型執行狀態**：本地模型、AI 聊天、API 服務、效能測試與硬體監控共用同一個 llama.cpp 執行實例；載入在背景進行，期間可自由切換頁面，並顯示 llama.cpp 回報的實際階段與已耗時間，可隨時取消。
- **AI 聊天**：串流輸出、Markdown、程式碼高亮、LaTeX、思考內容折疊、多輪對話與歷史、切換模型、重新生成、停止、編輯訊息、System Prompt、圖片（需 mmproj）與文字檔輸入、實際 Token 統計與上下文占用。
- **真實效能數據**：提示處理速度、生成速度、首 Token 時間、Token 數、載入耗時、實體 VRAM／共享 GPU 記憶體／RAM、CPU 與 GPU 使用率、GPU 溫度與功耗。沒測過的模型顯示「尚未測速」，不會顯示猜測值。
- **Benchmark**：對已載入模型執行真實推理，匯出 JSON、CSV 與完整 llama.cpp 日誌。
- **CLI**：`runllama list / run / serve / stop / benchmark / monitor / config / remove`，與桌面程式共用同一個 Rust 核心。
- **介面**：繁體中文（預設）、簡體中文、英文；深色、淺色、跟隨系統。

## 實測結果（RTX 4050 Laptop 6GB）

以下數字由 `runllama benchmark` 在開發機上實際量測（2026-12-04），原始資料與 llama.cpp 日誌在 [`docs/benchmarks/`](docs/benchmarks/)。

測試環境：AMD Ryzen 7 7445HS、RTX 4050 Laptop 6GB、32GB RAM、Windows 11、llama.cpp build 12125（CUDA）、Context 8192、KV Cache f16、每次 256 tokens × 3 次、插電。

| 模型 | GPU 層數 | 生成速度 | 提示處理 | 首 Token | 載入 | 實體 VRAM（程序峰值） | 共享 GPU 記憶體 | RAM |
|---|---|---|---|---|---|---|---|---|
| Qwen3-4B-Instruct-2507 Q4_K_M (2.33 GB)，第 2 次 | 37/37 | 54.9 tok/s | 2007 tok/s | 48 ms | 2.4 s | 3705 MiB | 110 MiB | 2941 MiB |
| Qwen3-4B-Instruct-2507 Q4_K_M，第 1 次 | 37/37 | 34.4 tok/s | 1481 tok/s | 77 ms | 3.0 s | 3705 MiB | 166 MiB | 3317 MiB |
| Qwen3.5-9B Q4_K_M (5.29 GB) + mmproj (0.86 GB) | 15/33 | 10.9 tok/s | 74 tok/s | 1311 ms | 11.9 s | 3945 MiB | 1062 MiB | 7199 MiB |

**解讀這些數字前請注意：**

- 4B 兩次測試相隔約 2 分鐘、設定完全相同。第 1 次 GPU 平均功耗只有 56 W（第 2 次 74 W），而且當時有一個與 RunLlama 無關的 `ffmpeg.exe` 正在使用 GPU。兩次結果都保留，沒有挑選。
- 9B 模型連同視覺投影模型（mmproj）放不進 6GB 顯存，llama.cpp 自動只把 15/33 層放上 GPU，其餘由 CPU 執行，所以慢很多。這是如實呈現，不是錯誤。
- 測試時其他程式約占用 1.4–2 GB 顯存。這是單一機器的結果，不代表其他硬體的表現。

## 建置

需求：Rust（stable）、Node.js 20+、Windows 上需要 MSVC Build Tools 與 WebView2。

```powershell
npm install
npm run tauri build          # 桌面程式與安裝檔
cargo build --release -p runllama-cli   # CLI
cargo test -p runllama-core  # 核心單元測試
```

產物：

- `target/release/runllama-desktop.exe` — 桌面程式（安裝後捷徑名稱為 RunLlama；與 CLI 分開命名，因為 Windows 檔名不分大小寫）
- `target/release/bundle/nsis/` — Windows 安裝檔
- `target/release/runllama.exe` — CLI

RunLlama 不內含 llama.cpp。請自行安裝 [llama.cpp](https://github.com/ggml-org/llama.cpp) 的 release；RunLlama 會在常見位置尋找 `llama-server`，也可以在「設定 → 推理引擎」手動指定。

## CLI

```
runllama list                       列出本地模型
runllama run <model>                載入模型並在終端機聊天
runllama serve <model>              啟動 OpenAI 相容 API（預設 127.0.0.1:8080）
runllama stop                       停止 serve 啟動的伺服器
runllama benchmark <model>          實測速度與記憶體，可 --json / --csv / --log 匯出
runllama monitor                    即時硬體使用狀況
runllama config [show|discover|add-dir|remove-dir|set-server]
runllama remove <model>             從清單移除（--delete-file 才會刪檔）
```

`<model>` 可以是檔案路徑或檔名的一部分。`pull`、`image`、`video` 尚未實作，執行時會明確告知並以非零代碼結束。

## 功能狀態

| 功能 | 狀態 |
|---|---|
| Tauri 桌面程式、基礎 UI、三語系、主題 | ✅ 已實作 |
| 本地 GGUF 模型管理 | ✅ 已實作並實測 |
| llama.cpp 後端（CUDA、CPU、CPU+GPU 混合） | ✅ 已在 RTX 4050 實測 |
| AI 聊天 | ✅ 已實作（圖片輸入的實測範圍見 CHANGELOG） |
| 真實效能統計、Benchmark、硬體監控 | ✅ 已實作並實測（Windows） |
| CLI：list / run / serve / stop / benchmark / monitor / config / remove | ✅ 已實作 |
| Vulkan 後端 | ⚠️ 介面可選擇裝置，但本機沒有 Vulkan 版 llama.cpp，**尚未實測** |
| 多 GPU、MoE 專家卸載 | ⚠️ 參數已接上 llama.cpp，**尚未實測**（開發機只有一張獨顯，且本機沒有 MoE 模型） |
| `/v1/embeddings` | ⚠️ 由 llama-server 提供，**尚未實測** |
| Hugging Face 搜尋與下載、下載管理 | ⏳ 規劃於 v0.2.0-alpha |
| ComfyUI 圖片／影片生成 | ⏳ 規劃於 v0.3.0-alpha |
| 語音、Agent、MCP、RunLlama 自有 API 閘道 | ⏳ 規劃於 v0.4.0-alpha |
| macOS、Linux | ⏳ 程式碼以跨平台方式撰寫，但**從未在這些平台建置或測試** |

## 原則

- 永久免費、完整開源；沒有 VIP、付費牆、訂閱或廣告。
- 不限制本地生成次數，不強制登入。
- 不設定人為的最低顯存門檻：顯存不足時會建議設定並改用 CPU 混合推理；真的跑不動時會說明原因。
- 不虛報效能：實測值與估算值分開標示，共享 GPU 記憶體不會被當成實體顯存。
- 預設完全本地運行，不收集任何資料。

## 授權

**專案授權尚未選定**，將由專案擁有者決定。在此之前請勿假設任何開源授權條款適用。
第三方元件見 [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md)。安全性相關見 [SECURITY.md](SECURITY.md)。

---

## English

RunLlama is a free, local-first desktop app and CLI for managing and running AI models on your own hardware. No account, no subscription, no ads, no telemetry.

Status: `v0.1.0-alpha`, first development stage, not released. It currently provides local GGUF model management, llama.cpp process management (CUDA / CPU / hybrid, tested on an RTX 4050 Laptop 6 GB), a streaming chat UI, real measured performance statistics, a benchmark with JSON/CSV/log export, hardware monitoring (Windows), and a CLI that shares the same Rust core.

Not implemented yet: model downloads, ComfyUI image/video generation, voice, agents, MCP. Vulkan, multi-GPU, MoE offload and embeddings are wired through to llama.cpp but untested. macOS and Linux have never been built or tested.

The project licence has not been chosen yet.
