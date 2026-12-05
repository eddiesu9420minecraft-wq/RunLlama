# Project 40：Qwen3.6-35B-A3B 生成速度最佳化報告（2026-12-05）

目標：在 RTX 4050 Laptop 6 GB + Ryzen 7 7445HS（6 核 12 執行緒，Zen 4）+ 32 GB RAM 上，把 Qwen3.6-35B-A3B-UD-Q2_K_XL 的生成速度從 27.89 tok/s 提高到 30 / 35 / 40 tok/s。

限制：不換硬體、不降量化、上下文 16384、不犧牲輸出品質、不改電壓／韌體／功耗、不用 SSD 當推論記憶體、不偽造數據。

## 1. 結論

| 階段 | 目標 | 結果 |
|---|---|---|
| 第一階段 | 30 tok/s | **未穩定達到。** CLI 最佳 29.99 tok/s，GUI 最佳單輪 29.33 tok/s。 |
| 第二階段 | 35 tok/s | 未達到 |
| 最終目標 | 40 tok/s | 未達到。在現有 llama.cpp 與這張 6 GB 顯示卡上不可行，原因見第 4 節。 |

**有效的最佳化**（同一時段、交錯執行、各 3 次 × 400 tokens 的平均）：

| 設定 | CLI（`runllama benchmark`） | GUI（聊天頁） |
|---|---|---|
| 預設（llama.cpp 自選 6 執行緒） | 26.63、26.70 → **26.67** | 25.83、24.82、25.04、24.21 → **24.98** |
| 8 執行緒 | 28.67（+7.5%） | 23.42、25.98、26.58（見註） |
| 8 執行緒 + VRAM 邊界 512 MiB + ubatch 256 | **29.99（+12.4%）** | 27.16、28.43、29.33、28.69 → **28.40（+13.7%）** |

- 註：GUI 的「只用 8 執行緒」第一輪 23.42 沒有監測背景負載，其餘兩輪各為 25.98、26.58。
- 機器環境：測試期間 Firefox 等程式持續佔用 CPU 10–20%、VRAM 0.8–1.7 GB。所以今天的預設值（26.67）比 12-04 夜間安靜時的 27.89 低，**比較時應看同一時段的相對提升**。
- 輸出品質：
  - 改執行緒數，輸出逐字相同（SHA-256 一致；KL 散度 0.000001，首選 token 100% 相同）。
  - 多放一層專家到 GPU 時，因為 CPU 與 GPU 的浮點運算順序不同，輸出不再逐字相同。逐 token 解碼路徑的 KL 散度為 0.0005，PPL 比值 1.0003 ± 0.0015，統計上沒有差異，屬於 llama.cpp 自身 CPU 與 GPU 的正常數值差。
- 整合：AutoTune 已加入這兩項候選，並自動測試「最佳兩項的組合」。結果寫入 `vault://benchmarks/`（舊名 `ssd://benchmarks/`，見第 5 節）。

## 2. 測試方法

- **模型與參數：** 與 RunLlama 相同，`-ngl auto -c 16384 -b 2048 -ub 512 -fa auto -ctk f16 -ctv f16 -np 1`。llama.cpp b12125（CUDA 13）。
- **提示詞：** 「請用繁體中文詳細說明光合作用的過程，包括光反應與暗反應，並舉例說明它對生態系統的重要性。」
- **生成設定：** temperature 0、seed 42、400 tokens（伺服器測試用 `ignore_eos`）。每次載入先暖機 1 次（不計入），再計時 3 次。
- **速度來源：** 一律取 llama-server 自己回報的 `timings.predicted_per_second`。
- **背景負載：**
  - 每次計時前，等系統 CPU 低於 20% 才開始。
  - 生成期間每秒記錄「其他程式」的 CPU 佔用（系統總量扣掉 llama-server）。
  - 多個工作階段共用這台機器，用共用鎖排隊，避免同時跑重負載。
- **工具：**
  - 伺服器測試：`docs/perf40/b40.py`
  - CLI：`runllama benchmark` 與 `runllama autotune`
  - GUI：自動化建置，透過 WebView2 遠端除錯操作真實的聊天頁，再從資料庫讀出統計。
