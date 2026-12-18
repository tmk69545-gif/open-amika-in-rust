# Research: D34 (`silero-vad`)

- **Source sites:** `speech/api.py:46,187,3033`
- **Rust replacement:** sherpa-rs `0.6.8` / ort `2.0.0-rc.15`
- **Primary notes:** Processes fixed 512-sample @ 16 kHz frames via Silero VAD ONNX (`sherpa-onnx` prebuilt binary).
