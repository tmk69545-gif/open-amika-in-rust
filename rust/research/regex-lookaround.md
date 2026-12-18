# Research: PCRE Lookaround & Backreference Regexes (`regex` vs `fancy-regex`)

Static analysis detected regex patterns using lookarounds (`(?=...)`, `(?!...)`, `(?<=...)`, `(?<!...)`) across `launch.py`, `speech/tts_text.py`, `speech/po_contract.py`, `speech/api.py`, `brain/iot_disclaimer.py`, `brain/f_bridge.py`, `brain/f_compat.py`, `brain/f_tools.py`, `messengers/core.py`, and `vendor/tts-engine/main.py`.

- **Rust crate:** `fancy-regex` `0.21.0` (supports lookahead, lookbehind, and backreferences on top of `regex` DFA).
- **Guideline:** Use standard `regex` for simple hot-path literals without lookarounds, and `fancy-regex` anywhere lookarounds or backreferences appear so matching semantics stay exact with Python `re`.
