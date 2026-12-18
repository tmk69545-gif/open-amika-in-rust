<div align="center">

<img src="docs/images/amika-avatar.png" alt="Amika" width="180">

# OpenAmika in Rust (`open-amika-in-rust`)

**Hi! I'm Amika** — MekaHime's AI companion, rewritten in **pure Rust** for ultra-low memory (~31 MiB RSS), instant startup (<1s), cross-platform desktop & Android support, 100% free cloud/local setup, webcam vision, and a frameless transparent Desktop Pet.

> **Maintainer / Pure-Rust Port:** `unknow dev` ([tmk69545-gif/open-amika-in-rust](https://github.com/tmk69545-gif/open-amika-in-rust)) · **Upstream Original Project:** [zeekk0/OpenAmika](https://github.com/zeekk0/OpenAmika) by MekaHime Inc. · **License:** MIT ([LICENSE](LICENSE) & [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md))

[![Made with Love](https://img.shields.io/badge/Made%20with-Love-ff69b4)](https://www.mekahime.com/openamika)
[![Rust](https://img.shields.io/badge/Rust-Pure%20Rust%20Port-orange?logo=rust)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/platform-Linux%20%7C%20Windows%20%7C%20macOS%20%7C%20Android-0078D6)](#cross-platform-setup--run)
[![License: MIT](https://img.shields.io/badge/license-MIT-43b581)](LICENSE)
[![Hugging Face](https://img.shields.io/badge/%F0%9F%A4%97%20Hugging%20Face-MekaHime%2FMekaHime__Amika-ffcc4d)](https://huggingface.co/MekaHime/MekaHime_Amika)
[![Discord](https://img.shields.io/badge/Discord-MekaHime-5865F2?logo=discord&logoColor=white)](https://discord.gg/mekahime)

</div>

---

## Pure-Rust Features (By `unknow dev`)

- **100% Pure Rust Runtime (Zero Python Required):** Single ~31 MiB RSS `openamika` binary hosting Brain (`:5202`), Speech/UI/Groq-Whisper ASR (`:53000`), Embedder (`:8011`), Vision (`:8014`), and Messengers (`:5215`). Starts in <1 second.
- **First-Time Free Setup Guide (`/guide`):** On very first launch, automatically opens an interactive setup screen with **100% free API provider links**, preset buttons, Colab GPU voice tester, Live2D check, and one-click activation.
- **Native Transparent Desktop Pet (`openamika-pet`):** Pure-Rust `tao` + `wry` (`--features pet-webview`) frameless transparent always-on-top Live2D pet across **Windows (WebView2)**, **macOS (WKWebView)**, and **Linux (WebKitGTK)** — zero background box, drag anywhere on Amika, scroll wheel to zoom around her feet, and hover dock (`Power`, `Mic`, `Camera`, `Full page`, `Close`).
- **Turn-Gated Webcam Eyes (`openamika-vision`):** Captures frames on-demand when Camera (`c`) is ON and you speak/type (`"mode": "turn"` + 10s scene diff cache) so free Vision quotas last all day.
- **Authentic GPU Voice for Free:** Uses `scripts/OpenAmika_Free_GPU_Voice.ipynb` on **Google Colab Free T4 GPU** so CPU-only laptops get instant `MekaHime_Amika` anime voice replies.

---

## Minimum & Recommended System Requirements

| Tier | CPU | RAM | GPU / VRAM | Disk Space | OS Support |
|---|---|---|---|---|---|
| **Minimum (Free Cloud Brain + Silent/Colab Voice)** | Dual-core x86_64 or ARM64 | **4 GB** (`openamika` binary uses ~31 MiB RSS) | **None required** | **~1.5 GB** (Rust binary + Live2D model) | Linux, Windows 10/11, macOS 12+, Android 9+ (Termux) |
| **Balanced (Cloud Brain + Pure-Rust Groq STT + Local Embedder)** | Quad-core (i5 / Ryzen 5 / Apple M1+) | **8 GB** | None required (or Google Colab T4 free) | **~3.5 GB** (includes Live2D + optional `bge-m3`) | Linux, Windows 10/11, macOS 12+ |
| **Full Local GPU (Local Ollama 27B + Local GPT-SoVITS + Vision)** | 6+ cores | **16–32 GB** | **32 GB VRAM** (or ~6 GB VRAM for Semi-Local) | **~30–40 GB** | Linux, Windows 10/11, macOS Apple Silicon (unified memory) |

---

## Setup Requirements (Per Platform)

### Common Requirements (All Platforms)
- [Rust Toolchain (`rustup`)](https://rustup.rs) + `git` (for compiling from source)
- A modern browser (`Chromium` / `Chrome` / `Edge` / `Firefox` / `Safari`) for `/use` & `/guide`
- `ffmpeg` *(optional — recommended on Linux/macOS/Windows/Android for native webcam capture fallback)*
- **At least 1 Free Brain Provider Key** *(see [100% Free API & Voice Links](#-100-free-api--voice-links) below — \$0 required)*

### Platform-Specific Prerequisites
- **Linux (`Ubuntu 22.04–26.04`, `Debian`, `Arch`):**
  ```bash
  # Ubuntu / Debian build tools + WebKitGTK headers for transparent Desktop Pet (pet-webview):
  sudo apt update
  sudo apt install -y build-essential pkg-config libssl-dev ffmpeg libwebkit2gtk-4.1-dev libgtk-3-dev
  ```
  - **Arch Linux:** `sudo pacman -S --needed base-devel openssl pkgconf ffmpeg webkit2gtk-4.1 gtk3`
- **Windows (`10 / 11`):**
  - Install [Rustup](https://rustup.rs) + Microsoft C++ Build Tools (Desktop development with C++)
  - Microsoft Edge **WebView2 Runtime** (pre-installed on Windows 11; [Windows 10 installer](https://developer.microsoft.com/microsoft-edge/webview2/)) — gives native transparent Desktop Pet (`pet-webview`) out of the box!
- **macOS (`12+`, Intel & Apple Silicon):**
  - Install Xcode Command Line Tools: `xcode-select --install`
  - Install [Rustup](https://rustup.rs) — macOS **WKWebView** builds native transparent Desktop Pet (`pet-webview`) automatically with zero extra libraries.
- **Android (`Termux` Standalone OR `Remote Mobile Client`):**
  - Install **Termux** (from [GitHub Releases](https://github.com/termux/termux-app/releases) / F-Droid) + **Chrome for Android**
  - *(Note: Floating Desktop Pet `openamika-pet` is Desktop-only on Windows/macOS/Linux; on Android, Amika runs inside Chrome mobile / fullscreen PWA with touch, mic, and rear/front camera!)*

---

## Cross-Platform Setup & Run

### Linux & macOS
```bash
git clone https://github.com/tmk69545-gif/open-amika-in-rust.git
cd open-amika-in-rust
chmod +x setup.sh run.sh
./setup.sh        # Builds Rust binaries, sets low-RAM defaults, creates desktop shortcut & opens /guide
```
**Easy Run Commands:**
- `./run.sh` — Start OpenAmika (automatically opens `/guide` on first launch, `/use` afterwards)
- `./run.sh --guide` — Open the Free First-Time Setup Guide (`/guide`) anytime
- `./run.sh --pet` — Launch floating transparent Companion / Desktop Pet (`p` = Power, `m` = Mic, `c` = Camera)
- `./run.sh --stop` (or `./stop_openamika.sh`) — Stop all services cleanly
- **Desktop / Finder Click:** Launch via `OpenAmika.desktop` (Linux) or `OpenAmika.command` (macOS)

### Windows (`10 / 11`)
```powershell
git clone https://github.com/tmk69545-gif/open-amika-in-rust.git
cd open-amika-in-rust
powershell -ExecutionPolicy Bypass -File scripts\setup_windows_rust.ps1
```
**Easy Run:**
- Double-click **`Start_OpenAmika.bat`** (opens `/guide` on first launch, `/use` afterwards)
- Double-click **`Start_OpenAmika_Pet.bat`** (transparent frameless WebView2 Desktop Pet)
- Double-click **`Stop_OpenAmika.bat`** (stops all services cleanly)

### Android (`Termux` Local + Mobile Chrome)
```bash
git clone https://github.com/tmk69545-gif/open-amika-in-rust.git
cd open-amika-in-rust
bash scripts/setup_android_termux.sh
./run_android.sh
```
Then open **`http://127.0.0.1:53000/guide`** in Chrome on your Android phone (`127.0.0.1` grants full Microphone & Camera permissions in Android Chrome!).

> **Remote Android / Mobile Access (Running Server on PC/Mac):**
> Run OpenAmika on your Windows/Linux/Mac computer and use [Tailscale Serve](Tailscale_Serve_OpenAmika.bat) (`https://...ts.net`) or set `OPENAMIKA_ALLOWED_HOSTS`, then open the HTTPS URL in Chrome on Android for full voice + webcam access anywhere.

---

## 🆓 100% Free API & Voice Links

Open **`http://localhost:53000/guide`** inside OpenAmika to paste and test any of these in 1 click:

| Component | Free Provider / Option | Direct Signup / Download Link | Notes |
|---|---|---|---|
| **Brain (Fast Cloud)** | **Groq Cloud** | [console.groq.com/keys](https://console.groq.com/keys) · [Models](https://console.groq.com/docs/models) | Fastest free replies (~0.3s); supports Llama / GPT-OSS / Qwen |
| **Brain & Vision** | **Google AI Studio (Gemini)** | [aistudio.google.com/apikey](https://aistudio.google.com/apikey) | Free multimodal tier (~250–1,500 RPD depending on Flash model) |
| **Brain (`:free`)** | **OpenRouter Free Tier** | [openrouter.ai/keys](https://openrouter.ai/keys) · [Free Models](https://openrouter.ai/models?max_price=0) | Pick `:free` models with \$0 credit |
| **Brain (100% Offline)** | **Ollama** | [ollama.com/download](https://ollama.com/download) · [Library](https://ollama.com/library) | `ollama pull qwen2.5:3b` (4–8 GB RAM) or `gemma3:27b` (32 GB VRAM) |
| **Authentic Amika Voice** | **Google Colab Free T4 GPU** | [colab.research.google.com](https://colab.research.google.com) | Upload [scripts/OpenAmika_Free_GPU_Voice.ipynb](scripts/OpenAmika_Free_GPU_Voice.ipynb), select T4 GPU, paste `trycloudflare.com` URL |
| **Ears (Mic / STT)** | Pure-Rust Groq `whisper-large-v3-turbo` | Uses your Groq key automatically | Zero Python / zero local model RAM needed (~0.4s latency) |

---

## Desktop Pet Controls (`openamika-pet`)

- **Transparent frameless window:** Floats above other windows with zero dark box (`tao` + `wry` across Windows WebView2, macOS WKWebView, and Linux WebKitGTK).
- **Drag anywhere on Amika** to move her window across your screen; **scroll wheel** zooms smoothly around her feet and remembers position in `logs/pet-window/window.json`.
- **Hover dock & shortcuts:** `p` (Power), `m` (Mic), `c` (Camera), Full Page handover, and Close (`×`).
- **Linux Wayland note:** On Ubuntu/GNOME/KDE Wayland sessions, `openamika-pet` automatically applies `WEBKIT_DISABLE_DMABUF_RENDERER=1` (preventing Intel `i915`/DMA-BUF WebKit crashes) and `GDK_BACKEND=x11` (when `DISPLAY` is available so bottom-right placement, drag, and zoom work cleanly). Set `GDK_BACKEND=wayland` explicitly if you prefer native Wayland positioning.

---

## Her helpers: Hermes and nanoMuse

She can hand errands to [Hermes Agent](https://hermes-agent.nousresearch.com) or [nanoMuse](https://github.com/nano-muse/nanoMuse) via `config/tools.json`. Download the Live2D model + helper paper doll with `./setup.sh --accept-voice-license` (or `openamika-scripts setup-tts --assets-only --accept-voice-license`). Full setup details are in [docs/TOOLS.md](docs/TOOLS.md).

---

## Licenses

- OpenAmika's code is **MIT** ([LICENSE](LICENSE)). Third-party parts keep their own licenses ([THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)); the Live2D Cubism Core in `ui/vendor/` is not MIT.
- **Amika herself is not MIT.** Her character, art, voice, Live2D model and their weights, and the paper doll of her desk view ([MekaHime/MekaHime_Amika](https://huggingface.co/MekaHime/MekaHime_Amika)), belong to MekaHime Inc. and are free under a personal-use license: personal use only, 18+, no redistribution or re-hosting, and no training other models on them. See [MekaHime_Amika LICENSE](https://huggingface.co/MekaHime/MekaHime_Amika/blob/main/LICENSE).
- Built on [pixi-live2d-display](https://github.com/guansss/pixi-live2d-display) with the [Live2D Cubism SDK](https://www.live2d.com/en/sdk/about/), [Groq](https://groq.com), [Google Gemini](https://ai.google.dev), [OpenRouter](https://openrouter.ai), [Ollama](https://ollama.com), and the [Model Context Protocol](https://modelcontextprotocol.io). Thank you.

## Support

- **Pure-Rust Port Issues / Repo:** [tmk69545-gif/open-amika-in-rust](https://github.com/tmk69545-gif/open-amika-in-rust) (maintained by `unknow dev`)
- **Upstream OpenAmika:** [zeekk0/OpenAmika](https://github.com/zeekk0/OpenAmika) · hi@mekahime.com · [Discord](https://discord.gg/mekahime) · [Donate](https://www.mekahime.com/donate)

<p align="center">
  <a href="https://www.mekahime.com">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/images/mekahime-logo-white.png">
      <img src="docs/images/mekahime-logo-card.png" alt="MekaHime" width="220">
    </picture>
  </a>
</p>
