# WebView2 依賴評估與瀏覽器痕跡處理

最後更新：2026-12-04

## 1. RunLlama 目前是否依賴 WebView2？

**是。** RunLlama 的桌面程式使用 Tauri 2。Tauri 在 Windows 上透過 `wry` 使用 Microsoft Edge WebView2 Runtime 繪製介面（React + TypeScript），所有推理、模型管理、檔案處理都在 Rust 後端，不在網頁層。

- WebView2 是 Windows 10/11 的系統元件（Evergreen Runtime），Windows 11 內建。RunLlama **不會**安裝、移除或修改 Edge 或 WebView2；安裝檔沒有夾帶 WebView2。
- macOS 用 WKWebView、Linux 用 WebKitGTK（兩者都尚未建置或測試）。

## 2. 已移除的瀏覽器痕跡（本次修改）

| 項目 | 做法 | 位置 |
|---|---|---|
| Edge / Chromium 預設右鍵選單（含「使用 Bing 搜尋」「檢查」「另存新檔」等） | 全域攔截 `contextmenu` 並 `preventDefault`，改顯示 RunLlama 自己的選單 | `src/components/OverlayHost.tsx` |
| 瀏覽器快捷鍵（列印、尋找、重新整理、檢視原始碼、DevTools、上一頁、縮放） | WebView2 `AreBrowserAcceleratorKeysEnabled = false`（`browser_accelerator_keys(false)`），前端再攔一層 | `src-tauri/src/lib.rs`、`OverlayHost.tsx` |
| 開發者工具 | 正式版不啟用 Tauri `devtools` 功能（WebView2 `AreDevToolsEnabled = false`），並停用 F12 / Ctrl+Shift+I | 同上 |
| 瀏覽器錯誤頁 | 視窗只允許顯示 RunLlama 自己的頁面（`on_navigation`），任何外部網址都不會載入，因此不會出現 WebView2 的離線／錯誤頁 | `lib.rs::is_app_url` |
| 瀏覽器下載介面 | `on_download` 一律拒絕；「另存新檔」改用系統儲存對話框，由 Rust 寫檔 | `lib.rs` |
| 自動填入／密碼儲存提示 | `general_autofill_enabled(false)` | `lib.rs` |
| 縮放快捷鍵、捏合縮放 | `zoom_hotkeys_enabled(false)`，Ctrl+滾輪也被攔截 | `lib.rs`、`OverlayHost.tsx` |
| 狀態列（滑過連結時左下角顯示網址） | wry 預設已關閉 | — |
| 原生 `title` 工具提示 | 改用 RunLlama 樣式的提示；`title` 會轉成 `aria-label`，螢幕閱讀器仍讀得到 | `OverlayHost.tsx` |
| `window.confirm` 等瀏覽器對話框 | 改用 RunLlama 對話視窗 | `src/lib/overlay.ts` |
| 點擊連結離開 App、開新視窗、把圖片拖出視窗 | 連結一律不在 App 內導覽；http(s) 連結經確認後用系統預設瀏覽器開啟；`window.open` 停用；圖片與連結不可拖出 | `OverlayHost.tsx`、`lib.rs::open_external` |
| 拼字檢查紅線 | 輸入框關閉 `spellcheck` | `Chat.tsx` |

保留不動的部分：中文輸入法（IME）、剪下／複製／貼上／復原／全選等編輯快捷鍵、Tab 鍵盤操作、無障礙樹（WebView2 會把頁面提供給 UI Automation，螢幕閱讀器可用）。

## 3. 改用 Rust 原生 UI 的可行性

評估對象：egui、iced、Slint、gpui（Zed 的 UI 框架），以及直接用 Win32 / WinUI 3。

| 需求 | WebView2（現況） | egui | iced | Slint | WinUI 3（windows-rs） |
|---|---|---|---|---|---|
| 中文輸入法（候選字視窗位置、組字） | 完整 | 有，但候選窗位置與組字狀態常有問題 | 0.13 起有基本支援 | 有 | 完整 |
| 無障礙（螢幕閱讀器） | 完整（UIA） | 透過 AccessKit，部分元件 | AccessKit，仍在發展 | 有 | 完整 |
| Markdown、程式碼高亮、LaTeX 數學式 | 現有函式庫（react-markdown、highlight.js、KaTeX） | 需自行實作或用不完整的套件，LaTeX 幾乎沒有 | 同左 | 同左 | 需自行實作 |
| PDF 分頁預覽 | pdf.js | 需整合 pdfium（C++ 函式庫、另一個授權與體積） | 同左 | 同左 | Windows.Data.Pdf（僅 Windows） |
| 跨平台 | Windows / macOS / Linux | 是 | 是 | 是 | 只有 Windows |
| 記憶體 | WebView2 多個程序，閒置約數百 MB | 較低 | 較低 | 較低 | 中 |
| 改寫成本 | — | 全部介面重寫 | 全部重寫 | 全部重寫（Slint 為 GPLv3／商業／免版稅三種授權，需確認與 MIT 相容的條款） | 全部重寫，且失去跨平台 |

**結論與建議：目前不建議改用 Rust 原生 UI。**

- 介面需要的核心能力（中文輸入法、無障礙、Markdown／LaTeX／程式碼高亮、PDF 預覽）在原生 Rust UI 框架中都不成熟，改寫會讓這些功能變差，與「保留中文輸入法、剪貼簿及無障礙功能」的要求衝突。
- 推理速度不受影響：模型在 llama-server 執行，UI 框架與 tok/s 無關。
- WebView2 的實際代價是記憶體（多個 `msedgewebview2.exe` 程序）。本次驗收記錄了 RunLlama + WebView2 的私有記憶體量測（見 `docs/DEVLOG.md`），作為日後比較基準。
- 若未來要降低記憶體，較務實的方向是：維持 Tauri，但限制同時存在的 WebView 數量、延遲載入大型元件（本次已把 pdf.js 與預覽元件改為開啟時才載入）。

## 4. 尚未做到或無法保證的部分

- WebView2 Runtime 本身仍是系統元件，工作管理員會看到 `msedgewebview2.exe` 程序。這是 Tauri 架構的一部分，除非改寫介面，否則無法消除。
- 選取文字時，部分 Windows 版本可能出現 Edge 的「迷你選單」（如果使用者在 Edge 設定中啟用）。WebView2 沒有提供關閉此功能的 API；本輪沒有專門測試。
- 原生 `<select>` 下拉選單由 WebView2 繪製，外觀跟隨系統。
