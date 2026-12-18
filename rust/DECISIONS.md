# Architecture Decisions — OpenAmika Rust Rewrite

Target system: Ubuntu 26.04.1 LTS (`x86_64`), Intel Core i5-6440HQ (4 cores, CPU-only, no NVIDIA GPU), 14 GiB RAM + 4 GiB swap.
User mandate: rewrite the entire OpenAmika repository in Rust (`"everything in rust"`) choosing the low-memory options required to run smoothly on this hardware.

## Core Decisions (Design Tree Round 1 & Round 2)

| ID | Topic | Decision | Rationale & Memory Impact |
| --- | --- | --- | --- |
| `D1` | Whole-app binary shape | Consolidated `openamika` binary (`axum` `0.8.9` + `tokio` `1.54.2` + `socketioxide` `0.19.1` + `clap` `4.6.10`) combining `launch`, `brain`, `speech`, `messengers`, `embedder` (on-demand), `vision` gateway, `ollama-bridge`, and `scripts` subcommands, plus standalone binaries `openamika-pet`, `openamika-agents`, and `openamika-iot`. | Eliminates 5+ separate interpreter/framework processes (~400–600 MB baseline RSS overhead) while preserving documented loopback ports (`5202`, `53000`, `8011`, `5215`, `8002`, `8010`, `8014`, `11435`) and CLI invocations. |
| `D2` | Error body fidelity | Record & replay with `--error-bodies status-only`. | Preserves exact HTTP status codes, exit codes, and JSON envelope structure without coupling internal Rust error prose to Python traceback wording. |
| `D3` | `brain/` (`flask` / `flask-socketio`) | Rewrite in `axum` `0.8.9` + `socketioxide` `0.19.1` + `tokio` `1.54.2` sharing in-process state and `LocalOnly` loopback guard. | Replaces WSGI/gevent threads cleanly with async Tokio tasks and strict loopback/origin enforcement. |
| `D4` | `pet.py` (`qtpy` / `webview` / dynamic imports) | Port window lifecycle, Unix-socket/named-event single-instance IPC, geometry persistence, and Linux AppArmor checks to Rust (`openamika-pet`). Feature-gate `wry` `0.58.2` + `tao` `0.38.0` WebKitGTK behind `pet-webview` when `libwebkit2gtk-4.1-dev`/`libgtk-3-dev` are installed, with pure-Rust Chromium `--app` fallback. | System has runtime `libwebkit2gtk-4.1-0` without `-dev` headers and already has `/snap/bin/chromium`. Chromium/WebKitGTK avoids ~300–500 MB PyQt6 WebEngine footprint. |
| `D5` | `speech/` (`fastapi` / `uvicorn` / `starlette`) | Rewrite in `axum` `0.8.9` (`LocalGuard` middleware, static/UI serving with mtime `?v=` stamping, WebSockets `/ws/*`, HTTP REST) + `sherpa-rs` (`0.6.8`) for STT/VAD. | Unifies ASGI gateway into `openamika` async router; replaces PyTorch+FunASR (~1.5 GB RSS) with ONNX INT8 SenseVoice + Silero VAD (~250 MB when active, unloadable). |
| `D6` | `vendor/tts-engine/` (GPT-SoVITS dynamic imports) | Port Socket.IO/HTTP TTS contract (`tts_request_gateway`, `/ping`, `/api/characters`, `/api/health`) to pure Rust using `ort` (`2.0.0-rc.15`) ONNX inference with idle auto-unload, plus lightweight `piper-rs` (`0.2.0`) / `kokoro-tts` (`0.3.3`) fallback and `services.tts.enabled = false` safe mode. | Replaces ~5.0 GB PyTorch GPT-SoVITS process. Amika `.ckpt`/`.pth` weights (`MekaHime/MekaHime_Amika`) require one-time ONNX conversion to use Amika's voice offline in Rust; Piper/Kokoro works out-of-the-box in tiny RAM. |
| `D7` | `vision/` (`fastapi` + `Qwen3-VL-2B`) | Port `/ws/vlm_feed`, `/api/latest`, `/api/health`, `LocalHostOnly` guard to Rust, defaulting to API / Ollama-vision client with optional local `ort`/`candle-core` quantized runner. | Avoids loading `4.25 GB` `Qwen3-VL-2B-Instruct` bf16 safetensors into 14 GiB CPU RAM while keeping full Rust protocol compatibility. |
| `D8`–`D9` | `fastapi`, `flask`, `starlette`, `uvicorn` | Reimplement only the HTTP/ASGI/Socket.IO endpoints, headers, and loopback security middleware used by OpenAmika in `axum` + `socketioxide`, proved by recorded cases and parity tests. | Zero Python web server runtime needed after `app lift`. |
| `D10`–`D39` | Third-party Python / ML / I/O deps | Mapped per primary-source research in `rust/research/*.md` (summarized below and detailed per dependency). | Keeps every runtime path 100% pure Rust with low-RAM quantized ONNX + idle auto-unload. |
| `D40` | `numpy` | Map to `ndarray` `0.17.2`, verifying array shape/dtype/broadcasting via recorded parity cases. | Zero CPython array overhead. |
| `D41` | `pil` | Map to `image` `0.25.10`. | Pure Rust image decode/resize (`patch_herdsman` / Live2D textures / vision JPEG). |
| `D42` | `scipy` | Map to `ndarray` `0.17.2` + `statrs` `0.19.1` + recorded parity checks. | Replaces sparse/stats helpers in Rust. |
| `D43` | Tangled `servers/openamika-agents` | Port `openamika_agents/` and `openamika_agents/adapters/` together as a single Wave 0 crate (`openamika-agents-rs`) using `rmcp` `3.15.0` + `reqwest` `0.13.5`. | Eliminates circular dependency glue cleanly. |

