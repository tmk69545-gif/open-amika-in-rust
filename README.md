<div align="center">

<img src="docs/images/amika-avatar.png" alt="Amika" width="180">

# OpenAmika in Rust (`open-amika-in-rust`)

**Hi! I'm Amika** — MekaHime's AI companion, rewritten in **pure Rust** for ultra-low memory (~31 MiB RSS), instant startup (<1s), cross-platform desktop & Android support, 100% free cloud/local setup, webcam vision, and a frameless transparent Desktop Pet.

> **Maintainer / Pure-Rust Port:** `unknow dev` ([tmk69545-gif/open-amika-in-rust](https://github.com/tmk69545-gif/open-amika-in-rust)) · **Upstream Original Project:** [zeekk0/OpenAmika](https://github.com/zeekk0/OpenAmika) by MekaHime Inc. · **License:** MIT ([LICENSE](LICENSE) & [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md))

[![Made with Love](https://img.shields.io/badge/Made%20with-Love-ff69b4)](https://www.mekahime.com/openamika)
[![Rust](https://img.shields.io/badge/Rust-Pure%20Rust%20Port-orange?logo=rust)](https://www.rust-lang.org/)
[![Platform](https://img.shields.io/badge/platform-Linux%20%7C%20Windows%20%7C%20macOS%20%7C%20Android-0078D6)](#install--setup-commands-all-devices)
[![License: MIT](https://img.shields.io/badge/license-MIT-43b581)](LICENSE)
[![Hugging Face](https://img.shields.io/badge/%F0%9F%A4%97%20Hugging%20Face-MekaHime%2FMekaHime__Amika-ffcc4d)](https://huggingface.co/MekaHime/MekaHime_Amika)
[![Discord](https://img.shields.io/badge/Discord-MekaHime-5865F2?logo=discord&logoColor=white)](https://discord.gg/mekahime)

</div>

---

## Pure-Rust Features (By `unknow dev`)

- **100% Pure Rust Runtime (Zero Python Required):** Single ~31 MiB RSS `openamika` binary hosting Brain (`:5202`), Speech/UI/Groq-Whisper ASR (`:53000`), Embedder (`:8011`), Vision (`:8014`), and Messengers (`:5215`). Starts in <1 second.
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
- A modern browser (`Chromium` / `Chrome` / `Edge` / `Firefox` / `Safari`) for `/setup` & `/use`
- `ffmpeg` *(optional — recommended on Linux/macOS/Windows/Android for native webcam capture fallback)*
- **At least 1 Free Brain Provider Key** *(see [100% Free API & Voice Links](#-100-free-api--voice-links) below — $0 required)*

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

## Install & Setup Commands (All Devices)

One command (`--auto`) automatically sets up **all local components** on every platform: OS build tools + `Rust`, pure-Rust release binaries (`~31 MiB RSS`), `Ollama` (with Termux `tur-repo` on Android), auto-downloads your RAM-matched `Qwen` model (`qwen2.5:1.5b` on 4–6 GB phones/PCs, `qwen2.5:3b` on 8–16 GB, `qwen2.5:7b` on 24+ GB), local `bge-m3-d768` embedder, and Amika's ~90 MB Live2D avatar.

> **Interactive Cloud Keys / 18+ License note:** Pass `--accept-voice-license` (`-AcceptVoiceLicense` on Windows) for completely unattended Live2D download if you accept [MekaHime's 18+ personal hobby license](https://huggingface.co/MekaHime/MekaHime_Amika/blob/main/LICENSE). Or omit `--auto` (`./setup.sh`) to walk through Groq / Gemini / OpenRouter / Colab GPU Voice step by step.

### Linux (Ubuntu / Debian / Mint / Pop!_OS)
```bash
sudo apt update && sudo apt install -y git curl build-essential pkg-config libssl-dev ffmpeg libwebkit2gtk-4.1-dev libgtk-3-dev
git clone https://github.com/tmk69545-gif/open-amika-in-rust.git && cd open-amika-in-rust && ./setup.sh --auto
```
- **Run anytime:** `./run.sh` (`/setup` on first launch, `/use` afterwards) · `./run.sh --setup` (open Setup UI) · `./run.sh --pet` (transparent Desktop Pet) · `./run.sh --stop` · desktop shortcut `OpenAmika.desktop`

### Linux (Arch / Manjaro / EndeavourOS)
```bash
sudo pacman -S --needed git base-devel openssl pkgconf curl ffmpeg webkit2gtk-4.1 gtk3
git clone https://github.com/tmk69545-gif/open-amika-in-rust.git && cd open-amika-in-rust && ./setup.sh --auto
```

### Linux (Fedora / RHEL)
```bash
sudo dnf install -y git gcc gcc-c++ make pkg-config openssl-devel curl ffmpeg webkit2gtk4.1-devel gtk3-devel
git clone https://github.com/tmk69545-gif/open-amika-in-rust.git && cd open-amika-in-rust && ./setup.sh --auto
```

### macOS (Intel & Apple Silicon M1–M4)
```bash
xcode-select --install 2>/dev/null || true
git clone https://github.com/tmk69545-gif/open-amika-in-rust.git && cd open-amika-in-rust && ./setup.sh --auto
```
- **Run anytime:** `./run.sh` · `./run.sh --pet` (native WKWebView transparent Desktop Pet) · `./run.sh --stop` · or double-click **`OpenAmika.command`** in Finder

### Windows 10 / 11
- **PowerShell (auto-installs Git if needed + builds WebView2 Pet + Ollama + Qwen + Live2D):**
  ```powershell
  if (-not (Get-Command git -ErrorAction SilentlyContinue)) { winget install -e --id Git.Git --accept-source-agreements --accept-package-agreements; $env:Path = [Environment]::GetEnvironmentVariable("Path","Machine") + ";" + [Environment]::GetEnvironmentVariable("Path","User") }; git clone https://github.com/tmk69545-gif/open-amika-in-rust.git; cd open-amika-in-rust; .\Setup_OpenAmika.bat -Auto
  ```
- **Command Prompt (`cmd`) / Git Bash:**
  ```bat
  git clone https://github.com/tmk69545-gif/open-amika-in-rust.git && cd open-amika-in-rust && Setup_OpenAmika.bat -Auto
  ```
  *(Or in Git Bash run `./setup.sh --auto` directly.)*
- **Run anytime:** Double-click **`Start_OpenAmika.bat`** · **`Start_OpenAmika_Pet.bat`** (WebView2 transparent Desktop Pet) · **`Stop_OpenAmika.bat`**

### Android (Termux Standalone — Pre-Compiled OR Compile on Phone)
1. Install **Termux** from [F-Droid](https://f-droid.org/en/packages/com.termux/) or [GitHub Releases](https://github.com/termux/termux-app/releases) *(do not use the deprecated Google Play Store build)* and **Chrome for Android**.
2. Choose **Pre-compiled** (fast ~15 MB download, no Rust compiler needed) **or Compile on Phone** (`cargo build --release`):
   - **Option A — Automatic 1-Command Setup (upgrades Termux `openssl` / `libcrypto` so `git` works cleanly, downloads pre-compiled ARM64 binary if available, installs `tur-repo` `ollama`, `qwen2.5:1.5b`/`3b`, and Live2D):**
     ```bash
     pkg update -y && apt full-upgrade -y -o Dpkg::Options::="--force-confdef" -o Dpkg::Options::="--force-confold" && pkg install -y openssl git tur-repo && git clone https://github.com/tmk69545-gif/open-amika-in-rust.git && cd open-amika-in-rust && bash setup.sh --auto
     ```
   - **Option B — Full Pre-Compiled 1-Command Setup (`--prebuilt --auto`, zero Rust/Clang compile):**
     ```bash
     pkg update -y && apt full-upgrade -y -o Dpkg::Options::="--force-confdef" -o Dpkg::Options::="--force-confold" && pkg install -y openssl git curl tar tur-repo && git clone https://github.com/tmk69545-gif/open-amika-in-rust.git && cd open-amika-in-rust && bash setup.sh --prebuilt --auto
     ```
     *(Already cloned? Just run inside the folder: `bash setup.sh --prebuilt --auto` — downloads `openamika-android-aarch64.tar.gz`, verifies `SHA256SUMS.txt`, sets up `ollama` + `qwen2.5` + Live2D.)*
   - **Option C — Full Compile-on-Phone 1-Command Setup (`--source --auto`, `cargo build --release`):**
     ```bash
     pkg update -y && apt full-upgrade -y -o Dpkg::Options::="--force-confdef" -o Dpkg::Options::="--force-confold" && pkg install -y openssl git rust clang cmake make pkg-config tur-repo && git clone https://github.com/tmk69545-gif/open-amika-in-rust.git && cd open-amika-in-rust && bash setup.sh --source --auto
     ```
   *(Running `bash setup.sh` without `--auto` also asks interactively `[1] Pre-compiled` vs `[2] Compile on phone`.)*
- **Run anytime:** `bash run_android.sh` (auto-starts `ollama serve` + `termux-wake-lock`), then open **`http://127.0.0.1:53000/setup`** in Android Chrome (`127.0.0.1` grants Microphone & Camera access).

### Desktop Pre-Compiled 1-Command Setup (No Compiler / No Visual Studio Required)
- **Linux (`x86_64`, includes WebKitGTK Pet):**
  ```bash
  sudo apt update && sudo apt install -y git curl tar libwebkit2gtk-4.1-0 libgtk-3-0 ffmpeg
  git clone https://github.com/tmk69545-gif/open-amika-in-rust.git && cd open-amika-in-rust && ./setup.sh --prebuilt --auto
  ```
- **macOS (Apple Silicon `arm64`, includes WKWebView Pet):**
  ```bash
  git clone https://github.com/tmk69545-gif/open-amika-in-rust.git && cd open-amika-in-rust && ./setup.sh --prebuilt --auto
  ```
- **Windows 10 / 11 (`x86_64`, PowerShell, includes WebView2 Pet — no Rustup/MSVC needed):**
  ```powershell
  if (-not (Get-Command git -ErrorAction SilentlyContinue)) { winget install -e --id Git.Git --accept-source-agreements --accept-package-agreements; $env:Path = [Environment]::GetEnvironmentVariable("Path","Machine") + ";" + [Environment]::GetEnvironmentVariable("Path","User") }; git clone https://github.com/tmk69545-gif/open-amika-in-rust.git; cd open-amika-in-rust; .\Setup_OpenAmika.bat -Prebuilt -Auto
  ```

### Update an Existing Installation
- **Pre-compiled (Android / Desktop):** `git pull && ./setup.sh --prebuilt` *(Windows: `git pull && .\Setup_OpenAmika.bat -Prebuilt`)*
- **From Source:** `git pull && ./setup.sh --rebuild` *(Windows: `git pull && .\Setup_OpenAmika.bat -Rebuild`)*

> **Remote Android / Mobile Access (Running Server on PC/Mac):**
> Run OpenAmika on your Windows/Linux/Mac computer and use [Tailscale Serve](Tailscale_Serve_OpenAmika.bat) (`https://...ts.net`) or set `OPENAMIKA_ALLOWED_HOSTS`, then open the HTTPS URL in Chrome on Android for full voice + webcam access anywhere.

---

## 🆓 100% Free API & Voice Links

Open **`http://localhost:53000/setup`** inside OpenAmika to paste keys, enable 1-click Zero-GPU Instant Voice (`<0.2s`), or connect Kaggle/Colab GPU voice:

| Component | Free Provider / Option | Direct Signup / Download Link | Notes |
|---|---|---|---|
| **Brain (Fast Cloud)** | **Groq Cloud** | [console.groq.com/keys](https://console.groq.com/keys) · [Models](https://console.groq.com/docs/models) | Fastest free replies (~0.3s); supports Llama / GPT-OSS / Qwen |
| **Brain & Vision** | **Google AI Studio (Gemini)** | [aistudio.google.com/apikey](https://aistudio.google.com/apikey) | Free multimodal tier (~250–1,500 RPD depending on Flash model) |
| **Brain (`:free`)** | **OpenRouter Free Tier** | [openrouter.ai/keys](https://openrouter.ai/keys) · [Free Models](https://openrouter.ai/models?max_price=0) | Pick `:free` models with $0 credit |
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
