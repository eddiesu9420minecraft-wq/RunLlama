# 推理效能回退調查：Qwen3.6-35B-A3B 27.5 → 23 tok/s

日期：2026-12-04
機器：Ryzen 7 7445HS（6 核 12 執行緒）、RTX 4050 Laptop 6 GB（同時負責螢幕顯示）、32 GB RAM、Windows 11、AC 電源、Turbo 電源計畫
模型：`Qwen3.6-35B-A3B-UD-Q2_K_XL.gguf`（11.7 GB）＋ `mmproj-F16.gguf`（858 MB）
llama.cpp：`C:\…\Desktop\llama\llama-server.exe`，build 12125（commit 7d516e25e），整個調查期間沒有更換

本文所有數字都是實測，原始紀錄保存在開發機的暫存資料夾。未能證實的部分在第 6 節另外列出。

## 1. 結論

**根本原因：視覺修復（commit 24b8c6a）之後，RunLlama 載入這個模型時一定會帶上 `--mmproj`。**

- llama.cpp 會為 mmproj 預留約 1.1 GB VRAM（啟動紀錄：`estimated worst-case memory usage of mmproj is 1130.63 MiB`）。
- 預設的 `-ngl auto` 會自動計算 GPU 放得下多少層。為了騰出這 1.1 GB，它把完整放在 GPU 上的 MoE 專家層從 8 層減到 3 層。
  - 不帶 mmproj：`41 layers (33 overflowing)`，GPU 使用 4052 MiB。
  - 帶 mmproj：`41 layers (38 overflowing)`，GPU 使用 2899 MiB。
- 介面上兩種情況都顯示「41/41 層」，但實際上有更多專家權重改由 CPU 計算，所以每個 token 都變慢。
- 18:49 以前的 27.5 tok/s 是舊版測得的。當時 mmproj 剛放進資料夾、還沒被索引，所以模型是以純文字方式載入。

**修復：新增「視覺模組位置」設定，預設為「自動」。**

- 顯示卡放得下「模型＋mmproj＋KV 快取」時，mmproj 照常與模型一起載入。
- 放不下時，先只載入文字部分，指令中不帶 `--mmproj`。等你真的送出圖片，RunLlama 才自動帶上 mmproj 重新載入一次（實測 8.7 秒），然後處理圖片。
- 設定中也可以改成「一律載入到 GPU」（舊行為），或「放在系統記憶體」（`--no-mmproj-offload`，不佔 VRAM，但圖片處理慢很多）。

**修復前後實測（同一個 RunLlama 行程、同一時段、交錯切換，各 3 次，真實聊天 UI 串流）：**

| 輪次 | 修復前行為（mmproj 一律放 GPU） | 修復後（自動） | 提升 |
|---|---|---|---|
| 第 1 輪 | 22.09 / 22.02 / 21.93 → **22.01** | 24.85 / 25.29 / 25.22 → **25.12** | +14.1% |
| 第 2 輪 | 22.97 / 22.41 / 22.41 → **22.59** | 25.02 / 25.35 / 24.70 → **25.02** | +10.8% |

稍早機器較空閒時，修復後的 GUI 測得 26.86 / 26.63 / 26.90，平均 **26.80** tok/s。

**重測（2026-12-05 夜間）：已達到 27.5 tok/s。**
- 條件：`runllama benchmark`（與桌面程式相同的啟動邏輯），`-c 16384`，生成 400 個 token，3 次。
- 結果：27.43 / 28.11 / 28.14 tok/s，平均 **27.89 tok/s**。GPU 41/41 層，VRAM 峰值 4169 MiB（行程）。
- 機器狀態：沒有播放影片。測試前 GPU 已被其他程式使用 1.4 GB、使用率 11%。
- 這次沒有載入視覺模組，也就是「自動」模式在這台機器上的結果。
- 沒有用 GUI 聊天頁面重測。

**原始結論（2026-12-04）：在當時的測試條件下尚未證實。** 測試期間 Firefox 持續播放影片，佔用約 1.6 個 CPU 核心和 26% 的 GPU。同一時段原生 llama.cpp 也只有 26.2–26.5 tok/s。修復後的 RunLlama 與同時段的原生 llama.cpp（不帶 mmproj）處於同一水準，但要確認絕對值，必須在沒有其他負載的機器上重測（見第 6 節）。

## 2. 測試方法

- 參數與 RunLlama 為這個模型產生的完全一致：
  `-ngl auto -c 16384 -b 2048 -ub 512 -fa auto -ctk f16 -ctv f16 -np 1 -lv 4`（帶 mmproj 時另加 `--mmproj …`）
- 提示詞：「請用繁體中文詳細說明光合作用的過程，包括光反應與暗反應，並舉例說明它對生態系統的重要性。」
- 生成參數：`temperature 0`、`seed 42`、生成 400 個 token。每次載入後先送 1 次暖機請求（不計入），再測 3 次。
- tok/s 一律取 llama-server 自己回報的 `timings.predicted_per_second`。
- 原生測試：由獨立的 Python 腳本直接啟動 llama-server。
- RunLlama 測試：用自動化建置（WebView2 遠端除錯）操作真實的聊天頁面，送出訊息並讀取資料庫裡存下的統計。