- **原始數據：**
  - `docs/perf40/server_runs.csv`：108 次伺服器測試
  - `docs/perf40/cli_runs.csv`
  - `docs/perf40/gui_runs.csv`
  - `docs/perf40/autotune-cli-example.json`

**偶發崩落**：有三次單次結果只有 2.31、7.45、3.44 tok/s。

- 3.44 那次，同時有一個 tauri 編譯在跑，其他程式的 CPU 佔用達 73.8%。
- 另外兩次發生在加入背景監測之前，當時有其他工作階段在編譯。
- 這三次都不計入平均。

## 3. 各項方向的實測結果

| # | 方向 | 結果 | 處理 |
|---|---|---|---|
| 1、2 | 瓶頸分析與量測 | 生成時 GPU 使用率約 36%，瓶頸在 CPU（見第 4 節） | — |
| — | 執行緒數（6 是 llama.cpp 預設） | 4：24.11；5：24.68；6：26.11 / 27.49；**8：28.07 / 28.72 / 28.69 / 29.21 / 28.53**；9：27.17；10：26.68；12：25.03 | ✅ 採用 8（AutoTune 候選：實體核心數 + 2） |
| — | CPU 綁核（`-C 555 --cpu-strict 1`） | 24.63 | ❌ 較慢 |
| — | `--poll 100` | 26.94 / 25.61 / 7.45（不穩定） | ❌ |
| — | `--prio 2` | 26.51（6 執行緒）、27.63（8 執行緒） | ❌ 沒有收益 |
| 3、4 | 專家權重放置：VRAM 邊界 1024 → 512 MiB、ubatch 512 → 256（多一層專家進 GPU） | 8 執行緒時 +0.5 至 +1.3 tok/s；長提示處理變慢約 17%（AutoTune：217 → 181 tok/s） | ✅ 作為 AutoTune 候選（「more-on-gpu」） |
| 3 | 逐專家的熱門快取與預取 | llama.cpp 只能以整個張量（一層 256 個專家）為單位放置。逐專家快取要改推論引擎。 | ⏸ 未實作 |
| 5、6 | Pinned memory（`--load-mode none` 讓 CPU 權重放進 CUDA_Host 固定記憶體） | 6 執行緒：26.56 vs 26.11；8 執行緒：27.36 vs 28.07–28.72 | ❌ 沒有穩定收益。每層只傳 8 KB 的激活值，傳輸不是瓶頸。 |
| 7 | CUDA Graph | 已啟用（日誌 `graphs reused = 1589`） | 已是預設 |
| 7 | Flash Attention | auto：27.13；on：27.21；off：25.76 | 維持 auto |
| 7 | KV 量化（q8_0） | 會改變輸出品質 | ❌ 依限制不測 |
| — | 其他 llama.cpp 版本（b12032 CUDA 13、CUDA 12） | 交錯 A/B：29.21 / 28.53（b12125）vs 29.27 / 27.69（CUDA 12） | ❌ 沒有差異 |
| 8 | Radeon 740M（Vulkan） | 本機沒有 Vulkan 版 llama.cpp，未下載 | ⏸ **未測試**，見第 4.4 節 |
| 9 | 推測解碼：額外模型 | 本機沒有同分詞器的小模型（Qwen3.5-4B 要 2.6 GB VRAM，放不下）；GGUF 中沒有 MTP 層 | ⏸ 未測試 |
| 9 | 推測解碼：n-gram（不需額外模型，記憶體約 16 MB） | 每次使用不同提示的公平測試：ngram-mod 26.08、ngram-cache 19.56，對照 27.56；**而且輸出改變** | ❌ 較慢 |
| 10 | Rust 原生引擎 | 本次沒有推進。這個模型是 qwen35moe（混合 SSM 與注意力層的 MoE，IQ2_XS / IQ3_XXS / IQ4_XS 量化），目前引擎只支援 llama 架構與 K-quant。 | ⏸ 未實作 |

