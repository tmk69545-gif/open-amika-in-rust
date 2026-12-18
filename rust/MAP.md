# OpenAmika Whole-App Rust Port Map

Source repository: `/home/unknown/Desktop/openamika-rs` (Python, 3 packages, 69 source files / 42,245 lines, 96 test files, 14 analyzed units, 29 detected entry points).
Target hardware: Ubuntu 26.04.1 LTS (`x86_64`), Intel Core i5-6440HQ (4 cores, CPU-only), 14 GiB RAM + 4 GiB swap.

## Target Workspace Architecture (`rust/`)

After cutover (`app lift`), all Python services consolidate into a single Cargo workspace producing 4 low-memory native binaries + static `ui/` & `avatar/` assets:

1. **`rust/app` (`openamika`)** — Unified Tokio + Axum (`0.8.9`) + Socketioxide (`0.19.1`) server and `clap` (`4.6.10`) CLI consolidating:
   - `launch.py` + `scripts/` subcommands (`launch`, `--check`, `--stop`, `--is-running`, `--no-browser`, `--pet`, `--wipe-memory`, `--diagnose`, `setup`, `eval`, `scan-repeats`, `migrate-embeddings`)
   - `brain/` (port `5202`, `LocalOnly`, three-layer dialogue, `po_contract`, `CandidateF` memory + vector sidecars, `f_tools` MCP client, Ollama/OpenRouter/Gemini/Anthropic/Groq/Cerebras REST/SSE clients)
   - `speech/` (port `53000`, `LocalGuard`, static `/ui/` + `/avatar_models/` + mtime `?v=` stamping, WebSockets `/ws/*`, `hane_parser`, `sentence_splitter`, `sherpa-rs` SenseVoiceSmall INT8 ONNX + Silero VAD ONNX)
   - `messengers/` (port `5215`, `serenity` Discord + `teloxide`/`reqwest` Telegram + HTTP admin API + chime/post advisors)
   - `brain/embed_server.py` (port `8011` or in-process `Embedder` using `fastembed`/`ort` quantized ONNX with idle auto-unload)
   - `vendor/tts-engine/` (port `8002` or in-process `TtsEngine` using `ort` GPT-SoVITS ONNX + `piper-rs`/`kokoro-tts` low-RAM fallback, idle auto-unload, Socket.IO + HTTP contract)
   - `vision/vlm_service.py` (port `8014` `/ws/vlm_feed`, `/api/latest`, `/api/health`, API/Ollama-vision default + optional local ONNX/GGUF)
   - `contrib/ollama-bridge/` (port `11435` OpenAI-to-Ollama loopback proxy)
2. **`openamika-pet`** (`pet.py`) — Pure-Rust desktop pet controller (Unix socket / named-event single-instance IPC, geometry JSON, AppArmor diagnostics, feature-gated `wry`/`tao` WebKitGTK or Chromium `--app` launcher).
3. **`openamika-agents`** (`servers/openamika-agents/`) — Wave 0 MCP stdio server (`rmcp` `3.15.0`) wrapping `hermes` and `nanomuse` adapters (`D43`).
4. **`openamika-iot`** (`servers/openamika-iot/` + `IoT/`) — Wave 0 MCP stdio/HTTP (`:8010`) server (`rmcp` `3.15.0` + `rumqttc` `0.25.1` + `serialport` `4.10.1` + `openamika-iot-disclaimer` gate).

## Wave-by-Wave Port Plan

| Wave | Source Unit | Target Crate(s) | Status | Strategy |
| --- | --- | --- | --- | --- |
| 0 | `IoT/` (`33` lines) | `iot-rs` / `openamika-iot` CLI subcommand | caution | `patch_herdsman_windows` ash.js `hupcl: false` patcher |
| 0 | `avatar/` (`159` lines) | `avatar-rs` | ready | Exact JSON retargeting for `Host` paper doll |
| 0 | `speech/utils/` (`53` lines) | `ctc-alignment-rs` | ready | `ndarray` CTC forced alignment (`app record` / list wrapper) |
| 0 | `contrib/ollama-bridge/` (`419` lines) | `ollama-bridge-rs` | ready | `axum` + `reqwest` loopback-only OpenAI->Ollama proxy |
| 0 | `servers/openamika-agents/` (`1,020` lines) | `openamika-agents-rs` | caution (`D43`) | Single unified crate (`adapters` + `server` + `__main__`) via `rmcp` |
| 0 | `servers/openamika-iot/` (`552` lines) | `openamika-iot-rs` | caution | `rmcp` + `rumqttc` + disclaimer gate |
| 0 | `po_contract` (`brain/po_contract.py` == `speech/po_contract.py`) | `openamika-po-contract` | shared | Extracted first to unblock `scripts/`, `speech/`, `brain/` cleanly |
| 0 | `messengers/` (`4,745` lines) | `messengers-rs` | caution | Core advisor/room/place/outbox state machine + Discord/Telegram + HTTP |
| 0 | `pet.py` (`1,512` lines) | `openamika-pet` | blocked (`D4`) | IPC + geometry + AppArmor + Chromium `--app` / gated `wry`+`tao` |
| 0 | `vendor/tts-engine/` (`1,450` lines) | `tts-engine-rs` | blocked (`D6`) | `ort` GPT-SoVITS ONNX + `piper-rs`/`kokoro-tts` + idle unload |
| 1 | `scripts/` (`3,623` lines) | `openamika-scripts` | caution | CLI subcommands (`setup`, `eval`, `scan-repeats`, `download-sensevoice`) |
| 1 | `speech/` (`8,895` lines) | `speech-rs` | blocked (`D5`) | `axum` gateway + `sherpa-rs` STT/VAD + Live2D/SFX/parser |
| 2 | `vision/` (`450` lines) | `vision-rs` | blocked (`D7`) | `axum` + `tokio-tungstenite` `/ws/vlm_feed`, API/Ollama VLM backend |
| 2 | `brain/` (`16,410` lines) | `brain-rs` | blocked (`D3`) | `axum` + `socketioxide` + `CandidateF` memory + `fastembed`/`ort` + LLM clients |
| 3 | `launch.py` (`2,924` lines) | `openamika` (`rust/app`) | caution | Whole-stack orchestrator, `--check`, `--diagnose`, `--wipe-memory` |
