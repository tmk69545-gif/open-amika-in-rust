# Research: D13 (`huggingface-hub`)

- **Source sites:** `brain/embed_server.py, vision/vlm_service.py`
- **Rust replacement:** hf-hub `1.0.0` + reqwest `0.13.5` + sha2 `0.11.3`
- **Primary notes:** Handles HF cache layout (`models--<org>--<name>/snapshots/<rev>/`), pinned commit manifest byte/SHA-256 verification, and `openamika-set-aside/` isolation.
