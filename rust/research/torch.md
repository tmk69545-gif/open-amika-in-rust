# Research: `torch` (`D10`)

- **Original usage (5 units):** `speech/utils/ctc_alignment.py` (CTC tensor DP/alignment), `speech/model.py` & `speech/api.py` (SenseVoiceSmall + Silero VAD), `brain/embed_server.py` (bge-m3), `vision/vlm_service.py` (Qwen3-VL-2B), `vendor/tts-engine/main.py` (GPT-SoVITS).
- **Selected Rust replacements:**
  - Tensor math (`ctc_alignment`): `ndarray` `0.17.2` (pure CPU float32/int64 arrays, zero PyTorch runtime).
  - Neural inference (`embed`, `speech` VAD/STT, optional `tts` ONNX): `ort` `2.0.0-rc.15` (ONNX Runtime C/C++ prebuilt CPU execution provider via `download-binaries`), `sherpa-rs` `0.6.8`.
  - Vision VLM: remote/Ollama multimodal API default, optional quantized `ort` / `candle-core` `0.11.1` runner to fit 14 GiB CPU RAM.
- **Safety / Parity:** Verify float rounding and CTC indexing on `ctc_alignment` via recorded baseline cases.