**排除的假數據**：n-gram 推測解碼一度測得 53.14 tok/s（60.30 / 60.14）。

- 原因：同一個提示重複送出，n-gram 快取記住了暖機時的輸出，後續等於重播舊答案（草稿 384 個，接受 352 個）。
- 這不是真實速度，所以改用每次不同的提示重測（上表）。

## 4. 瓶頸分析（為什麼到不了 40 tok/s）

### 4.1 模型組成（實際解析 GGUF）

| 項目 | 大小 |
|---|---|
| 專家權重（256 個專家，每 token 用 8 個） | 10,040 MiB，每層 251 MiB |
| 其他權重（注意力、SSM、輸出層等） | 約 1,400 MiB |
| KV 快取（只有 10 個全注意力層，16384 上下文） | 320 MiB |
| 每 token 要讀的專家權重 | 每層 7.8 MiB |

### 4.2 實際放置

- `-ngl auto` 把所有層的非專家權重放在 GPU。
- 只有約 7 層的專家能放進 GPU，**33 層的專家在 CPU**。
- GPU 本身被桌面程式佔用 0.8–1.7 GB，可用約 4.4 GB。

### 4.3 每 token 時間拆解（8 執行緒，實測推算）

| 測量 | tok/s | 每 token |
|---|---|---|
| 一般放置（CPU 33 層） | 28.69 | 34.9 ms |
| 全部專家放 CPU（`--cpu-moe`，40 層） | 24.98 | 40.0 ms |

- 多 7 層在 CPU 就多 5.1 ms，所以 **CPU 每層專家約 0.73 ms**。33 層合計約 24 ms，佔整體的 69%。
- 其餘約 11 ms 是 GPU 上的非專家計算和同步。

**記憶體頻寬不是瓶頸**：

- 實測 RAM 讀取頻寬為 **57 GB/s**（4–12 執行緒）。
- 每層 7.8 MiB 理論上只要 0.14 ms，實際卻花 0.73 ms，只用到頻寬的約 20%。
- 瓶頸是 llama.cpp 對 IQ2_XS / IQ3_XXS / IQ4_XS 這類量化的 CPU 運算核心（查表解碼與點積）。這也解釋了為什麼 8 執行緒（用到 SMT）比 6 執行緒快。

**要達到 35／40 tok/s 需要的條件**（推算，非實測）：

| 目標 | 每 token | CPU 時間上限 | 方法 A：把更多專家層搬到 GPU | 方法 B：加速 CPU 核心 |
|---|---|---|---|---|
| 35 tok/s | 28.6 ms | 約 17.6 ms | 再搬約 9 層，需約 2.2 GiB VRAM | 快 1.4 倍 |
| 40 tok/s | 25.0 ms | 約 14.0 ms | 再搬約 14 層，需約 3.4 GiB VRAM | 快 1.7 倍 |

- **方法 A：** 6 GB 顯示卡在桌面程式佔用後只剩約 4.4 GB，已經用滿。不換硬體、不降量化就做不到。
- **方法 B：** 頻寬上限允許，所以不是硬體極限。但這要重寫 llama.cpp（或 Rust 引擎）中這三種量化的 AVX-512 MoE 矩陣運算核心，並驗證數值一致。這是另一個大型工程，本次沒有做。

### 4.4 其他方向的評估

**Radeon 740M（未實測，推論）**：

- 它與 CPU 共用同一組 DDR5。
- 目前的瓶頸是 CPU 運算，而不是頻寬，所以 iGPU 理論上能分擔一部分專家運算。
- 但每 token 要多一組跨裝置同步。740M 只有 4 個 CU，加上 Vulkan 對 IQ 量化的支援程度，收益不確定。
- 要測試必須下載 Vulkan 版 llama.cpp。

**可以不改程式就提升的環境因素（推算）**：

- **釋放顯示卡記憶體：** 每釋放約 251 MiB VRAM，就能多放一層專家，約省 0.73 ms。例如把瀏覽器等程式改用內顯，釋放 1 GB 約可快 9%。這是使用者環境的選擇，本次沒有更動。
- **減少背景 CPU 負載：** 背景 CPU 佔用每高 10%，生成速度約低 3–5%（由各次測試的背景負載與速度關係觀察到）。