## 3. 原始數據

### 3.1 原生 llama.cpp（各 3 次）

| 代號 | 條件 | 三次 tok/s | 平均 | GPU 分配 |
|---|---|---|---|---|
| A | 不帶 mmproj | 27.21 / 28.20 / 27.74 | **27.72** | 33 層溢出 |
| B | 帶 mmproj（GPU） | 24.58 / 25.42 / 24.78 | **24.92** | 38 層溢出 |
| C | 帶 mmproj，`--no-mmproj-offload` | 27.54 / 27.28 / 27.66 | **27.49** | 33 層溢出 |
| D | 不帶 mmproj，不加 `-lv 4` | 28.24 / 26.91 / 27.88 | **27.68** | 33 層溢出 |
| B2 | 同 B（較晚重測） | 23.89 / 24.04 / 24.54 | 24.16 | 38 層溢出 |

**圖片處理時間**（1600×1200 JPEG，1924 個提示 token，各測 2 次）：
- mmproj 在 GPU：9.69 s、9.32 s
- mmproj 在 CPU：62.30 s、61.49 s（約慢 6 倍）

### 3.2 RunLlama 修復前（mmproj 一律放 GPU）

| 代號 | 條件 | 三次 tok/s | 平均 |
|---|---|---|---|
| I | GUI，16384 上下文 | 23.39 / 22.92 / 22.23 | **22.85** |
| J | GUI，同一個已載入的伺服器 | 24.65 / 23.11 / 22.69 | 23.48 |
| H2 | 直接呼叫後端 `chat_send`，不渲染畫面 | 23.12 / 22.56 / 22.99 | 22.89 |
| 歷史紀錄 | 使用者對話（資料庫），18:49 舊版、未帶 mmproj | 27.40、27.55、28.19、28.40 | — |
| 歷史紀錄 | 使用者對話（資料庫），19:55 與 20:50、帶 mmproj | 23.30、23.31 | — |

### 3.3 RunLlama 修復後（自動 → 延後載入視覺模組）

| 代號 | 條件 | 三次 tok/s | 平均 |
|---|---|---|---|
| M | GUI | 26.86 / 26.63 / 26.90 | **26.80** |
| N1 → N2 → N3 | 原生 → GUI → 原生，連續測試 | 原生 26.17；GUI 25.45 / 25.35 / 24.78；原生 26.48 | GUI 25.19 |
| R1、R2 | 修復前後交錯測試（第 1 節表格） | — | 22.01 → 25.12；22.59 → 25.02 |

## 4. 逐項檢查

| 檢查項目 | 結果 |
|---|---|
| 最近的 Git commit | `24b8c6a`（視覺修復）讓 mmproj 一定會被帶上，這是回退的原因。其他 commit 沒有改到啟動參數或請求內容。`b73eb33` 的 Job Object 只設定 `KILL_ON_JOB_CLOSE`，不限制 CPU 或優先權。 |
| llama.cpp 版本與啟動參數 | 版本沒有變（build 12125）。參數唯一的差別是多了 `--mmproj`。 |
| GPU 卸載是否為 41/41 | 是，但這個數字會誤導：MoE 專家權重溢出的層數從 33 變成 38。修復後回到 33。 |
| Flash Attention | `-fa auto`，沒有變 |
| KV Cache | `f16 / f16`，沒有變 |
| MoE 專家卸載 | `--cpu-moe` / `--n-cpu-moe` 都沒有使用，由 `-ngl auto` 自動決定；mmproj 改變了它的決定。 |
| `-lv 4` 追蹤日誌 | 沒有影響：27.68（關閉）vs 27.72（開啟）。生成過程中不會逐 token 輸出日誌。 |
| UI 串流渲染 | 沒有影響：GUI 22.85–23.48 vs 不渲染直接呼叫 22.89。串流時 RunLlama 加上 WebView2 共用 0.15–0.23 個 CPU 核心。 |
| 請求參數（串流、取樣參數） | 同一伺服器交錯測試沒有差異：非串流 24.52、串流 24.84、明確取樣參數 24.40、全部同 RunLlama 24.79。 |
| `cache_prompt: true` | 同一伺服器交錯 5 輪：false 26.61、true 26.26（約 −1.3%）。它讓多輪對話不必重算整段歷史，所以保留。 |
| API Gateway | 尚未實作，不在推理路徑上。 |
| 用量統計 | 只讀取伺服器回報的 `timings` 與 `usage`，不額外發送請求。 |
| 隱藏思考（split_think） | 只在串流結束後做一次字串處理；渲染開銷已包含在上面 UI 的量測內。 |
| 背景推理程序與資源洩漏 | 每次測試後都確認沒有殘留的 llama-server。載入前 GPU 已有 1.2–1.5 GB 被桌面程式（Firefox、WebView2 等）使用，這部分不屬於 RunLlama。 |
| 環境因素 | 測試期間 Firefox 播放影片，佔用約 1.6 個 CPU 核心、26% GPU。llama-server 使用 6 個 CPU 執行緒計算溢出的專家層，所以原生與 RunLlama 的絕對速度都會隨時段波動約 ±1 tok/s。 |

