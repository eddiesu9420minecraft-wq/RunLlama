# 安裝、升級、解除安裝測試（2026-12-05）

在開發機（Windows 11）上，用使用者原本就安裝的 RunLlama 0.1.0-alpha 進行。安裝模式為「目前使用者」，不需要管理員權限。

- 安裝檔：`RunLlama_0.2.0-alpha_x64-setup.exe`，SHA-256 `e7d6f0a9…`（v0.2.0-alpha 夜間建置）。
- 測試時，程式一律用暫存資料夾啟動（`RUNLLAMA_DATA_DIR`），沒有讀寫真實的 `%APPDATA%\RunLlama`。
- 測試前先備份 `%APPDATA%\RunLlama`，並記錄 20 個檔案的 SHA-256。

## 結果

| 步驟 | 檢查 | 結果 |
|---|---|---|
| 升級 0.1.0 → 0.2.0（`/S` 靜默安裝） | 登錄檔版本變成 0.2.0-alpha；程式檔被取代 | ✅ |
| 啟動已安裝的 0.2.0 | 版本 0.2.0-alpha；資料庫建立在暫存資料夾；側邊欄正常 | ✅ |
| 舊版殘留掃描 | 0 個。0.1.0 只安裝了 `runllama-desktop.exe` 與 `uninstall.exe`，兩者都被取代 | ✅（沒有可清理的項目） |
| 寫入測試設定 `install_test_marker = kept-1` | 存在暫存資料夾的資料庫 | ✅ |
| 解除安裝（`/S`，沒有 `/DELETEAPPDATA`） | 程式資料夾、登錄項目、開始功能表捷徑都已移除 | ✅ |
| 解除安裝後的資料 | 暫存資料夾的資料庫還在；WebView2 資料夾 `%LOCALAPPDATA%\app.pikara.runllama` 還在 | ✅ |
| 真實的 `%APPDATA%\RunLlama` | 20 個檔案、SHA-256 全部相同 | ✅ |
| 重新安裝 0.2.0 | 啟動後讀到 `install_test_marker = kept-1` | ✅ |

## 說明與未測項目

- 解除安裝程式只會刪除 Tauri 的 `app.pikara.runllama` 資料夾，而且只在勾選「刪除應用程式資料」或加上 `/DELETEAPPDATA` 時才刪。RunLlama 的資料（`%APPDATA%\RunLlama`，或 `ssd://` 搬移後的位置）不在刪除範圍。
- 安裝與解除安裝時，NSIS 會關閉所有名為 `runllama-desktop.exe` 的程式（依程式名稱判斷，不看路徑）。
- 未測：互動式（非靜默）安裝畫面，以及解除安裝時勾選「刪除應用程式資料」的情況。
- 殘留清理在「有殘留」情況下的流程，已在夜間開發時用模擬的安裝資料夾做過 GUI 測試；這次的真實升級沒有殘留可清。
- 測試結束時，這台電腦安裝的是 0.2.0-alpha（上表的建置）。