### 4.5 GUI 比 CLI 慢約 1.5–2 tok/s

- GUI 測試期間「其他程式」的 CPU 佔用為 13–21%，包含 WebView2 在串流時重新排版的開銷。
- RunLlama 主行程本身只佔 0.1%。
- 建議後續讓聊天頁在串流時節流 Markdown 重繪（UI 工作階段負責的範圍）。

## 5. AutoTune 整合

`crates/runllama-core/src/autotune.rs`：

- 候選依實測影響排序：
  1. 目前設定
  2. `threads-<實體核心>`、`threads-<實體核心+2>`（不超過邏輯 CPU 數）
  3. `more-on-gpu`：VRAM 邊界 512 MiB + ubatch 256，只在 `-ngl auto` 時提供
  4. `fa-on` / `fa-off`
  5. `ubatch-1024` / `ubatch-2048`
- **組合測試：** 單項都測完後，把超過「目前設定 +2%」的最佳兩項合併再測一次。兩項改同一個設定時不合併。
- **測量長度：** 預設改為每組 400 tokens × 3 次。128 tokens × 2 次的波動和設定之間的差異一樣大。
- **存檔：** AutoTune 結果寫入 `vault://benchmarks/autotune-<時間>.json`，每次效能測試寫入 `vault://benchmarks/benchmark-<時間>.json`（舊名 `ssd://`，指向同一個位置）。
- **CLI：**
  - 新增 `runllama autotune <模型>`。
  - `benchmark` 與 `run` 等指令新增 `--ubatch`、`--vram-margin` 選項。
- **套用：** 仍由使用者決定。AutoTune 不會自動改設定，因為「more-on-gpu」會讓長提示處理變慢。

**實際執行 `runllama autotune Qwen3.6-35B-A3B-UD-Q2_K_XL -c 16384`：**

| 設定 | 生成 tok/s | 提示處理 tok/s |
|---|---|---|
| 目前設定 | 27.13 | 217 |
| threads-6 | 27.34 | — |
| **threads-8** | **30.34** | 229 |
| more-on-gpu | 29.51 | 181 |
| fa-on | 27.21 | — |
| fa-off | 25.76 | — |
| threads-8 + more-on-gpu | 29.48 | — |

- 選出 threads-8。
- 已存到 `ssd://benchmarks/autotune-20261205-095620.json`（現在寫作 `vault://benchmarks/…`，是同一個檔案），副本在 `docs/perf40/autotune-cli-example.json`。
- 單元測試：`autotune` 4 項通過，包含新增的組合測試。

## 6. 未完成與未驗證

- 逐專家 VRAM 快取、Radeon 740M、使用額外模型的推測解碼、Rust 引擎的 MoE 與 CUDA 支援：**都沒有實作或實測**。
- 「more-on-gpu」的長期穩定性：
  - VRAM 只留 512 MiB。如果其他程式之後再佔用 VRAM，Windows 可能把部分配置移到共用記憶體而變慢。
  - 測試期間 AutoTune 量到程序的共用 GPU 記憶體峰值為 185 MB，沒有觀察到崩潰或溢位。
- 沒有在完全空閒的機器上重測絕對值。所有比較都以同一時段的交錯測試為準。

## 7. 重現

```
set B40_EXE=<llama-server.exe>
set B40_MODEL=<Qwen3.6-35B-A3B-UD-Q2_K_XL.gguf>
python -I docs/perf40/b40.py base 3
python -I docs/perf40/b40.py t8mog 3 -t 8 -fitt 512 -ub 256
```

```
runllama benchmark Qwen3.6-35B-A3B-UD-Q2_K_XL -c 16384 --runs 3 --max-tokens 400
runllama benchmark Qwen3.6-35B-A3B-UD-Q2_K_XL -c 16384 -t 8 --vram-margin 512 --ubatch 256 --runs 3 --max-tokens 400
runllama autotune Qwen3.6-35B-A3B-UD-Q2_K_XL -c 16384
```
