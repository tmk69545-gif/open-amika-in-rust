# Research: D30 (`process-ckpt`)

- **Source sites:** `vendor/tts-engine/main.py:746`
- **Rust replacement:** Included in `tts-engine-rs` ONNX metadata inspection
- **Primary notes:** Internal GPT-SoVITS module for reading checkpoint version headers; replaced by ONNX model config JSON/safetensors metadata in Rust.
