# Research: Desktop Pet & Vision (`D4`, `D7`, `D18`, `D28`, `D31`, `D38`)

## Desktop Pet (`D4`, `D28`, `D31`: `qtpy`, `D38`: `webview`)
- **Original behavior (`pet.py`):** Frameless, transparent, always-on-top desktop window pointing to `?pet=1`, single-instance lock + hand-over via Unix socket (`<instance_name>`, `<instance_name>-ready`) on Linux or named events on Windows, persisted window geometry (`logs/pet-window/window.json`), mic permission grant for own origin, and Linux Ubuntu AppArmor userns profile diagnostics (`scripts/pet_apparmor.sh`).
- **System check on target host:** Runtime `libwebkit2gtk-4.1-0` and `libgtk-3-0t64` are installed, while `-dev` packages (`webkit2gtk-4.1.pc`, `gtk+-3.0.pc`) are not installed without `sudo apt install`. `/snap/bin/chromium` is installed.
- **Rust plan:**
  - Crate `openamika-pet`: ports all IPC, geometry JSON, CLI (`--url`, `--power`, `--mic`, `--close-with`, `--apparmor-profile`), and window management cleanly to Rust (`tokio`/`nix`/unix sockets).
  - Cargo feature `pet-webview` enables `wry` `0.58.2` + `tao` `0.38.0` (WebKitGTK on Linux, WebView2 on Windows) with `.transparent(true)` / `.decorations(false)` and `WEBKIT_DISABLE_DMABUF_RENDERER=1` mitigation when Wayland DMA-BUF issues occur.
  - Default no-`sudo` build compiles cleanly everywhere and includes a pure-Rust Chromium `--app` launcher fallback when `pet-webview` is disabled, with full exit-code parity (`0` closed/already-open, `1` unreachable/error, `2` no GUI backend).

## Vision (`D7`, `D18`: `cv2`)
- **Original behavior (`vision/vlm_service.py`):** Subscribes to `/ws/vlm_feed` (binary JPEG frames + `{"type":"prompt_update"}`), serves `/api/latest` and `/api/health` under `LocalHostOnly`, runs `Qwen/Qwen3-VL-2B-Instruct` (`4,255,140,312` bytes bf16).
- **Rust plan:**
  - Image decode (`cv2.imdecode` / resize): `image` `0.25.10`.
  - Protocol service (`vision-rs`): `axum` `0.8.9` + `tokio-tungstenite` `0.30.0` preserving exact loopback host check and endpoints.
  - Low-memory inference: avoid holding `4.25 GB` weights on a 14 GiB CPU-only machine by routing frames to Ollama multimodal / OpenRouter vision APIs by default, with optional local quantized ONNX (`ort`) backend.
