# API 管理（2026-12-05）

分支：`feat/api-management`（從 `nightly` 分出），目標版本：v0.2.0-alpha 之後的下一版。所有功能免費。

## 1. 架構

```
應用程式 ──(RunLlama API Key)──▶ RunLlama API 伺服器 127.0.0.1:8790 ──(內部金鑰)──▶ llama-server 127.0.0.1:<隨機埠>
                                 ├ 驗證金鑰（SHA-256 雜湊比對）
                                 ├ 模型存取權限
                                 ├ 額度（每日／每月／總 Token）
                                 ├ 限流（RPM、TPM、最大並行）
                                 └ 計量（輸入／輸出 Token、速度、延遲、成功率）
```

- API 伺服器是 RunLlama 自己的 Rust 代理（`crates/runllama-core/src/gateway/`，hyper 1）。它在 RunLlama 程序內執行，可以獨立啟動、停止、重新啟動，不影響已載入的模型。
- 所有金鑰共用同一個 llama-server，不會為每個金鑰重新載入模型。
- 使用者建立的金鑰不會交給 llama-server。llama-server 只認得 RunLlama 每次載入時隨機產生的內部金鑰，該金鑰也不被 API 伺服器接受。
- `model` 欄位：
  - 若是已載入模型的檔名（不含 `.gguf`）、檔名或完整路徑，就轉給那個模型（主模型或並存的額外模型）。
  - 其他名稱（例如 `gpt-4o-mini`）轉給金鑰可用的第一個已載入模型。這樣只會送固定名稱的 OpenAI 客戶端也能用。
- 轉發的端點：`POST /v1/chat/completions`、`/v1/completions`、`/v1/embeddings`；`GET /v1/models` 由 API 伺服器自己回答（只列出金鑰可用的模型）；`GET /health` 不需金鑰。
- 預設 `127.0.0.1:8790`，預設不啟動。可在「API 管理 → 伺服器設定」改連接埠、開啟區域網路（`0.0.0.0`，保留原本的區網警告）、設定隨 RunLlama 啟動。沒有 CORS 標頭，所以瀏覽器中的網頁無法讀取回應。
- 原本的「API 服務」頁（直接連 llama-server）維持不變，聊天頁也照舊直接連 llama-server。

## 2. 金鑰

- 格式：`sk-rl-` 加 64 個十六進位字元。亂數來自兩個 UUID v4（作業系統的 CSPRNG，共 244 位元）。
- 只儲存 SHA-256 雜湊（SQLite `api_keys.hash`）和提示字串（`sk-rl-3f9a…c21e`）。金鑰是高熵亂數而不是密碼，所以不需要慢速雜湊。
- 完整金鑰只在建立或重設時回傳一次，之後無法再查看。API、UI、日誌與資料庫都不含明文。
- 重設：換新的雜湊，記憶體快取同步更新，所以下一個請求就會拒絕舊金鑰。
- 跨程序：其他程序（例如 CLI）修改金鑰時，`KeyStore::sync()` 會在每次查詢前比對 SQLite 的 `PRAGMA data_version`，有變化就重新載入。額度計數在 `BEGIN IMMEDIATE` 交易中讀取並累加資料庫中的值。
- 狀態：
  - 使用中；
  - 停用（可再啟用）；
  - 撤銷（永久，不能再啟用或重設，統計保留）；
  - 撤銷後才能刪除，刪除會連同統計一起刪掉。
- 有效期限：選日期，於該日結束時失效。
- 模型存取權限：勾選資料庫中的模型。不勾選代表可用所有已載入的模型。

## 3. 額度與限流

| 項目 | 範圍 | 儲存 | 超過時 |
|---|---|---|---|
| 每日／每月／總 Token | 輸入＋輸出 | SQLite，重啟後保留 | 429 `insufficient_quota` / `insufficient_quota` |
| RPM | 60 秒滑動視窗 | 記憶體 | 429 `requests` / `rate_limit_exceeded`，附 `Retry-After` |
| TPM | 60 秒滑動視窗 | 記憶體 | 429 `tokens` / `rate_limit_exceeded`，附 `Retry-After` |
| 最大並行 | 同時進行中的請求 | 記憶體 | 429 `requests` / `rate_limit_exceeded` |

- 預設全部無限制。在 UI 中留空或填 0 代表無限制。
- 錯誤格式：`{"error":{"message","type","param","code"}}`。
- 其他錯誤：
  - 金鑰錯誤或已撤銷：401 `invalid_api_key`；停用：401 `api_key_disabled`；過期：401 `api_key_expired`；
  - 沒有模型權限：403 `model_not_allowed`；
  - 沒有載入模型：503 `model_not_loaded`。
