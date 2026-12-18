# Research: D35 (`system`)

- **Source sites:** `Internal dynamic module path in TTS_infer_pack`
- **Rust replacement:** std::env / std::process
- **Primary notes:** Not a PyPI dependency; OS/process introspection in Rust uses `std` and `sysinfo` / `/proc` reads directly on Linux.
