# Research: D25 (`gpt-sovits`)

- **Source sites:** `vendor/tts-engine/`
- **Rust replacement:** ort `2.0.0-rc.15` + jieba-rs `0.12.1` + piper-rs `0.2.0` / kokoro-tts `0.3.3`
- **Primary notes:** Runs GPT-SoVITS ONNX pipeline (requires one-time conversion of MekaHime_Amika `.ckpt`/`.pth`) with idle auto-unload and low-RAM Piper/Kokoro fallback.
