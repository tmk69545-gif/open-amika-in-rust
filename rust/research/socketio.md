# Research: D12 (`socketio`)

- **Source sites:** `speech/api.py, messengers/service.py, scripts/setup_tts.py`
- **Rust replacement:** socketioxide `0.19.1` (server) + rust_socketio `0.6.0` (client)
- **Primary notes:** WebSocket-only Engine.IO/Socket.IO with internal Tokio channels when brain+speech+messengers run consolidated.
