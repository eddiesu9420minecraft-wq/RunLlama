# Changelog

All notable changes to RunLlama are recorded here. Dates are ISO 8601.
Nothing in this file has been released; `v0.1.0-alpha` and `v0.2.0-alpha` are development builds.

## [Unreleased] — vault:// storage URIs

### Changed
- **`ssd://` is now `vault://`.** RunLlama's persistent storage (database with chats, settings, launch profiles, benchmarks and AutoTune results; downloaded models; attachments) uses the Pikara storage URI `vault://`. `vault://` means persistent, **not encrypted**. Updates, uninstall and cleanup never delete it.
  - `ssd://` still works. It is an alias that resolves to exactly the same path.
  - Stored names are rewritten to `vault://` once at startup: the `autotune_last` result path, launch profiles, attachment and stats JSON, benchmark results, and `*.json` files in the vault root. The database is first backed up with `VACUUM INTO` to `runllama.db.pre-vault.bak`, and changed files to `<name>.pre-vault.bak`. Everything is rewritten in one transaction. If anything fails, the database rolls back, the files are restored, the old names keep working, and the next start tries again. Only the scheme prefix changes. No model or data file is moved, copied or downloaded. Chat text written by the user is never changed.
- The resolver, moves, and the path / symlink / junction checks now come from the shared **`pikara-vfs`** crate (MIT, `crates/pikara-vfs`, vendored from CreateYourWorld `crates/pikara-vfs`). Moving the vault keeps rename-or-verified-copy with rollback.
- The program-folder cleaner deletes through the `pikara-vfs` delete guard. A file inside the vault is never offered and never removed, even if the vault is the program folder (portable copy, `RUNLLAMA_DATA_DIR`).
- UI: the Storage section shows `vault://` and says that it is persistent, not encrypted, and that `ssd://` still works.

### Added
- CLI: `runllama storage info [--json]`, `runllama storage resolve <uri>` (prints the path; for `ssd://` it says that `ssd://` is the old name of `vault://`), `runllama storage migrate-uris`.
- Tauri API: `storage_resolve(uri)`. `storage_info` now includes `scheme`.
- `docs/STORAGE.md`.

## [Unreleased] — perf/project-40

### Changed
- **AutoTune** now tries threads = physical cores + 2 and a "more-on-gpu" setting (512 MiB VRAM margin, micro-batch 256), then measures the two best changes together; 400 tokens × 3 runs per setting. Qwen3.6-35B-A3B Q2_K_XL, same-session interleaved runs: CLI 26.67 → 29.99 tok/s, GUI 24.98 → 28.40 tok/s. 30 / 35 / 40 tok/s were not reached; the analysis is in `docs/PERF_PROJECT40.md`.
- AutoTune and benchmark results are also written to `ssd://benchmarks/` (now `vault://benchmarks/`, the same folder).

### Added
- CLI: `runllama autotune <model>`; `--ubatch` and `--vram-margin` launch options.

## [0.2.0-alpha] — 2026-12-05 (unreleased)

Built on the `nightly` branch. Every item below was tested on the development machine (RTX 4050 Laptop 6 GB, Ryzen 7 7445HS, 32 GB, Windows 11) unless it says otherwise. Details and measurements are in `NIGHTLY_PROGRESS.md` and the documents under `docs/`.

### Fixed
- Generation slowdown on large models with a vision projector: the projector is no longer always placed on the GPU. In "auto" it is loaded only when it fits, otherwise when an image is sent (70e8114). Qwen3.6-35B-A3B Q2_K_XL: 22.0 → 25.1 tok/s in the GUI while a video was playing; a quieter rerun with the CLI benchmark (ctx 16384, 400 tokens × 3) gave 27.43 / 28.11 / 28.14, average **27.89 tok/s**. See `docs/PERF_REGRESSION_2026-12-04.md`.
- AutoTune and chat: a request sent on a kept-alive connection that llama-server had just closed failed with "error sending request". It is now retried once when it failed before reaching the server, and idle connections are dropped after 4 s.
- Reloading the page during a generation now stops it in llama-server. A reload made the IPC layer send the running `chat_send` a second time, and only the copy was cancelled; every running chat and agent request is now tracked and stopped when the page starts loading. Tested with Qwen3-4B on the CPU: the next request answered in 0.53 s instead of waiting 16–44 s.

