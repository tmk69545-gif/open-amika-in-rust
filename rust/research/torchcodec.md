# Research: D36 (`torchcodec`)

- **Source sites:** `vendor/tts-engine/main.py:620`
- **Rust replacement:** symphonia `0.6.1` + hound `3.5.1`
- **Primary notes:** Guard import used only as torchaudio fallback check; pure-Rust decoding uses symphonia/hound.
