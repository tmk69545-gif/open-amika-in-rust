# Research: D37 (`tts-infer-pack`)

- **Source sites:** `vendor/tts-engine/main.py:690,997`
- **Rust replacement:** ort `2.0.0-rc.15` (`tts-engine-rs`)
- **Primary notes:** Internal upstream GPT-SoVITS inference package; replaced by native Rust ONNX runner + Piper/Kokoro fallback.