### Added
- **Explore and Downloads** (5b8dcf7): Hugging Face search, repository details, per-file fit estimate, downloads with pause/resume (survives restarts), SHA-256 check, 1–6 parallel downloads, speed limit, free-space check, no duplicates, token stored in the Windows Credential Manager.
- **Several models at once** (d770694): up to 3 extra models next to the main one, each its own llama-server on 127.0.0.1 with a random port and key; refused when the memory budget does not fit; chat can talk to any loaded model.
- **Vision projector on demand** (70e8114, dd5facf): added when an image is sent (8.7 s on the 35B model), removed again from the chat bar. `docs/VISION_MODES.md`.
- **`ssd://` storage root** (e52994e; renamed `vault://` later, see above): one folder for the database, models, downloads and attachments; can be moved (same drive: rename; other drive: copy, verify, then remove); refuses the program folder, system folders, drive roots, links and non-empty folders.
- **Clean-up of older versions** (924f93f): files an earlier RunLlama left in its program folder are listed in Settings and removed only after you confirm; development and portable copies are never scanned.
- **AutoTune** (a6652a5): tries launch settings that do not change the output (flash attention, micro-batch, threads), loads each for real and measures generation, prompt, TTFT, load time, disk read, VRAM, RAM and CPU/GPU use; "apply and load" for the one you pick. File Engine token and line counts are now 64-bit.
- **Long documents in chat** (af847da): attachments that do not fit in about half the context are indexed and only the parts matching the question are sent, each labelled with file, page and lines; the reply shows how much was sent. Short attachments are still sent whole, now marked as untrusted data.
- **Agent** (d1f21c1): tool-calling with local read-only tools: calculate, current time, search and read attached documents.
- **MCP client** (d1f21c1): stdio servers you add; started directly, never through a shell; batch files and scripts refused; each tool must be allowed; processes end with the app.
- **Experimental Rust inference engine** (b2452ae): `runllama engine`, CPU, llama architecture, 11 weight types, SentencePiece tokenizer. Against llama.cpp on stories15M it gives the same top-1 token in 285–286 of 288 teacher-forced steps, a smaller difference than between llama.cpp's own CPU and GPU runs. It is 3.5–4× slower. `docs/RUST_ENGINE.md`.

### Changed
- Version 0.2.0-alpha. `runllama pull` now points to Explore / Downloads in the desktop app.
- The sidebar no longer marks Explore, Downloads, Agent and MCP as planned.

### Not done in this version
- Image, video and voice generation (need extra runtimes and model downloads). Design for optional backends: `docs/CREATIVE_BACKENDS.md`.
- MCP over HTTP/SSE, MCP resources and prompts, asking before every MCP call (an allow-list is used instead).
- Rust engine: other architectures, BPE tokenizers, GPU, mmap, batched prompts.

### Known issues
- A reload can make the IPC layer send a command that is still running a second time. Chat and agent requests are stopped; other long commands (for example loading a model) are not guarded yet.
- `llama-fit-params` estimates a larger compute buffer than llama-server uses, so "auto" may defer the vision projector for small models that would fit.

## [0.1.0-alpha] — 2026-12-04 (unreleased)

First development stage: desktop app skeleton, local model management, llama.cpp backend, chat, real performance statistics.

### Changed — model loading (ModelManager)

Fixes two reported bugs: "the UI looks frozen while a model loads" and "a model loaded on the Local Models page has to be loaded again in Chat".

Root causes found:
- `server_start` held the whole IPC call open until the model was ready (up to 30 minutes). The backend never blocked the UI thread (measured: max 14 ms main-thread lag during a 9B load), but the UI only knew "loading" from the pending promise, showed no stage or elapsed time, and nothing could cancel it except a separate stop call that the UI did not offer.
- The frontend kept its own copy of "which model is loaded" and updated it only from the response of the call it made itself. Chat's model selector loaded models directly, a page could start a second load while one was running, and an identical request always restarted llama-server.
- `llama-log` was emitted to the web view once per line (several hundred lines per load).

