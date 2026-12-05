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

<!-- RESULTS -->
