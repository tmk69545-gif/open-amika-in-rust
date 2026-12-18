# Research: D17 (`-po-support`)

- **Source sites:** `scripts/eval_addressed.py, scripts/scan_repeats.py`
- **Rust replacement:** Internal crate (tests/_po_support.py)
- **Primary notes:** Not a PyPI dependency; `tests/_po_support.py` shares prompt/webui contract helpers. Rust `openamika-po-contract` replaces it directly.
