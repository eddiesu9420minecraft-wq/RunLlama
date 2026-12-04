# Third-party software

RunLlama itself is released under the MIT License (see [LICENSE](LICENSE)). The components below keep their own licences.

This is a summary of direct dependencies. Before a release, a complete list including transitive dependencies must be generated (for example with `cargo about` / `cargo license` and `license-checker`) and shipped with the binaries. That has not been done yet.

## Used at run time but not bundled

| Component | Licence | Notes |
|---|---|---|
| [llama.cpp](https://github.com/ggml-org/llama.cpp) | MIT | Installed by the user. RunLlama starts its `llama-server` executable. |
| NVIDIA Management Library (NVML) | NVIDIA driver licence | Part of the GPU driver; loaded dynamically for utilisation, temperature and power readings. |
| Microsoft WebView2 | Microsoft licence | System component that renders the UI on Windows. |

Models are not part of RunLlama. Each model has its own licence, shown in the model list when the GGUF file declares one.

## Rust crates (direct)

| Crate | Licence |
|---|---|
| tauri, tauri-build, tauri-plugin-dialog | MIT OR Apache-2.0 |
| serde, serde_json | MIT OR Apache-2.0 |
| tokio | MIT |
| reqwest | MIT OR Apache-2.0 |
| futures-util | MIT OR Apache-2.0 |
| rusqlite | MIT |
| SQLite (bundled by rusqlite) | Public Domain |
| sysinfo | MIT |
| nvml-wrapper | MIT OR Apache-2.0 |
| windows | MIT OR Apache-2.0 |
| clap | MIT OR Apache-2.0 |
| walkdir | Unlicense OR MIT |
| image (PNG/JPEG/WebP/GIF/BMP/TIFF decoding for attachments) | MIT OR Apache-2.0 |
| encoding_rs | (Apache-2.0 OR MIT) AND BSD-3-Clause |
| chardetng | Apache-2.0 OR MIT |
| pdf-extract (and lopdf) | MIT |
| zip | MIT |
| quick-xml | MIT |
| base64 | MIT OR Apache-2.0 |
| shlex | MIT OR Apache-2.0 |
| uuid | Apache-2.0 OR MIT |
| chrono | MIT OR Apache-2.0 |
| dirs | MIT OR Apache-2.0 |
| thiserror | MIT OR Apache-2.0 |

## JavaScript packages (direct)

| Package | Licence |
|---|---|
| react, react-dom | MIT |
| @tauri-apps/api, @tauri-apps/plugin-dialog, @tauri-apps/cli | MIT OR Apache-2.0 |
| lucide-react | ISC |
| react-markdown, remark-gfm, remark-math, rehype-katex, rehype-highlight | MIT |
| katex (including its fonts) | MIT (fonts: SIL OFL 1.1) |
| highlight.js | BSD-3-Clause |
| vite, @vitejs/plugin-react | MIT |
| typescript | Apache-2.0 |

## Design reference

The information architecture was informed by existing local-model managers. No code, artwork, logos or other proprietary assets from any of them are used. The RunLlama icon and UI are original work.
