# Research: D15 (`torchaudio`)

- **Source sites:** `speech/api.py, vendor/tts-engine/main.py`
- **Rust replacement:** rubato `5.1.1` + symphonia `0.6.1` + hound `3.5.1`
- **Primary notes:** Pure-Rust audio decoding and resampling to 16 kHz / target TTS sample rates.