- 「重設用量」：把每日、每月、總 Token 計數歸零，統計圖表保留。
- 已知的近似處理：
  - Token 數要等回應結束才知道，所以額度與 TPM 是在請求「開始前」檢查。
  - 剛好在額度邊緣的那一個請求可以跑完，因此會超出最多一個請求的量；同時送出的多個請求也可能各自通過檢查。
  - RPM、TPM 與並行數在 API 伺服器重新啟動時歸零。

## 4. 計量

- Token：
  - 優先用回應的 `usage`。
  - 串流請求若客戶端沒有要求 `stream_options.include_usage`，API 伺服器會代為要求，並在轉送時移除那個只含 usage 的額外區塊，客戶端收到的內容與直連 llama-server 相同。
  - 沒有 `usage` 時用 llama-server 的 `timings`，再不行就以內容區塊數估計。
- 速度：llama-server `timings` 的 `predicted_n / predicted_ms`。
- 延遲：從收到請求到回應結束。
- 成功率：成功數 ÷（成功＋錯誤）。被額度、限流或模型權限拒絕的請求另計為「被拒」，不算進成功率。
- 客戶端中途斷線時，計入已產生的 Token；llama-server 會因連線關閉而停止生成。
- `GET /v1/models` 不計入請求數與限流。
- 每日統計存於 `api_usage(key_id, day)`；每月統計由每日彙總。

## 5. 程式位置

| 檔案 | 內容 |
|---|---|
| `crates/runllama-core/src/gateway/mod.rs` | HTTP 伺服器、路由、轉發、啟停 |
| `crates/runllama-core/src/gateway/keys.rs` | 金鑰產生、雜湊、儲存、驗證、用量與統計 |
| `crates/runllama-core/src/gateway/limits.rs` | 額度、RPM、TPM、並行（純邏輯） |
| `crates/runllama-core/src/gateway/sse.rs` | 回應與 SSE 的 Token 計量 |
| `crates/runllama-core/src/gateway/tests.rs` | 透過真實 HTTP、對假 llama-server 的端對端測試 |
| `src-tauri/src/lib.rs` | `api_*` 指令、設定（`api.port`、`api.lan`、`api.autostart`）、自動啟動 |
| `src/pages/ApiManager.tsx` | 「API 管理」頁 |

## 6. 單元測試

`cargo test -p runllama-core`：94 個通過、1 個略過（另有其他整合測試檔），其中 API 管理的 26 個如下：

| 模組 | 測試內容 |
|---|---|
| `limits` | 預設無限制、0＝無限制、RPM 60 秒滑動視窗與 Retry-After、TPM 計算與 Retry-After、並行數釋放、每日／每月／總額度跨日與跨月、OpenAI 錯誤格式 |
| `keys` | 金鑰隨機且只存雜湊（掃描 DB 與 WAL 檔不含明文）、驗證規則（缺少、錯誤、差一個字元、停用、過期、撤銷）、重設後舊金鑰立即失效（重載後仍失效）、模型權限、用量統計與重設、名稱檢查、**另一個程序（第二個連線）撤銷／重設／停用後立即生效，兩個程序的用量相加** |
| `sse` | `usage`／`timings` 讀取、SSE 被切成 7 位元組片段時的事件重組、移除代為要求的 usage 區塊、退回以區塊數計算 |
| `gateway::tests` | 透過真實 HTTP 對假 llama-server 測試：認證與內部金鑰轉發、重設／停用／過期／撤銷、模型權限與 503、每日額度與手動重設、串流計量、RPM／TPM、兩個金鑰同時請求、固定連接埠的停止／啟動／重新啟動、連接埠被占用時回報錯誤 |

## 7. 實際驗證（真實模型、真實 HTTP）

- 日期：2026-12-05。
- 環境：
  - 硬體：RTX 4050 Laptop 6 GB、Ryzen 7 7445HS。
  - 模型：`Qwen3-4B-Instruct-2507-Q4_K_M`，全部 37 層放在 GPU。
  - llama-server：`D:\llama\llama-server.exe`，設定 `ctx 4096`、`--parallel 4`。
- 方法：
  - 以 `--features automation` 建置 RunLlama，啟動時設定 `RUNLLAMA_DATA_DIR`（暫存資料夾）與 `RUNLLAMA_CDP_PORT=9666`。
  - 透過 WebView2 遠端除錯呼叫 Tauri 指令並操作 UI（以 DOM 事件操作，未使用真實滑鼠或鍵盤）。
  - 用 Node `fetch` 對 `http://127.0.0.1:8790/v1` 送出真實請求。
  - 腳本：[`api-management/verify.mjs`](api-management/verify.mjs)。
- 結果：**47/47 通過**，原始結果見 [`api-management/results-2026-12-05.json`](api-management/results-2026-12-05.json)。在跨程序同步加入前，同一腳本的前一版（45 項）也全數通過。

