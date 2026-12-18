# Research: D22 (`flask-socketio`)

- **Source sites:** `brain/webui.py`
- **Rust replacement:** socketioxide `0.19.1` + axum `0.8.9`
- **Primary notes:** Replaces Flask-SocketIO (`transports=["websocket"]`, `cors_allowed_origins=refuse_any_origin`) inside the unified Axum router.
