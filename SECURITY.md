# Security

RunLlama is alpha software. This document describes what the current code actually does.

## Reporting a problem

The public repository and its contact channel have not been set up yet. Until they are, report security problems privately to the project owner (Pikara) rather than in public.

## Design

**Local by default**

- This version makes no network requests of its own. There is no telemetry, update check or analytics.
- `llama-server` is started with `LLAMA_ARG_OFFLINE=1` and bound to `127.0.0.1`.
- Listening on another address requires the user to choose it and to set an API key of at least 16 characters; the core rejects the launch otherwise (`LaunchParams::validate`).

**API key on every desktop session**

- llama-server accepts requests from any web origin by default. Without a key, a web page open in a browser on the same machine could call the local model.
- The desktop app therefore always sets a key: the user's, or a random one generated per launch. It is shown on the API page.
- The key is passed to llama-server through the `LLAMA_API_KEY` environment variable, never on the command line, and is never written to the database or logs by RunLlama.
- `runllama serve` (CLI) sets a key only when given `--api-key` or `RUNLLAMA_API_KEY`. On loopback without a key, llama-server prints its own warning.

**Process launching**

- llama-server is started with an argument vector, never through a shell, so shell metacharacters in user input are inert.
- Custom arguments are split with shell-style quoting and may not contain flags RunLlama manages or that fetch remote content (`--host`, `--port`, `--api-key`, `-m`, `-hf`, `--model-url`, ...).
- Only executables named `llama-server` can be selected or probed.
- RunLlama never asks for administrator rights and does not touch antivirus settings.

**Models and files**

- GGUF files are only read. The parser reads the header with bounds on string and array sizes and never loads tensor data.
- Nothing from a model folder is executed. RunLlama does not run Python or any script found next to a model.
- Deleting a model file is only possible for paths already in the index and after explicit confirmation.
- This version has no downloader and no archive extraction, so path traversal through downloaded content is not applicable yet. Those protections must be added together with the downloader (planned for v0.2.0-alpha).

**Web view**

- A content security policy restricts the UI to its own bundled assets.
- Markdown from models is rendered without raw HTML; links do not navigate and remote images are not fetched.

## Known limitations

- The per-launch API key lives in the memory of the app and in the environment of the llama-server process, where other processes of the same user can read it.
- Conversations, settings and benchmark results are stored unencrypted in SQLite in the user's data directory.
- If the app is killed forcibly, llama-server can keep running. It is cleaned up on the next start (after checking that the recorded process is a llama-server).
- No code signing yet: Windows SmartScreen will warn about the executables.
- There has been no independent security review.
