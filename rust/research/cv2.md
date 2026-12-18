# Research: D18 (`cv2`)

- **Source sites:** `vision/vlm_service.py:310,390`
- **Rust replacement:** image `0.25.10`
- **Primary notes:** Only JPEG frame decoding/resizing is needed (`imdecode`); replaced cleanly by `image::load_from_memory`.