| 項目 | 結果 |
|---|---|
| 預設狀態 | API 伺服器預設關閉，連接埠 8790；啟動後 netstat 只有 `127.0.0.1:8790` |
| UI 建立金鑰 | 在 UI 點「新增金鑰」後，對話框顯示完整金鑰一次；關閉後頁面不再有明文，金鑰列表的資料也不含明文或雜湊 |
| 多金鑰認證 | 3 個金鑰都得到模型回覆（200）。沒有金鑰、金鑰錯誤、拿 llama-server 內部金鑰來用，都回 401 `invalid_api_key` |
| 重設 | 重設後舊金鑰的下一個請求就回 401，新金鑰回 200，其他金鑰不受影響 |
| 停用、過期、撤銷 | 依序回 401 `api_key_disabled`、401 `api_key_expired`、401（已撤銷）；重新啟用後恢復；撤銷的金鑰不能重設 |
| 跨程序撤銷 | GUI 執行中，用另一個程序（Node `node:sqlite`）直接在資料庫撤銷金鑰，下一個請求就回 401，不需要重啟 |
| 模型權限 | 只允許其他模型的金鑰回 403 `model_not_allowed`，`/v1/models` 不列出不可用的模型 |
| 每日額度 80 | 請求依序 200、200、200、200、429 `insufficient_quota`。拒絕前共用了 88 Token（額度在請求前檢查，最後一個請求超出 8），計數器與回應中的 usage 加總完全一致（88 = 88） |
| 手動重設用量 | 重設後同一金鑰恢復可用 |
| 總額度 1 | 第 1 個請求 200，第 2 個請求 429 |
| RPM 3 | 第 4 個請求 429 `rate_limit_exceeded`，`Retry-After: 60` |
| TPM 50 | 每個請求 22 Token，第 4 個請求 429，type 為 `tokens`（已用 66） |
| 最大並行 2 | 同時送 4 個請求：2 個 200（約 210 ms）、2 個 429（5 ms 內） |
| 並行請求 | 2 個金鑰同時送 8 個請求全部 200，總時間 3.5 s。之後 llama-server 仍是同一個 pid、同一個連接埠，整台機器只有 1 個 llama-server 程序，沒有為任何金鑰重新載入模型 |
| 串流 | SSE 原樣轉送並以 `data: [DONE]` 結尾。客戶端沒要求時看不到 usage 區塊，要求時有。3 個請求的輸出 Token 統計等於回應內的 usage（24 = 24） |
| 統計 | 單一金鑰：7 個請求、成功率 100%、輸入 122／輸出 280 Token、40.5 tok/s（llama-server timings）、平均延遲 1556 ms，並有每日與每月資料；被拒的請求另外計數 |
| 啟停 | 停止後連線被拒、模型仍載入；在同一連接埠再啟動與重新啟動都正常 |
| 區域網路 | 開啟後 netstat 顯示 `0.0.0.0:8790`，頁面顯示區網警告；關閉後回到 127.0.0.1 |
| 明文外洩檢查 | llama-server 日誌（1321 行）與資料夾內所有檔案（DB、WAL、SHM、設定），都找不到 14 把金鑰中任何一把的明文 |

並行測試中有 RPM、TPM、額度等多個金鑰同時存在。速度與延遲包含前後兩次執行的波動（52.9 與 42.9 tok/s 是全部金鑰的平均），當時另一個工作階段同時在使用這台電腦。

截圖：

![金鑰列表](screenshots/api-management-keys.png)
![使用統計](screenshots/api-management-stats.png)

## 8. 未實測或未完成的項目

- **區域網路的實際連線**：只確認監聽位址是 `0.0.0.0:8790`，沒有從另一台裝置連線，也沒有測 Windows 防火牆的提示。
- **額外模型（模型並存）的路由**：程式會依 `model` 轉給額外模型，單元測試涵蓋了選擇邏輯，但沒有用兩個真實模型測過。
- **`/v1/embeddings`、`/v1/completions`**：會照樣轉發並計量，但沒有用真實 embedding 模型或 completions 請求測試。
- **自動啟動**：「RunLlama 啟動時自動啟動」的設定已實作，但沒有實際重啟 App 驗證。
- **長時間或高負載**：沒有做長時間穩定性測試，也沒有做幾百個並行連線的壓力測試。
- **時間相關**：
  - 每日／每月額度跨日、跨月只有單元測試（用假日期），沒有真的跨過午夜。
  - 有效期限的實測用的是「已過期」的時間，沒有等到期。
- **其他已知限制**：
  - 額度可能被一個請求超出（見第 3 節）。
  - RPM／TPM／並行數不跨程序共享：GUI 與日後 CLI 若各自開 API 伺服器，各自計算。
  - 額度與統計的計數則存在資料庫，可跨程序累加。
- **CLI**：`runllama keys` 指令由 CLI 工作階段（`feat/cli`）在此 PR 合併後接上 `gateway::keys::KeyStore`。
