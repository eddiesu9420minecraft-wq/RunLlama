# RunLlama v0.2.0-alpha

RunLlama 永久免費、MIT 開源，沒有付費功能。這是第一個公開的 Pre-release，只支援 Windows x64。
RunLlama is free forever and MIT-licensed, with no paid features. This is the first public Pre-release, for Windows x64 only.

[中文](#中文) · [English](#english)

## 中文

### 下載

| 檔案 | 說明 |
|---|---|
| `RunLlama_0.2.0-alpha_x64-setup.exe` | 安裝版。安裝在目前使用者底下，不需要系統管理員權限。 |
| `RunLlama_0.2.0-alpha_x64-portable.zip` | 便攜版。資料存在程式旁的 `data` 資料夾。 |
| `SHA256SUMS.txt` | 上面檔案的 SHA-256 校驗值。 |

需要另外安裝 [llama.cpp](https://github.com/ggml-org/llama.cpp/releases)。系統需求與安裝步驟：[docs/INSTALL.md](INSTALL.md)。

### 主要功能

- 本地 GGUF 模型管理，以及 llama.cpp 程序管理（CUDA、CPU、混合）。
- 串流聊天：附件支援圖片、PDF、DOCX、Big5 文字；長文件只送出與問題相關的段落並標示來源。
- Hugging Face 模型探索與下載：暫停、續傳、SHA-256 驗證、限速。
- 同時載入多個模型，依記憶體預算限制；視覺投影模型按需載入。
- 實測效能統計、Benchmark（可匯出 JSON、CSV、日誌）、AutoTune、硬體監控。
- Agent（本機唯讀工具）與 MCP 用戶端（stdio）。
- 可搬移的 `ssd://` 資料根目錄；舊版殘留檔清理需經你確認才會刪除。
- 實驗性 Rust 推論引擎（只有 CLI）。

### 這個版本的變更

- **介面重新設計：**
  - 側邊欄可切換純圖示與展開兩種模式，並新增底部狀態列。
  - 介面文字減少約 61%，只使用 Lucide 圖示。
  - 聊天串流時的 WebView2 CPU 用量從 49.9% 降到 14.6%（以單一核心計）。
- **AutoTune（Project 40）：**
  - 新增執行緒數與 VRAM 邊界兩種候選設定。
  - Qwen3.6-35B-A3B 在 CLI 從 26.67 提升到 29.99 tok/s，在 GUI 從 24.98 提升到 28.40 tok/s。
  - 30 tok/s 的目標尚未穩定達成。
- **錯誤修正：**
  - 重新整理頁面時，會停止 llama-server 中正在進行的生成。
  - 解決視覺投影模型造成的生成變慢。
- **發行：**
  - 新增便攜版。
  - 改由 GitHub Actions 自動建置。
  - 新增安裝教學與系統需求。

### 已知限制

- 只在 Windows 11 實測過；macOS、Linux 尚未支援。
- 安裝檔沒有程式碼簽章，SmartScreen 可能會警告。
- 圖片、影片、語音生成尚未推出，預設隱藏。
- Vulkan、多 GPU、真實的記憶體不足載入失敗：都尚未實測。
- 完整清單：[CHANGELOG.md](../CHANGELOG.md)、[docs/DEVLOG.md](DEVLOG.md#known-issues)。

## English

### Downloads

| File | What it is |
|---|---|
| `RunLlama_0.2.0-alpha_x64-setup.exe` | Installer. Installs for the current user; no administrator rights. |
| `RunLlama_0.2.0-alpha_x64-portable.zip` | Portable. Data stays in a `data` folder next to the program. |
| `SHA256SUMS.txt` | SHA-256 checksums of the files above. |

[llama.cpp](https://github.com/ggml-org/llama.cpp/releases) must be installed separately. Requirements and steps: [docs/INSTALL.md](INSTALL.md).

### Main features

- Local GGUF model management and llama.cpp process management (CUDA, CPU, hybrid).
- Streaming chat. Attachments can be images, PDF, DOCX or Big5 text. For long documents, only the parts that match the question are sent, with their sources.
- Hugging Face explore and download: pause, resume, SHA-256 check, speed limit.
- Several models at once within a memory budget, and a vision projector loaded on demand.
- Measured performance stats, a benchmark (JSON, CSV and log export), AutoTune and hardware monitoring.
- An agent with local read-only tools, and an MCP client (stdio).
- A movable `ssd://` data root. Files left by older versions are removed only after you confirm.
- An experimental Rust inference engine (CLI only).

### Changes in this version

- **UI redesign:**
  - The sidebar switches between icon-only and expanded views, and a status bar was added.
  - About 61% less text in the UI, and Lucide icons only.
  - WebView2 CPU while streaming a chat reply: 49.9% → 14.6% of one core.
- **AutoTune (Project 40):**
  - Two new kinds of candidate settings: thread count and VRAM margin.
  - Qwen3.6-35B-A3B: 26.67 → 29.99 tok/s in the CLI, 24.98 → 28.40 tok/s in the GUI.
  - 30 tok/s was not reached consistently.
- **Fixes:**
  - Reloading the page now stops a running generation in llama-server.
  - The slowdown caused by the vision projector is fixed.
- **Release:**
  - A portable build.
  - Builds now come from GitHub Actions.
  - An installation guide with system requirements.

### Known limits

- Tested on Windows 11 only. macOS and Linux are not supported yet.
- The installer has no code-signing certificate, so SmartScreen may warn.
- Image, video and voice generation are not available yet, and are hidden by default.
- Not tested yet: Vulkan, multiple GPUs, and a real out-of-memory load failure.
- Full list: [CHANGELOG.md](../CHANGELOG.md), [docs/DEVLOG.md](DEVLOG.md#known-issues).
