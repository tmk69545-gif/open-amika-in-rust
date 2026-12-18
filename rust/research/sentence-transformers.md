# Research: D32 (`sentence-transformers`)

- **Source sites:** `brain/embed_server.py`
- **Rust replacement:** fastembed `8.0.0` / ort `2.0.0-rc.15` + tokenizers `1.0.0`
- **Primary notes:** Loads ONNX `BAAI/bge-m3` / quantized `BGESmallENV15Q` on-demand with CLS pooling, L2 norm -> slice 768 -> L2 norm, and idle unload.
