# Research: D24 (`google` / `google-genai`)

- **Source sites:** `brain/webui.py:16-17`
- **Rust replacement:** reqwest `0.13.5` + serde_json `1.0.157`
- **Primary notes:** Calls Google Gemini REST/SSE API (`generativelanguage.googleapis.com`) directly without SDK wrapper.
