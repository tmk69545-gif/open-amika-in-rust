# Research: Core ML, Audio & Low-Memory ONNX Architecture (`D10`, `D14`–`D16`, `D21`, `D23`, `D25`, `D30`, `D32`, `D34`, `D36`–`D37`)

Target host: Ubuntu 26.04.1 LTS x86_64, Intel Core i5-6440HQ (CPU-only, 14 GiB RAM + 4 GiB swap).

## 1. PyTorch Replacement (`D10`: `torch`)
- **Crates:** `ort` `2.0.0-rc.15` (ONNX Runtime bindings; `download-binaries` fetches prebuilt CPU `.so` on x86_64 glibc without CMake), `ndarray` `0.17.2` (tensor math such as `speech/utils/ctc_alignment.py`).
- **Low-memory strategy:** Never keep unused models pinned in RSS. Wrap heavy sessions (`Embedder`, `TtsEngine`, `SttEngine`) behind lazy initialization + configurable idle auto-unload (`drop(session)`).

## 2. STT & VAD (`D21`, `D23`, `D34`: `funasr`, `export-meta`, `silero-vad`)
- **Crate:** `sherpa-rs` `0.6.8` (Rust bindings to `k2-fsa/sherpa-onnx`, which ships official examples `sense_voice.rs` and `sense_voice_simulate_streaming_microphone.rs` pairing `Silero VAD` 512-sample @ 16 kHz frames with `SenseVoiceSmall`).
- **Note:** Requires prebuilt `sherpa-onnx` Linux x64 archive (default `build.rs` download or `SHERPA_ONNX_LIB_DIR`), avoids compiling C++ from source (`cmake` not preinstalled). `funasr.utils.postprocess_utils.rich_transcription_postprocess` and `export_meta` live-model-export helpers are replaced with pure-Rust token cleanup (no live Torch->ONNX export at runtime).

## 3. Embeddings (`D16`, `D32`: `transformers`, `sentence-transformers`)
- **Crates:** `fastembed` `8.0.0` (ONNX Runtime backed), `ort` `2.0.0-rc.15`, `tokenizers` `1.0.0`.
- **Primary findings:**
  - `BAAI/bge-m3` (`pytorch_model.bin` `2,271,145,830` bytes) already lists HuggingFace `onnx/model.onnx` paths in `scripts/default_models.manifest.json`.
  - `fastembed` provides `Bgem3Embedding` as well as quantized `TextEmbedding` (`EmbeddingModel::BGESmallENV15Q`, INT8) cached via `HF_HOME` / `FASTEMBED_CACHE_DIR`.
  - Because `brain/f_memory.py` fixes `DIMENSIONS = 768`, we preserve CLS pooling + L2 normalize -> slice 768 -> L2 normalize when running ONNX `bge-m3` (INT8 or FP16/ONNX on-demand with idle unload), or support `migrate_embeddings` when switching models.

## 4. TTS (`D6`, `D25`, `D30`, `D37`: `gpt-sovits`, `process-ckpt`, `tts-infer-pack`)
- **Crates:** `ort` `2.0.0-rc.15` (GPT-SoVITS ONNX pipeline, e.g. `gpt-sovits-onnx-rs` / `mzdk100/gpt-sovits` architecture), `piper-rs` `0.2.0` / `kokoro-tts` `0.3.3` lightweight fallback, `jieba-rs` `0.12.1`.
- **Primary constraint:** `scripts/MekaHime_Amika.manifest.json` distributes PyTorch checkpoints (`MekaHime_Amika.ckpt` `155 MB`, `MekaHime_Amika.pth` `173 MB`), not ONNX files. Therefore:
  1. The Rust TTS engine faithfully implements the exact HTTP (`/ping`, `/api/characters`, `/api/health`) and Socket.IO (`tts_request_gateway` -> `task_queued` / `audio_ready` / `error`) contract including multi-tag `【emotion】` parsing, 15s ref limit, punctuation filtering, and 3 MiB chunking.
  2. Inference runs pure-Rust `ort` on ONNX weights once exported from `.ckpt`/`.pth`, OR runs ultra-low-RAM `piper-rs`/`kokoro-tts` when configured, OR runs disabled (`services.tts.enabled = false`).

## 5. Audio I/O (`D14`, `D15`, `D36`: `soundfile`, `torchaudio`, `torchcodec`)
- **Crates:** `hound` `3.5.1` (PCM WAV read/write), `rubato` `5.1.1` (high-quality audio resampling to/from 16 kHz / target rate), `symphonia` `0.6.1` (compressed audio decoding where `torchaudio`/`torchcodec` decoded mp3/ogg/webm uploads).
