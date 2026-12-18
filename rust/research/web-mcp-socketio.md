# Research: Web Frameworks, Socket.IO & MCP (`D1`, `D3`, `D5`, `D8`, `D9`, `D11`, `D12`, `D22`)

## HTTP / ASGI / WSGI Frameworks (`fastapi`, `flask`, `starlette`, `uvicorn`)
- **Replacement:** `axum` `0.8.9` + `tokio` `1.54.2` + `tower-http`.
- **Reimplemented behaviors (only what OpenAmika uses):**
  - Loopback/DNS-rebinding `LocalOnly` / `LocalGuard` middleware (`Host` allowlist for `localhost`, `127.0.0.1`, `[::1]`, or explicit bind IP; `Origin` refusal or Tailscale Serve trusted proxy header rules).
  - Static UI mount (`/ui/`, `/static/`, `/avatar_models/`) with MIME types (`.woff2` -> `font/woff2`), Windows/invalid-path `404` mapping, `Cache-Control` rules, `DROPPED_FILE_HEADERS`, and mtime `?v=` asset stamping on HTML responses.
  - WebSocket routes (`/ws/*`, `/ws/vlm_feed`).

## Socket.IO (`D12`: `socketio`, `D22`: `flask-socketio`)
- **Server replacement:** `socketioxide` `0.19.1` integrated with `axum` `0.8.9`, configured with WebSocket-only transport when serving external Socket.IO clients and identical Origin refusal middleware (`LocalOnly`).
- **Client replacement:** `rust_socketio` `0.6.0` (when talking to external services like a user-hosted TTS URL on `:8002`) and in-process `tokio::sync::mpsc` / `broadcast` channels when brain + speech + messengers run consolidated inside `openamika`.

## MCP (`D11`: `mcp`)
- **Replacement:** `rmcp` `3.15.0` (official Rust Model Context Protocol SDK on crates.io).
- **Usage:**
  - `servers/openamika-agents`: stdio transport MCP server exposing `hermes` and `nanomuse` bridges (`D43`).
  - `servers/openamika-iot`: stdio and `--http` MCP server (`:8010`) exposing smart-home tools after `IOT_DISCLAIMER` version check.
  - `brain/f_tools.py`: MCP stdio client spawning configured tool servers from `config/tools.json` cleanly via `rmcp` client transport.