## Dependency Mapping Summary (`D10`–`D39`)

- `torch` (`D10`) -> `ndarray` `0.17.2` (tensor math/CTC alignment) + `ort` `2.0.0-rc.15` (ONNX neural inference with idle unload)
- `mcp` (`D11`) -> `rmcp` `3.15.0` (stdio/HTTP MCP server and client)
- `socketio` (`D12`), `flask-socketio` (`D22`) -> `socketioxide` `0.19.1` (server) + `rust_socketio` `0.6.0` / internal Tokio channels (when consolidated)
- `huggingface-hub` (`D13`) -> `hf-hub` `1.0.0` / custom `reqwest` `0.13.5` + `sha2` `0.11.3` manifest downloader (pinned commit & SHA-256 enforcement + `openamika-set-aside/`)
- `soundfile` (`D14`), `torchaudio` (`D15`), `torchcodec` (`D36`) -> `hound` `3.5.1` (PCM WAV) + `rubato` `5.1.1` (resampling) + `symphonia` `0.6.1` (compressed audio decode)
- `transformers` (`D16`), `sentence-transformers` (`D32`) -> `tokenizers` `1.0.0` + `fastembed` `8.0.0` / `ort` `2.0.0-rc.15` (quantized INT8 ONNX or on-demand `bge-m3` cut to 768 dims, idle unload)
- `-po-support` (`D17`) -> Internal test/eval helper (`tests/_po_support.py`), NOT a PyPI crate; eval commands share the ported `brain`/`po_contract` crate directly
- `cv2` (`D18`) -> `image` `0.25.10` (`imdecode` JPEG frame decode + frame hash/diff)
- `discord` (`D19`) -> `serenity` `0.12.5` (Discord gateway/REST, DMs, mentions, optional Message Content Intent)
- `dotenv` (`D20`) -> `dotenvy` `0.15.7`
- `export-meta` (`D21`), `funasr` (`D23`) -> `sherpa-rs` `0.6.8` (`SenseVoiceSmall` ONNX) + Rust `rich_transcription_postprocess`; model weights no longer need runtime FunASR export
- `google` (`google-genai`, `D24`) -> `reqwest` `0.13.5` + `serde_json` `1.0.157` calling Gemini REST/SSE API (`generativelanguage.googleapis.com`)
- `gpt-sovits` (`D25`), `process-ckpt` (`D30`), `tts-infer-pack` (`D37`) -> Rust `ort` `2.0.0-rc.15` GPT-SoVITS ONNX pipeline (with idle unload) + `piper-rs` `0.2.0` / `kokoro-tts` `0.3.3` lightweight fallback; one-time PyTorch `.ckpt`/`.pth` -> ONNX offline export script
- `jieba` (`D26`), `jieba-fast` (`D27`) -> `jieba-rs` `0.12.1`
- `microsoft` (`D28`) -> Documentation string (`microsoft-edge/webview2`) detected by static analyzer, plus optional `wry`/`tao` WebView2 on Windows; on Linux `openamika-pet` uses `wry`/`tao` or Chromium `--app`
- `paho` (`D29`), `paho-mqtt` (`D39`) -> `rumqttc` `0.25.1`
- `qtpy` (`D31`), `webview` (`D38`) -> `tao` `0.38.0` + `wry` `0.58.2` (feature-gated `pet-webview`) + Chromium `--app` fallback in `openamika-pet`
- `serial` (`D33`) -> `serialport` `4.10.1`
- `silero-vad` (`D34`) -> `sherpa-rs` `0.6.8` / `ort` `2.0.0-rc.15` Silero VAD ONNX (512-sample frames at 16 kHz)
- `system` (`D35`) -> False-positive local import inside dynamic GPT-SoVITS module (`sys.path`); native Rust `std::env` / `std::process`
