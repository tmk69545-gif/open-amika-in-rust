# Research: D21 (`export-meta`)

- **Source sites:** `speech/model.py:780`
- **Rust replacement:** None (removed via pre-exported ONNX)
- **Primary notes:** Build-time FunASR helper used only to export Torch weights to ONNX; pure-Rust runtime uses pre-exported ONNX via `sherpa-rs`.
