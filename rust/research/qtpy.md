# Research: D31 (`qtpy`)

- **Source sites:** `pet.py:948,1489-1581,1677-1678`
- **Rust replacement:** tao `0.38.0` + wry `0.58.2` (feature-gated) + Chromium `--app` fallback
- **Primary notes:** Qt6 WebEngine wrapper replaced by `wry`+`tao` when WebKitGTK `-dev` headers exist, or pure-Rust Chromium `--app` process otherwise.