## 5. 修改內容

- `crates/runllama-core/src/server.rs`
  - `LaunchParams.vision`：可選 `auto` / `gpu` / `cpu` / `defer`。
  - `build_args`：`defer` 不帶 `--mmproj`；`cpu` 加上 `--no-mmproj-offload`。
  - `ServerInfo.multimodal`：在 `defer` 時為 false。
  - 新增測試 `vision_modes`。
- `crates/runllama-core/src/server.rs`：`fit_preview`、`mmproj_costs_offload`
  - 自動模式的判斷交給 llama.cpp 自己的配置邏輯：用 llama.cpp 隨附的 `llama-fit-params`，以相同參數預演兩次，第一次用一般的保留邊界（1024 MiB），第二次再加上 mmproj 的預估用量（檔案大小 + 280 MiB；實測 641 MiB 檔案 → 889 MiB、858 MiB 檔案 → 1131 MiB）。
  - 這和 llama-server 載入 mmproj 時的做法相同。兩次結果一樣就與模型一起載入；不一樣就延後載入。依序執行，約需 3–7 秒。
  - **已知偏差：** `llama-fit-params` 估算的計算緩衝區比 llama-server 大（Qwen3.5-4B、4096 上下文：509 vs 78 MiB）。因此實際上放得下的小模型也可能被判斷成延後載入。
    - 實測：Qwen3.5-4B 在 4096 上下文下，llama-server 帶 mmproj 仍是 33/33 層全放 GPU，但判斷結果是延後；32768 上下文會溢出（llama-fit-params 21 層 vs 31 層），判斷延後是正確的。
    - 這種偏差的代價只是送出第一張圖片時多重新載入一次；反方向的誤判則會讓每個 token 變慢，所以保留這個偏向保守的判斷。
    - 可以在設定中改成「一律載入到 GPU」。
- `crates/runllama-core/src/advisor.rs`：`memory_for_load`、`resolve_vision`
  - 找不到 `llama-fit-params`（較舊或精簡的 llama.cpp）或它執行失敗時，改用 RunLlama 自己的記憶體估算。
- `src-tauri/src/lib.rs`
  - `server_start` 與 `command_preview` 會先解析 `auto`，所以畫面上顯示的指令與實際執行的一致。
- `crates/runllama-cli/src/main.rs`
  - `run` 與 `benchmark` 使用同一套規則。
  - `serve` 一律載入 mmproj，因為 API 用戶端可能隨時送出圖片，而 CLI 沒有按需重新載入的機制。
- `src/pages/Chat.tsx`
  - 送出圖片時，如果視覺模組是延後載入狀態，會先顯示「正在載入視覺模組（模型會重新載入一次）…」，帶上 mmproj 重新載入後再送出訊息。
  - 載入失敗時不送出訊息，並顯示錯誤。
- `src/components/LaunchPanel.tsx`、`src/lib/i18n.ts`
  - 新增「視覺模組位置」選項與說明（自動／一律 GPU／系統記憶體）。

**實測：**
- 延後載入時，啟動指令不含 `--mmproj`，`multimodal=false`。
- 貼上圖片並送出 → 8.7 秒後完成重新載入，指令含 `--mmproj`，`multimodal=true` → 模型正確辨識出測試圖的左紅右藍。
- 測試時我問的是「上下」，模型在思考中反覆確認，最後用完 token 上限，沒有給出最終回答。這是測試提問的問題，不是功能問題。

**取捨：** 在 6 GB 顯示卡上，送出第一張圖片時要多等一次重新載入（約 9 秒，視硬碟快取而定）。之後模型會維持帶視覺模組的狀態，文字速度也回到約 22–25 tok/s，直到你重新載入模型。

## 6. 尚未證實或未完成

- **27.5 tok/s 目標**：本次測試期間有 Firefox 影片播放干擾，修復後最高測到 26.80（GUI）。需要在關閉影片與其他 GPU／CPU 負載後，重測「原生 llama.cpp 不帶 mmproj」與「RunLlama 修復後」各三次，才能確認是否達標。
- **RunLlama 與原生請求之間還有約 1–1.6 tok/s 的差距沒有解釋清楚。** 在一次固定順序的測試中（同一伺服器，每輪依序測 RunLlama → 同請求外部送出 → 原生請求），結果是 26.23 / 26.10 / 27.80。但交錯的拆解測試把差距最多只歸因到 `cache_prompt`（約 1.3%），其他欄位都沒有差異。因為測試順序固定，可能受到時段漂移影響。需要在安靜的機器上用隨機順序重測。
- 「放在系統記憶體」模式在 RunLlama GUI 中沒有測試圖片流程；只用原生 llama.cpp 測過速度與圖片時間（3.1 節 C、F）。
- 「照常一起載入」的分支：因為上述保守偏差，Qwen3.5-4B 在 4096 上下文下也被判斷成延後，所以這台機器上還沒有實際觸發過這個分支。預覽指令（設定面板）只沿用上一次載入的判斷結果；如果沒有紀錄，就改用估算。
