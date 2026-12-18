# Research: D16 (`transformers`)

- **Source sites:** `brain/embed_server.py, vision/vlm_service.py`
- **Rust replacement:** tokenizers `1.0.0` + ort `2.0.0-rc.15`
- **Primary notes:** HuggingFace tokenizers + ONNX Runtime for quantized local models, or HTTP API for remote/Ollama VLM.
