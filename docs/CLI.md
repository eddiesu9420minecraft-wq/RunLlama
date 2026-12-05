# RunLlama CLI (`runllama`)

[中文說明](#中文) · [English](#english)

---

## 中文

`runllama` 是 RunLlama 的原生 Rust 命令列工具。它和桌面版用**同一套後端**（`runllama-core`）、
**同一個資料目錄與 SQLite 資料庫**：模型庫、下載佇列、啟動設定檔（每個模型的推理參數）、
llama.cpp 路徑都是共用的。在 CLI 下載的模型，桌面版重新整理模型庫就看得到；反之亦然。

所有指令都不開視窗，可以在 SSH、伺服器、排程工作或 CI 中以 headless 模式執行。
一般進度訊息寫到 stderr，答案和 `--json` 輸出寫到 stdout，方便 XAgent、Studio 或腳本解析。

### 安裝

- **安裝版（Windows）**：`runllama.exe` 會安裝在 RunLlama 程式資料夾。安裝時會詢問是否把它加入
  目前使用者的 PATH（只改 `HKCU\Environment`，不需要系統管理員權限）。靜默安裝時加上 `/ADDTOPATH`
  才會加入。之後可隨時執行 `runllama path add` 或 `runllama path remove`。解除安裝時會自動移除。
- **便攜版**：zip 內附 `runllama.exe`，資料放在程式旁的 `data` 資料夾。要從任何位置執行，
  在該資料夾執行 `.\runllama.exe path add`。
- **macOS / Linux**：從原始碼建置 `cargo build --release -p runllama-cli`。
  `runllama path add` 會在 `~/.local/bin` 建立符號連結。（macOS/Linux 只在 CI 上編譯並跑單元測試，
  **未實機測試**。）

### 全域選項

| 選項 | 說明 |
|---|---|
| `--json` | 以 JSON 輸出到 stdout（錯誤也是 `{"error": "..."}`） |
| `-q, --quiet` | 減少 stderr 訊息 |
| `--data-dir <DIR>` | 使用另一個資料目錄（同 `RUNLLAMA_DATA_DIR`），適合測試或隔離環境 |
| `--help`, `--version` | 說明與版本 |

### 指令一覽

| 指令 | 用途 |
|---|---|
| `runllama list` (`ls`) | 列出本機模型；已載入的標示 `[loaded]` |
| `runllama search <關鍵字>` | 在 Hugging Face 搜尋 GGUF 模型 |
| `runllama pull <owner/name[:QUANT]>` | 下載模型（多連線分段、進度、Ctrl+C 暫停、再執行一次即續傳、SHA-256 驗證） |
| `runllama downloads [list\|resume\|cancel\|clear]` | 管理下載佇列（與桌面版共用） |
| `runllama run <模型> [提示詞]` | 互動式終端機聊天（串流輸出）；給提示詞或從 stdin 管線輸入則回答一次後結束 |
| `runllama load <模型>` | 在背景載入並保持載入 |
| `runllama unload <模型\|pid>` / `--all` | 卸載 |
| `runllama ps` | 列出所有已載入的模型（桌面版與 CLI） |
| `runllama rm <模型> [--delete-file]` | 從模型庫移除（可選擇刪檔） |
| `runllama serve <模型>` | 啟動 OpenAI 相容 API（`-d` 背景執行） |
| `runllama stop [模型]` | 停止 CLI 啟動的伺服器與模型 |
| `runllama status` | 版本、資料夾、已載入模型、桌面版是否在執行、下載狀態 |
| `runllama update` | 檢查 GitHub Releases 是否有新版（**不會**自動下載或替換執行檔） |
| `runllama completions <shell>` | 產生 Shell 自動補全腳本 |
| `runllama path [add\|remove\|status]` | 管理使用者 PATH |
| `runllama benchmark` / `autotune` / `monitor` / `config` / `engine` | 既有的效能測試、調校、硬體監看與設定指令 |

### 不會重複載入模型

每個 RunLlama 程序（桌面版與 CLI）載入模型後，會在資料目錄的 `instances/` 留下一筆紀錄
（llama-server 的 pid、網址、擁有者）。

- `run`、`load`、`serve` 先查這份紀錄：模型已由桌面版或另一個 CLI 載入時，直接使用該實例，不再載入第二份。
- 反過來，桌面版或 CLI 要載入一個「已被另一個程序載入」的模型時，核心會拒絕
  （錯誤類型 `loaded_elsewhere`），並告訴你該實例的位置。
- 程序結束或當機後留下的過期紀錄會在下次讀取時自動清除（以 pid 與程序名稱檢查）。
- `unload` 不會卸載桌面版載入的模型，除非加 `--force`。

### 推理參數

`run`、`load`、`serve`、`benchmark`、`autotune` 都接受：

`--ngl`（`--gpu-layers`：auto/all/數字）、`-c/--ctx`（`--context`）、`--device`、`-t/--threads`、
`--kv`（`--kv-cache`，同時設定 K/V）、`--kv-k`、`--kv-v`、`--flash-attn`（`--fa`：auto/on/off）、
`--batch`、`--ubatch`、`--parallel`、`--vram-margin`、`--cpu-moe`、`--n-cpu-moe`、`--tensor-split`、
`--main-gpu`、`--mlock`、`--no-mmap`、`--vision`（auto/gpu/cpu/off）、`--extra "<llama-server 參數>"`。

沒指定的參數取自桌面版為該模型儲存的啟動設定檔，再沒有才用預設值。`--no-profile` 忽略設定檔；
`--save-profile` 把這次的參數存回設定檔（桌面版也會用）。

`run` 另外接受取樣參數：`--temp`、`--top-p`、`--top-k`、`--min-p`、`--repeat-penalty`、`--seed`、`-n/--max-tokens`。

### 範例

```powershell
runllama search stories15M
runllama pull mradermacher/llama2.c-stories15M-GGUF:Q4_K_M
runllama run stories15M "Once upon a time"
runllama load qwen3-4b --ctx 16384 --kv q8_0 --flash-attn on
runllama ps --json
runllama run qwen3-4b            # 使用已載入的實例，不會再載入一次
runllama unload qwen3-4b
runllama serve qwen3-4b --port 8080 -d
runllama stop
runllama status --json
runllama completions powershell | Out-String | Invoke-Expression
```

### Shell 自動補全

```powershell
# PowerShell：加到 $PROFILE
runllama completions powershell | Out-String | Invoke-Expression
```
```bash
runllama completions bash > ~/.local/share/bash-completion/completions/runllama
runllama completions zsh  > "${fpath[1]}/_runllama"
runllama completions fish > ~/.config/fish/completions/runllama.fish
```

### 安全

- API Key 不會出現在一般輸出、`ps`/`status`/`--json` 或日誌中：llama-server 收到的金鑰走環境變數，
  不在命令列上；CLI 印出的 llama.cpp 日誌會遮蔽金鑰與 `Bearer` 權杖。
- `load` 與 `run` 載入的實例只聽 `127.0.0.1`，並以隨機金鑰保護；同一使用者的其他 RunLlama 程序
  從 `instances/` 紀錄取得金鑰。這個資料夾在使用者自己的設定目錄（Unix 上權限 0600）。
- 預設不對外開放。`serve`/`load` 使用非本機位址（例如 `--host 0.0.0.0`）時必須提供至少 16 字元的
  `--api-key`（建議用環境變數 `RUNLLAMA_API_KEY`，避免金鑰出現在程序清單）。
- Hugging Face 權杖只從環境變數 `HF_TOKEN` 讀取，不寫入資料庫或日誌。
- 多金鑰 API 管理（建立、重設、撤銷、額度、用量）由另一個工作分支在 core 實作；合併後 CLI 會接上
  同一套後端（`runllama keys`），目前尚未提供。

### 結束代碼

`0` 成功；`1` 錯誤；`2` 尚未實作的指令；`130` 下載被 Ctrl+C 暫停。`path status` 不在 PATH 時回傳 `1`。

---

## English

`runllama` is RunLlama's native Rust command line tool. It uses the **same back end** as the desktop
app (`runllama-core`) and the **same data directory and SQLite database**: model library, download
queue, per-model launch profiles and the llama.cpp path are shared.

No command opens a window, so everything runs headless (SSH, servers, scheduled tasks, CI). Progress
goes to stderr; answers and `--json` output go to stdout.

### Install

- **Installer (Windows)**: `runllama.exe` is installed in the RunLlama program folder. The installer
  asks whether to add that folder to *your user* PATH (`HKCU\Environment` only, no administrator rights).
  Silent installs add it only with `/ADDTOPATH`. Change it later with `runllama path add|remove`;
  uninstalling removes it.
- **Portable zip**: includes `runllama.exe`; run `.\runllama.exe path add` to use it from anywhere.
- **macOS / Linux**: `cargo build --release -p runllama-cli`; `runllama path add` links it into
  `~/.local/bin`. (Built and unit-tested in CI only; **not tested on real machines**.)

### Global options

`--json` (JSON on stdout, errors as `{"error": "..."}`), `-q/--quiet`, `--data-dir <DIR>`
(same as `RUNLLAMA_DATA_DIR`), `--help`, `--version`.

### Commands

| Command | What it does |
|---|---|
| `list` (`ls`) | Local models; loaded ones are marked `[loaded]` |
| `search <query>` | Search Hugging Face for GGUF models |
| `pull <owner/name[:QUANT]>` | Download (multi-connection segments, progress, Ctrl+C pauses, run again to resume, SHA-256 verified) |
| `downloads [list\|resume\|cancel\|clear]` | The download queue (shared with the app) |
| `run <model> [prompt]` | Streaming interactive chat; with a prompt (or stdin) answers once and exits |
| `load <model>` | Load in the background and keep it loaded |
| `unload <model\|pid>` / `--all` | Unload |
| `ps` | Loaded models (desktop app and CLI) |
| `rm <model> [--delete-file]` | Remove from the library |
| `serve <model>` | OpenAI-compatible API (`-d` for background) |
| `stop [model]` | Stop what the CLI started |
| `status` | Versions, folders, loaded models, desktop app, downloads |
| `update` | Check GitHub Releases for a newer version (never downloads or replaces binaries) |
| `completions <shell>` | Shell completion script |
| `path [add\|remove\|status]` | User PATH |
| `benchmark`, `autotune`, `monitor`, `config`, `engine` | Existing measurement, tuning, hardware and settings commands |

### No duplicate loads

Every RunLlama process records each model it loads in `<data>/instances/` (llama-server pid, URL,
owner). `run`, `load` and `serve` use an instance that the desktop app or another CLI already has.
Loading a model that another process has loaded is refused by the core (`loaded_elsewhere`) in both the
app and the CLI. Stale records (crashed processes) are removed when read. `unload` leaves models of the
desktop app alone unless `--force` is given.

### Inference options

`--ngl/--gpu-layers`, `-c/--ctx/--context`, `--device`, `-t/--threads`, `--kv/--kv-cache`, `--kv-k`,
`--kv-v`, `--flash-attn/--fa`, `--batch`, `--ubatch`, `--parallel`, `--vram-margin`, `--cpu-moe`,
`--n-cpu-moe`, `--tensor-split`, `--main-gpu`, `--mlock`, `--no-mmap`, `--vision`, `--extra`.
Unset options come from the model's saved launch profile, then defaults. `--no-profile` ignores the
profile; `--save-profile` saves the result for both the CLI and the app. `run` also takes `--temp`,
`--top-p`, `--top-k`, `--min-p`, `--repeat-penalty`, `--seed`, `-n/--max-tokens`.

### Security

API keys never appear in normal output, `ps`/`status`/`--json` or logs (llama-server gets its key
through the environment; printed llama.cpp log lines are redacted). Instances from `load`/`run` listen
on 127.0.0.1 only and are protected by a random key that other RunLlama processes of the same user read
from `instances/`. Nothing listens on a public address by default; a non-loopback `--host` requires an
`--api-key` of at least 16 characters (prefer `RUNLLAMA_API_KEY`). The Hugging Face token is read from
`HF_TOKEN` only and never stored. Multi-key API management (`runllama keys`) will use the core API that
is being built on a separate branch; it is not available yet.

### Exit codes

`0` success, `1` error, `2` not implemented, `130` download paused with Ctrl+C.
