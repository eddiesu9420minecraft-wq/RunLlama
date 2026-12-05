# 安裝 RunLlama · Installing RunLlama

RunLlama 永久免費、MIT 開源，沒有付費功能。
RunLlama is free forever and MIT-licensed. There are no paid features.

[中文](#中文) · [English](#english)

---

## 中文

### 系統需求

| 項目 | 需求 |
|---|---|
| 作業系統 | Windows 11 或 Windows 10，64 位元（x64）。只在 Windows 11 實測過。macOS 與 Linux 尚未支援。 |
| WebView2 | Windows 11 內建。Windows 10 若沒有，請從 Microsoft 安裝「WebView2 Runtime」。RunLlama 不會安裝或移除它。 |
| llama.cpp | 需要另外下載 [llama.cpp](https://github.com/ggml-org/llama.cpp/releases) 的 Windows 版。NVIDIA 顯示卡請選 CUDA 版，沒有獨顯請選 CPU 版。RunLlama 不內含、也不會自動下載 llama.cpp。 |
| 記憶體 | 建議 16 GB 以上。可用的模型大小取決於 RAM 與 VRAM。 |
| 顯示卡 | 選用。開發機是 RTX 4050 Laptop 6 GB。 |
| 磁碟 | 程式約 30 MB。模型另計，通常每個 2–15 GB。 |
| 權限 | 不需要系統管理員權限（安裝在目前使用者底下）。 |

### 安裝版

1. 從 [Releases](https://github.com/eddiesu9420minecraft-wq/RunLlama/releases) 下載 `RunLlama_<版本>_x64-setup.exe` 與 `SHA256SUMS.txt`。
2. 確認檔案沒有損毀（PowerShell）：

   ```powershell
   Get-FileHash .\RunLlama_0.2.0-alpha_x64-setup.exe -Algorithm SHA256
   ```

   比對結果與 `SHA256SUMS.txt` 中同名那一行。
3. 執行安裝檔。安裝檔沒有程式碼簽章，Windows SmartScreen 可能會提示「無法辨識的應用程式」，確認來源後選「其他資訊 → 仍要執行」。
4. 第一次啟動後，到「設定 → 推理引擎」確認 RunLlama 找到了 `llama-server.exe`，找不到時可手動指定。
5. 到「本地模型」加入模型資料夾，或從「模型探索」下載 GGUF 模型。

**更新：** 直接執行新版安裝檔。模型、聊天紀錄、設定與 AutoTune 結果都不會被刪除。

**解除安裝：** 從 Windows「設定 → 應用程式」移除。資料預設保留在 `%APPDATA%\RunLlama`（或你搬移過的 `ssd://` 位置），需要時請自行刪除。

### 便攜版

1. 下載 `RunLlama_<版本>_x64-portable.zip`，解壓縮到任意資料夾，例如隨身碟。
2. 執行 `runllama-desktop.exe`（桌面程式）。
3. 資料夾內的 `portable` 檔案讓所有資料存在旁邊的 `data` 資料夾，不寫入 `%APPDATA%`。刪除整個資料夾即可移除。
4. 限制：介面元件 WebView2 仍會在 `%LOCALAPPDATA%\app.pikara.runllama` 建立快取資料夾。
5. 命令列工具 `runllama.exe` 也在同一個資料夾。

### 隱私

所有處理都在本機完成。RunLlama 只在你使用「模型探索／下載」時連線到 Hugging Face。沒有遙測，也不會把資料傳到其他地方。

---

## English

### System requirements

| Item | Requirement |
|---|---|
| OS | Windows 11 or Windows 10, 64-bit (x64). Only tested on Windows 11. macOS and Linux are not supported yet. |
| WebView2 | Built into Windows 11. On Windows 10, install the Microsoft "WebView2 Runtime" if it is missing. RunLlama never installs or removes it. |
| llama.cpp | Download a Windows build of [llama.cpp](https://github.com/ggml-org/llama.cpp/releases) separately: the CUDA build for NVIDIA GPUs, the CPU build otherwise. RunLlama does not include or download llama.cpp. |
| Memory | 16 GB or more recommended. Which models fit depends on RAM and VRAM. |
| GPU | Optional. The development machine has an RTX 4050 Laptop 6 GB. |
| Disk | About 30 MB for the program. Models are extra, usually 2–15 GB each. |
| Rights | No administrator rights needed (installs for the current user). |

### Installer

1. Download `RunLlama_<version>_x64-setup.exe` and `SHA256SUMS.txt` from [Releases](https://github.com/eddiesu9420minecraft-wq/RunLlama/releases).
2. Check the file (PowerShell):

   ```powershell
   Get-FileHash .\RunLlama_0.2.0-alpha_x64-setup.exe -Algorithm SHA256
   ```

   Compare the result with the line of the same name in `SHA256SUMS.txt`.
3. Run the installer. It has no code-signing certificate, so Windows SmartScreen may show "unrecognized app". After checking where it came from, choose "More info → Run anyway".
4. After the first start, check that Settings → Inference engine found `llama-server.exe`. If it did not, set the path by hand.
5. Add a model folder on Local Models, or download GGUF models from Explore.

**Updating:** run the newer installer. Models, chats, settings and AutoTune results are kept.

**Uninstalling:** remove it from Windows Settings → Apps. Your data stays in `%APPDATA%\RunLlama` (or wherever you moved `ssd://`). Delete it yourself if you want it gone.

### Portable

1. Download `RunLlama_<version>_x64-portable.zip` and extract it to any folder, for example a USB drive.
2. Run `runllama-desktop.exe` (the desktop app).
3. The `portable` file in the folder keeps all data in the `data` folder next to the program, not in `%APPDATA%`. Delete the folder to remove everything.
4. Limit: WebView2, the UI component, still creates a cache folder in `%LOCALAPPDATA%\app.pikara.runllama`.
5. The command-line tool `runllama.exe` is in the same folder.

### Privacy

Everything runs on your computer. RunLlama only connects to Hugging Face when you use Explore or Downloads. There is no telemetry, and no data is sent anywhere else.