Changes:
- `runllama-core::server::ModelManager` is now the single owner of the llama-server process and of a state machine: `idle → loading(stage) → ready`, `unloading`, `failed`. Every change is pushed to the UI as a `model-state` event; pages derive everything from it.
- `server_start` validates the request, starts the load on a background task and returns immediately. Same model with the same settings while ready or loading: nothing is restarted. A different request first kills and reaps the previous process, then starts the new one, so two models never hold VRAM at the same time.
- Load stages come from real llama.cpp log lines (fitting layers, reading weights, creating context, warm-up, vision projector). No percentage is shown because llama.cpp does not report one; the bar is indeterminate and the elapsed time is real.
- Cancel works during loading; failures carry the real reason and log tail; retry from the dialog or the model row.
- Local Models shows per-row state (not loaded / loading with elapsed time / ready / unloading / failed); Chat, Home, API, Benchmark and Hardware read the same state.
- llama.cpp log lines are forwarded to the web view in batches every 120 ms.
- Single-instance guard: starting RunLlama again focuses the running window instead of creating a second runtime.
- Startup no longer waits for NVML/PDH initialisation or the stale-process cleanup.
- The desktop binary is now `runllama-desktop.exe`; on Windows `RunLlama.exe` and the CLI `runllama.exe` were the same file in the build folder and overwrote each other.
- Narrow windows (down to the 940 × 600 minimum): chat header and model table no longer overflow.

### Added

**Core (`crates/runllama-core`, shared by the app and the CLI)**
- GGUF header reader: architecture, name, quantisation, size label, licence, context length, layer count, embedding size, attention head / key / value dimensions, MoE expert count, chat template presence, mmproj detection.
- Model index in SQLite: scan registered folders, import a single file, remove from the index, optional file deletion, mmproj pairing by folder and name.
- Discovery of existing software: llama.cpp installs (with CUDA / Vulkan / Metal detection by library presence), Ollama, ComfyUI, and folders that contain GGUF models. Bounded-depth directory walk; nothing is executed.
- llama-server process manager: argument-vector launch, free-port selection, readiness wait on `/health`, measured load time, raw log capture, layer-offload parsing, out-of-memory classification, stop / cancel.
- Launch parameters: device, GPU layers (`auto` / `all` / number), context, batch, micro-batch, threads, flash attention, KV cache type (K and V), MoE CPU offload, mlock, mmap, tensor split, main GPU, auto-fit margin, parallel slots, host, port, API key, custom arguments.
- Memory advisor: estimate of weights per layer, KV cache size and how many layers fit in free VRAM, with alternatives (smaller context, quantised KV cache, MoE experts on CPU). Always labelled as an estimate.
- Streaming chat client for the OpenAI-compatible API, with client-measured time to first token and server-reported token counts and speeds.
- Hardware monitor: CPU, RAM, per-adapter dedicated and shared GPU memory, per-process dedicated / shared GPU memory and RSS, GPU utilisation, temperature and power.
- Benchmark runner with a hardware sampler; JSON, CSV and raw-log export.

**Desktop app (Tauri 2 + React + TypeScript)**
- Sidebar navigation with all planned sections. Sections that are not implemented say so and contain no controls.
- Pages: Home, AI Chat, Local Models, Benchmark, Hardware, API Server, Settings.
- Launch settings drawer with the memory plan, every llama.cpp parameter above and a live preview of the full command line.
- Load-failure dialog with recovery actions that relaunch with changed parameters (fewer GPU layers, smaller context, q8_0 KV cache, CPU only) and the llama.cpp log tail.
- Chat: streaming, Markdown, syntax highlighting, LaTeX, collapsible reasoning, history, model switching, regenerate, stop, edit-and-resend, system prompt, sampling parameters, image and text-file attachments, per-message statistics, context usage meter.
- Raw llama.cpp log viewer.
- Traditional Chinese (default), Simplified Chinese, English. Light, dark and follow-system themes.

**CLI (`runllama`)**
- `list`, `run`, `serve`, `stop`, `benchmark`, `monitor`, `config`, `remove`, `--version`, `--help`.
- `pull`, `image`, `video` exist as commands but report "not implemented" and exit with code 2.

**Project**
- README, SECURITY, THIRD_PARTY_LICENSES, GitHub Actions CI.
- Licensed under the MIT License (`LICENSE`), chosen by the project owner.

### Security
- llama-server is bound to 127.0.0.1 and started in offline mode. A non-loopback address requires an API key of at least 16 characters.
- The desktop app always sets an API key (user-provided or random per launch) because llama-server accepts any web origin by default. The key is passed through the environment, not the command line.
- Custom arguments cannot override the host, port, model, API key or remote-download flags.

### Test results

See [docs/DEVLOG.md](docs/DEVLOG.md) for what was tested, how, and what was not.

### Known issues and limits

See [docs/DEVLOG.md](docs/DEVLOG.md#known-issues).
