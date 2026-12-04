# Changelog

All notable changes to RunLlama are recorded here. Dates are ISO 8601.
Nothing in this file has been released; `v0.1.0-alpha` is a development build.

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
