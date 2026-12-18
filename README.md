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

- **Low-Memory Unified Binary (`openamika`):** Single ~31 MiB RSS Rust process hosting Brain (`:5202`), Speech/UI (`:53000`), Embedder (`:8011`), Vision (`:8014`), and Messengers (`:5215`). Starts in ~1 second.
- **First-Time Free Setup Guide (`/guide`):** On very first launch, automatically opens an interactive setup screen with **100% free API provider links**, preset buttons, Colab GPU voice tester, Live2D check, and one-click activation.
- **Native Transparent Desktop Pet (`openamika-pet`):** Pure-Rust `tao` + `wry` (`--features pet-webview`) frameless transparent always-on-top Live2D pet across **Windows (WebView2)**, **macOS (WKWebView)**, and **Linux (WebKitGTK)** — zero background box, drag anywhere on Amika, scroll wheel to zoom around her feet, and hover dock (`Power`, `Mic`, `Camera`, `Full page`, `Close`).
- **Turn-Gated Webcam Eyes (`openamika-vision`):** Captures frames on-demand when Camera (`c`) is ON and you speak/type (`"mode": "turn"` + 10s scene diff cache) so free Vision quotas last all day.
- **Authentic GPU Voice for Free:** Uses `scripts/OpenAmika_Free_GPU_Voice.ipynb` on **Google Colab Free T4 GPU** so CPU-only laptops get instant `MekaHime_Amika` anime voice replies.

---

## Minimum & Recommended System Requirements

| Tier | CPU | RAM | GPU / VRAM | Disk Space | OS Support |
|---|---|---|---|---|---|
| **Minimum (Free Cloud Brain + Silent/Colab Voice)** | Dual-core x86_64 or ARM64 | **4 GB** (`openamika` binary uses ~31 MiB RSS) | **None required** | **~1.5 GB** (Rust binary + Live2D model) | Linux, Windows 10/11, macOS 12+, Android 9+ (Termux) |
| **Balanced (Cloud Brain + Local STT + Local Memory Embedder)** | Quad-core (i5 / Ryzen 5 / Apple M1+) | **8 GB** | None required (or Google Colab T4 free) | **~4.5 GB** (includes `bge-m3` + `SenseVoiceSmall`) | Linux, Windows 10/11, macOS 12+ |
| **Full Local GPU (Local Ollama 27B + Local GPT-SoVITS TTS + Vision)** | 6+ cores | **16–32 GB** | **32 GB VRAM** (e.g. RTX 5090; or ~6 GB VRAM for Semi-Local) | **~30–40 GB** | Linux, Windows 10/11, macOS Apple Silicon (unified memory) |

---

## Setup Requirements (Per Platform)

### Common Requirements (All Platforms)
- [Rust Toolchain (`rustup`)](https://rustup.rs) + `git` (for compiling from source)
- A modern browser (`Chromium` / `Chrome` / `Edge` / `Firefox` / `Safari`) for `/use` & `/guide`
- `ffmpeg` *(optional — recommended on Linux/macOS/Windows/Android for native V4L2/webcam frame fallback)*
- **At least 1 Free Brain Provider Key** *(see [100% Free Providers](#-100-free-api--voice-links) below — $0 required)*

### Platform-Specific Prerequisites
- **Linux (`Ubuntu 22.04–26.04`, `Debian`, `Arch`):**
  ```bash
  # Ubuntu / Debian build tools + WebKitGTK headers for transparent Desktop Pet (pet-webview):
  sudo apt update
  sudo apt install -y build-essential pkg-config libssl-dev ffmpeg libwebkit2gtk-4.1-dev libgtk-3-dev
  ```
  *(Without `libwebkit2gtk-4.1-dev`, `./setup.sh` still builds cleanly using Chromium/Firefox fallback, though native desktop transparency requires WebKitGTK.)*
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
- `./run.sh --pet` — Launch floating transparent Companion / Desktop Pet (`c` = Camera, `p` = Power, `m` = Mic)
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
| **Brain (`:free`)** | **OpenRouter Free Tier** | [openrouter.ai/keys](https://openrouter.ai/keys) · [Free Models](https://openrouter.ai/models?max_price=0) | Pick `:free` models with $0 credit |
| **Brain (100% Offline)** | **Ollama** | [ollama.com/download](https://ollama.com/download) · [Library](https://ollama.com/library) | `ollama pull qwen2.5:3b` (4–8 GB RAM) or `gemma3:27b` (32 GB VRAM) |
| **Authentic Amika Voice** | **Google Colab Free T4 GPU** | [colab.research.google.com](https://colab.research.google.com) | Upload [scripts/OpenAmika_Free_GPU_Voice.ipynb](scripts/OpenAmika_Free_GPU_Voice.ipynb), select T4 GPU, paste `trycloudflare.com` URL |
| **Ears (Mic / STT)** | Local SenseVoice / Hybrid ASR | Built into `:8012` | No extra account needed |

---

## Legacy Python Setup (Upstream Original OpenAmika)

<div align="center">

## Install her: 7 steps

**Before you start:** Windows 10 or 11 (on Linux? Jump to [Linux (Ubuntu and Arch)](#linux-ubuntu-and-arch)), an NVIDIA
graphics card (RTX 20-series or newer, 8 GB of video memory) and about 40 GB of free disk?

- **Yes** → STEP 1.
- **No** → talk to her in your browser instead: [mekahime.com/amika](https://www.mekahime.com/amika).

**Rather watch it?** The same 7 steps as a 3-minute video, with fixes and answers for when you get stuck:
[mekahime.com/openamikatutorial](https://www.mekahime.com/openamikatutorial).

### STEP 1 — Install Python 3.11 and Git

Takes about 5 minutes.

1. Click [python-3.11.9-amd64.exe](https://www.python.org/ftp/python/3.11.9/python-3.11.9-amd64.exe). Open it.
   Tick **Add python.exe to PATH** (bottom of the first window). Click **Install Now**.
2. Click [Git-2.56.0.4-64-bit.exe](https://github.com/git-for-windows/git/releases/download/v2.56.0.windows.4/Git-2.56.0.4-64-bit.exe).
   Open it. Click **Next** until it says **Install**, click **Install**, then **Finish**.

You see: "Setup was successful" (Python) and "Completing the Git Setup Wizard" (Git).

### STEP 2 — Open PowerShell in the folder where she will live

1. Press the **Windows key**, type `powershell`, press **Enter**. A normal window: not "Run as administrator".
2. Copy the line below. Click into the blue window. **Right-click** (that pastes). Press **Enter**.

```powershell
cd C:\
```

You see: `PS C:\>` and a blinking cursor.

Any drive works: `cd D:\` puts her on D:. Short paths work best. Not inside OneDrive.

### STEP 3 — Download OpenAmika

Paste each line, press **Enter**, wait for `PS ...>` to come back. Takes about a minute.

```powershell
git clone https://github.com/zeekk0/OpenAmika.git
```

```powershell
cd OpenAmika
```

You see: `PS C:\OpenAmika>`.

- If you see `'git' is not recognized` → close this window, do STEP 2 again (a new window finds Git), then this step.
- If you see `destination path 'OpenAmika' already exists` → she is downloaded already: paste `cd OpenAmika` and go on.

### STEP 4 — Run the setup

```powershell
powershell -ExecutionPolicy Bypass -File scripts\setup_windows.ps1
```

Takes 15 to 60 minutes: about 11 GB of downloads. Leave the window open.

First it asks for a Hugging Face token: press **Enter** to skip, or paste a free *Read* token from
[huggingface.co/settings/tokens](https://huggingface.co/settings/tokens) (it makes the downloads much faster).

You see at the end: `OpenAmika setup summary`, lines starting with `OK`, then `Done. Next:`.

- If you see `The argument 'scripts\setup_windows.ps1' to the -File parameter does not exist` → this window is not
  in her folder. Paste `cd C:\OpenAmika` (or the `cd` line her setup printed), press **Enter**, run the line again.
- If you see `Python 3.11 was not found` → STEP 1 again, with **Add python.exe to PATH** ticked. Then a new window
  (STEP 2), `cd C:\OpenAmika`, and this line again.
- If the download crawls (about 50 KB/s) → press **Ctrl+C**, run the line again and paste a Hugging Face token when
  it asks. It goes on where it stopped.
- If a line starts with `!!` → do what that line says, then run the line again. Finished parts are skipped.

### STEP 5 — Her voice and her model

```powershell
envs\brain\Scripts\python.exe scripts\setup_tts.py
```

Takes 10 to 30 minutes: about 5.5 GB of downloads. It shows her license, then asks: type `yes`, press **Enter**.

You see: `OK voice MekaHime_Amika` and `OK Live2D model Amika`, then `Done. Next:`.

- If you see `not downloaded: her license was not accepted` → run the line again and type `yes`.
- If you see `'envs\brain\Scripts\python.exe' is not recognized` → this window is not in her folder
  (`cd C:\OpenAmika`), or STEP 4 did not finish.

### STEP 6 — Start her

```powershell
.\Start_OpenAmika.bat
```

Next time, just double-click `Start_OpenAmika.bat` in `C:\OpenAmika`.

Takes 1 to 3 minutes (the first start is the slowest).

You see: a window called **OpenAmika** with green rows. Your browser opens her page (http://localhost:53000) and her
first-run window asks your name and your city.

- If her window says `moved to … in settings.json (chat_port)` → Windows had reserved port 53000, so she took the
  next free one. Open the address at the top of her window.
- If her window stops on an error → it stays open and names its log (`logs\launcher.log`). Bring that file to the
  [Discord](https://discord.gg/mekahime).

### STEP 7 — Paste your OpenRouter key in her first-run window

1. On [openrouter.ai](https://openrouter.ai): sign in, open **Credits**, add a few dollars. OpenRouter is prepaid:
   a key alone is not enough.
2. Open **Keys** → **Create Key**. Copy the key (it starts with `sk-or-v1-`).
3. In her first-run window, at her brain: click **OpenRouter**, paste the key, click **Save key**.

You see: a green `✓ Key saved … · $5.00 of credit left`. Click **Next**. Click her page once (so the browser lets
her speak), press the power button, and talk.

- If you see `no credits` → add credits on openrouter.ai, then click **Save key** again.
- If a reply fails → the chat shows OpenRouter's own reason. A model that is gone: Setup → Brain →
  **Switch back to the OpenRouter preset**.

> **Downloaded the ZIP instead of `git clone`?** Unzip it. Open the inner folder (the one with `Start_OpenAmika.bat`
> in it). Right-click an empty spot → **Open in Terminal**. Then do STEP 4 to STEP 7.
> (Windows 10: click the folder's address bar, type `powershell`, press **Enter**.)

*STEP 1 to STEP 6 follow the step-by-step guide that **metro01** wrote for the MekaHime Discord's help desk.
Thank you, metro01!*

## Linux (Ubuntu and Arch)

**Before you start:** x86_64 Linux (glibc 2.28+), an NVIDIA graphics card (RTX 20-series or newer, 8 GB+ VRAM) with a
recent proprietary driver (`nvidia-smi` works; OpenAmika installs CUDA 12.8 PyTorch builds, or pass `--cpu` to both
setups without an NVIDIA card), and about 40 GB of free disk.

[linux-check](.github/workflows/linux-check.yml) installs and runs her on a fresh Ubuntu 24.04, a fresh Ubuntu 26.04
and a fresh Arch Linux, each in a container on GitHub's machines, which have no GPU: both setups with `--cpu`, a start,
her brain, ears, memory and messengers answering, a save of Text her from the Setup page (without a bot token), her
pages, a stop, a closed terminal and an update. A job of its own installs her [desktop pet](#desktop-pet-mode) the
way its button does and opens her window on a virtual screen on Ubuntu 24.04 and on Ubuntu 26.04 (no real desktop,
no Wayland, no microphone). It runs every week and after each change to her setup; the linux-check badge at the top
shows its last run. Her voice server is installed there without her voice (a person accepts its license), and her
CUDA builds have not been tested on Linux yet.

> **Windows-only: `Tailscale_Serve_OpenAmika.bat` and the smart home's `IoT\Setup_IoT_admin.bat`.** For your phone
> on Linux, run `tailscale serve --bg --https=8447 http://127.0.0.1:53000` yourself (what the .bat does).

**1. Install Git and Python 3.11** (3.12 works too; 3.13+ does not, because her voice server pins `numpy 1.26.4`):

- **Ubuntu 24.04**: `sudo apt install git python3.12 python3.12-venv` (Ubuntu/Debian with 3.11: `sudo apt install git python3.11 python3.11-venv`), or install Python 3.11 on any distro with [`uv`](https://docs.astral.sh/uv/): `uv python install 3.11`.
- **Ubuntu 26.04**: its own `python3` is newer than 3.12 and apt has no `python3.11` or `python3.12`, so install Python 3.11 with [`uv`](https://docs.astral.sh/uv/), from uv's own installer: `sudo apt install git curl`, then `curl -LsSf https://astral.sh/uv/install.sh | sh` (it puts `uv` in `~/.local/bin`), then `~/.local/bin/uv python install 3.11`. The setup finds it there, also in the terminal that ran the installer, which has no `uv` on its PATH until you open a new one.
- **Arch Linux**: Arch's system `python` is 3.13+, so install Python 3.11 with `uv`: `sudo pacman -S git uv` then `uv python install 3.11`.

**2. Clone and run both setups:**

```bash
git clone https://github.com/zeekk0/OpenAmika.git
cd OpenAmika
./scripts/setup_linux.sh                     # add --cpu without an NVIDIA GPU
envs/brain/bin/python scripts/setup_tts.py   # her voice, Live2D model and paper doll (type yes for her license; add --cpu without an NVIDIA GPU)
```

`scripts/setup_linux.sh` finds Python 3.11 or 3.12 (including `uv`-installed builds, also from a `uv` in `~/.local/bin`
that is not on your PATH yet) and runs `scripts/setup_core.py`.
It asks for the same optional Hugging Face Read token (Enter to skip) and prints the same `OK` summary; together, both
setups download about 16 GB (~11 GB core + ~5.5 GB voice and models).

**3. Start, stop and check:**

```bash
./start_openamika.sh                         # starts her; opens http://localhost:53000 (then STEP 7 for your OpenRouter key)
./start_openamika_pet.sh                     # starts her in Desktop pet mode (launch.py --pet; see Desktop pet mode below)
./stop_openamika.sh                          # stops this folder's running instance
envs/brain/bin/python launch.py --check      # checks everything without starting
```

For [Desktop pet mode](#desktop-pet-mode) on Linux, choose **Desktop pet** on the Use page (**Install and open**
installs Qt6 WebEngine from `brain/requirements-pet.txt` into `envs/brain`), or run
`envs/brain/bin/python -m pip install -r brain/requirements-pet.txt` once before `./start_openamika_pet.sh`.

To update her later: [Updating her](#updating-her-keeps-her-memory).

## Updating her (keeps her memory)

Her memory is in `memory_f` and `brain\memories`. Back them up before anything.

**I used git clone**

1. **STEP 1 — Stop her.** Double-click `Stop_OpenAmika.bat` (Linux: `./stop_openamika.sh`).
2. **STEP 2 — Double-click `Update_OpenAmika.bat`** in her folder (Linux: `./update_openamika.sh`). It saves her
   memory and your settings to `backups\update-<date>.zip`, downloads the update and installs what changed. Type `yes`
   if her license is asked.

You see: `Updated. Start her: double-click Start_OpenAmika.bat` (Linux: `Updated. Start her with ./start_openamika.sh`).

- If you see `She is running` (Linux: `OpenAmika is running from this folder`) → STEP 1 first.
- If it lists files "with your own changes" (Linux: `The update changed these files too. Keeping your versions:`) → your version is kept. Her memory is safe.

**No `Update_OpenAmika.bat` in her folder?** You installed her before v1.1.0 (9 November 2026). Do STEP 2 this
way, one time. Open her folder, right-click an empty spot → **Open in Terminal** (Windows 10: click the folder's
address bar, type `powershell`, press **Enter**). Paste each line and press **Enter**:

```powershell
git fetch origin
```

```powershell
git show origin/main:scripts/update_openamika.ps1 > scripts\update_once.ps1
```

```powershell
powershell -ExecutionPolicy Bypass -File scripts\update_once.ps1
```

It is the same update, with the same backup. After it, `Update_OpenAmika.bat` is in her folder.

**I downloaded the ZIP**

1. **STEP 1 — Stop her.** Double-click `Stop_OpenAmika.bat`.
2. **STEP 2 — Download and unzip the new ZIP** next to the old folder.
3. **STEP 3 — Copy these from the old folder into the new one** (the ones you have): `memory_f`, `brain\memories`,
   `settings.json`, `brain\.env`, `config\seed.json`, `config\ollama.json`, `config\voice_map.json`,
   `config\tools.json`, `config\messengers.json`.
4. **STEP 4 — Run the setup in the new folder**: STEP 4 and STEP 5 of the install, from the new folder. It is
   faster the second time.
5. **STEP 5 — Start her** from the new folder. She may ask your name and city again; her memories are all there.
   Delete the old folder once she remembers you.

**What changes when you update.** Her pages answer at `localhost` and `127.0.0.1` on this PC, and over Tailscale
through Tailscale Serve with https, the way `Tailscale_Serve_OpenAmika.bat` sets it up (a `tailscale serve --http`
mapping is not answered). A reverse proxy of your own, or any other name, needs that name in
`OPENAMIKA_ALLOWED_HOSTS` ([speech/README.md](speech/README.md) says how). A script of your own that posts to her
Discord and Telegram service (port 5215) sends the header `X-Build-F-Action: messengers` and a JSON body, or it gets
`403` or `415` ([docs/MESSENGERS.md](docs/MESSENGERS.md)). The Tools page shows her helpers' keys as
`__OPENAMIKA_KEEP_SECRET__` (a save keeps them), and the diagnose zip leaves out what she heard and said. For
Discord, the update installs discord.py; with two or more accounts on her allow list, type your own at Setup → Text
her → **Your own Discord user id**, or she cannot tell which of them is you. Listening in server channels, joining in
and channels open to everyone are new there and off until you switch them on ([docs/MESSENGERS.md](docs/MESSENGERS.md)).
Setup → You & Amika → "Skip what she just said" is new and on; off, she leaves out only her quick line said again
word for word, as before.

## About her

Amika is a Live2D anime girl who talks with you by voice and text in real time, remembers you, and lives with you
in your city. She runs on your own PC, with OpenRouter or fully local with Ollama. A hosted version runs at
[mekahime.com/amika](https://www.mekahime.com/amika).

> 💖 If Amika makes your day better, give us a ⭐ on [GitHub](https://github.com/zeekk0/OpenAmika) — it helps more
> people find her! · Support the project: https://www.mekahime.com/donate

## What you need

- Windows 10 or 11, or Linux (Ubuntu / Arch), and an NVIDIA graphics card, RTX 20-series or newer, with a recent driver
  (CUDA 12.8). Video memory (VRAM) is what counts, not your PC's RAM:

  | how she runs | her own parts | her language model | for example |
  |---|---|---|---|
  | **Semi-Local** (recommended) | about **5.5 GB** of video memory: her ears, memory and voice. An 8 GB card | on OpenRouter: none on your card | an RTX 3060 laptop runs her: her voice comes a few seconds after the text, and a user's bill read "only 2 cents so far" |
  | + her camera eyes | about 4.3 GB more: a 16 GB card | | |
  | **Fully Local** (Ollama) | 5.5 GB (about 10 GB with her eyes) | the rest: about 19 GB more for a 27B model | one 32 GB card (RTX 5090), or Ollama on a second PC |

- Python 3.11 (3.12 works too; 3.13 and newer do not, because her voice server needs numpy 1.26.4, which has no
  wheels for them) and Git: STEP 1 on Windows, or [Linux (Ubuntu and Arch)](#linux-ubuntu-and-arch).
- About 40 GB of free disk: a full setup takes about 37 GB (about 28 GB without her camera eyes), and
  `pip cache purge` gives back about 6 GB of it afterwards. It downloads about 16 GB and takes 30 to 60 minutes.
- An [OpenRouter](https://openrouter.ai) key with a few dollars of credit for her language model, or
  [Ollama](https://ollama.com) with a model of 27B or more and a graphics card big enough for it (see
  [Which language model?](#which-language-model)).

## Which language model?

Her ears, voice, memory and eyes always run on your PC. Her language model, the part that thinks and writes her
replies, runs one of two ways:

- **Semi-Local (recommended)**: through [OpenRouter](https://openrouter.ai) on your own key. In almost all cases
  this is the better choice: she uses the models she was tested with, answers fast, and it only costs a few dollars
  a month (about $1.50 if you talk 30 turns a day, about $5 at 100 turns a day).
- **Fully Local**: on your PC with [Ollama](https://ollama.com). Use a model of **27B parameters or more**; **70B or
  more** gives the full, reliable experience. Models smaller than 27B may be really bad: she loses her character,
  forgets what you told her and breaks her reply format (her first-run window and Setup → Brain warn you). A local
  model is also slower: all her thinking takes turns on it, so after you interrupt her, or while she saves a memory
  or reflects, a reply can take 5–50 s.

> **What OpenRouter is, and what it costs.** OpenRouter is one account for many AI models: with your key, she sends
> her thinking to the models she was tested with, and OpenRouter charges their prices. It is **prepaid**: add a few
> dollars of credit first. A key on an account with no credits makes every reply fail (her chat then says so). One
> exchange costs about **$0.002** (MekaHime's own ledger: $0.00165 a turn on the default models): 30 a day is about
> $1.50 a month, an hour of talking every day about $5. **A long day can reach 50 cents**: an hour of voice chat is
> about 100 turns, every turn sends her whole character and the memories it needs again (about 8,000 tokens), she
> reflects and writes memories between turns, and a helper (Hermes, nanoMuse) runs its own model on the same key.
> Your own figure is on the Use page, in the *Session cost* tile.

A local model needs its own video memory on top of the ~5.5 GB her ears, memory and voice use (~10 GB with her
eyes): about 19 GB for a 27B model such as `gemma3:27b`, 24 GB for a 32B one such as `qwen3:32b`, and 50 GB for a
70B one such as `qwen2.5:72b`. So one 32 GB card (RTX 5090) holds a 27B model next to all of her (a 32B one only with
her eyes off); a 24 GB card does not (a user's way to fit one after all: [docs/LOCAL_24GB.md](docs/LOCAL_24GB.md)).
A 70B model fits next to her only on a 72–96 GB workstation card. Otherwise run
Ollama on a second PC (the Setup page takes its address), or stay Semi-Local. Whichever model you run, pick one that
supports Chinese, since her prompts are written in it (`llama3.3:70b`, for one, does not). How to switch:
[Optional add-ons](#optional-add-ons).

**Local models tried with her** (Ollama sizes as ollama.com lists them; "loaded" is with her 16k context):

| model | Ollama | download | video memory, loaded | how it went |
|---|---|---|---|---|
| Gemma 4 26B MoE (26B, about 4B active per token) | `gemma4:26b` | 16–19 GB | about 21 GB | holds her character; the one model under 27B that does. A mixture of experts: a user ran it with 6–10 GB of video memory and the rest on the CPU |
| Qwen 2.5 72B | `qwen2.5:72b` | 47 GB | about 50 GB | the full experience: a 72–96 GB card, or a second PC |
| GLM 5 (744B, 40B active) | none as a local model (Ollama retired `glm-5` on 2026-07-15; its GLM 5.x tags are cloud ones) | – | about 450 GB at 4-bit: a multi-GPU server | her default deep model on OpenRouter, where it costs a few dollars a month |

## What she can see and control

| what | what she does with it | the switch |
|---|---|---|
| Your microphone | hears you while her power is on; speech recognition runs on your PC | power and mic buttons on the Use page |
| Your webcam (her eyes) | sees you only while you turn the camera on; a small model on your PC describes the picture, and only that description reaches her language model | the camera button on the Use page; `"vision": {"enabled": false}` in `settings.json` removes her eyes |
| Your screen and your PC (browser, files, email drafts) | only through a helper, Hermes Agent or nanoMuse, when you ask her for an errand; risky steps wait for your OK | Tools page: the helper's switch (off until you set one up) |
| Your smart home (Zigbee plugs) | switches only plugs you paired, only after you accepted the IoT safety statement | Tools page: the IoT switch; `IoT\Setup_IoT_admin.bat` is optional, only for this |
| Discord and Telegram | text only, through your own bot; only the user ids you allow reach her, unless you open a Discord channel to everyone in it (off until you do) | Setup → Text her |

Semi-Local, the text of what you say, her memories that the turn needs and her camera's description go to OpenRouter;
your voice and the camera pictures stay on your PC. Fully Local, without a helper and without a Discord or Telegram
bot, nothing leaves your PC.
Whether OpenRouter's providers may keep that text or train on it is set in your OpenRouter account's
[privacy settings](https://openrouter.ai/settings/privacy). Each of her models uses one fixed provider: if your settings
rule it out, that model's replies fail until you pick another model on Setup → Brain.

With a Discord or Telegram bot, what people write to her and what she answers pass through that messenger, and each
message she answers goes to her language model like your own words, on Discord with its writer's display name and
handle (except a DM she takes for yours, and your own messages in a channel open to everyone). She can also listen in
Discord server channels: the last lines of a channel (8 by default, with names and handles) go with her next answer
there. With **Join in without being asked** on and her own model on a cloud provider, the
channel's last few lines, names and handles included, go to that provider with every question it is asked. In a
channel you open to everyone, anyone there can talk to her and every answer is paid from your model account; before
an answer is posted, it and the message it replies to go to what checks her answers (her own model by default). Such
a turn gets none of your talks with her, her memories of you, your name, your city, her clock or her helpers; nothing
said there is kept in her memory unless you switch that on for the channel, and an answer with an entry of your
**Never say there** list is not posted. She can still be talked into saying something you would not: read
[Before a channel is open to everyone](docs/MESSENGERS.md#before-a-public-place-is-switched-on) first.

To start her memory over later: Setup page → Danger zone → **Wipe memory**. She forgets every conversation and fact,
and a backup stays in `memory_f\backups\`. If she is still talking, it waits a few seconds, then offers **Force
wipe** (she stops what she is doing). From a script: `envs\brain\Scripts\python.exe launch.py --wipe-memory`
(Linux: `envs/brain/bin/python launch.py --wipe-memory`; `--force` to stop her first; it also works while she is not
running).

## Talk to her

Double-click `Start_OpenAmika.bat` in the OpenAmika folder (in PowerShell: `.\Start_OpenAmika.bat`; on Linux:
`./start_openamika.sh`). One console
starts all of her, and your browser opens **http://localhost:53000** when she is ready (if Windows reserved that
port, she moves to the next free one and her console shows the address): about a minute, a few more the very first
time. On your first visit she introduces herself and asks your name, your city and, if `brain\.env` has none yet,
your OpenRouter key. Then press the power button and talk, or type. Click the page once so the browser lets her
speak. When you go quiet she may say something, counted from the moment her voice stops; Setup → You & Amika →
"When you go quiet" sets it to Normal, Rare or Off. When what she would say only repeats what she just said, she
leaves it out and stays quiet until you speak again (Setup → You & Amika → "Skip what she just said", on by default).

The light at the top right of every page is her health: green means everything works; click it to see what is not.
Double-click `Stop_OpenAmika.bat` (Linux: `./stop_openamika.sh`, or press Ctrl+C in her console) to stop her. To check
everything without starting anything, run `envs\brain\Scripts\python.exe launch.py --check` (Linux:
`envs/brain/bin/python launch.py --check`): it ends with `result: ready`, or names what to fix.

To update her: [Updating her](#updating-her-keeps-her-memory).

## If something goes wrong

| what you see | what to do |
|---|---|
| `The argument 'scripts\setup_windows.ps1' to the -File parameter does not exist` | Your window is not in her folder: `cd C:\OpenAmika` (a ZIP: the inner `OpenAmika-main` folder), then the line again. |
| `Python 3.11 was not found` | Windows: install Python 3.11 (tick "Add python.exe to PATH"; 3.12 works too), open a new PowerShell window and run the setup again. Ubuntu 24.04: `sudo apt install git python3.12 python3.12-venv`; Ubuntu/Debian with 3.11: `sudo apt install git python3.11 python3.11-venv`; Arch (or any distro with `uv`): `uv python install 3.11`. |
| The downloads crawl (about 50 KB/s) | Hugging Face throttles downloads without a token. Ctrl+C, run the setup again, paste a free Read token from [huggingface.co/settings/tokens](https://huggingface.co/settings/tokens) when it asks: it continues where it stopped. |
| `!! voice MekaHime_Amika  not downloaded: her license was not accepted` | Run `envs\brain\Scripts\python.exe scripts\setup_tts.py` (Linux: `envs/brain/bin/python scripts/setup_tts.py`) again and type `yes`. |
| `!! voice MekaHime_Amika  Hugging Face refused the download (HTTP 401)` | Her files are not public yet, or your `HF_TOKEN` is wrong. Set a read token from [huggingface.co/settings/tokens](https://huggingface.co/settings/tokens) in the same window (`$env:HF_TOKEN = "hf_..."`; Linux: `export HF_TOKEN="hf_..."`) and run the command again. |
| `download failed after 4 tries` or `Check the internet connection` | Run the same command again: it continues where it stopped. If huggingface.co cannot be reached from your network, set `$env:HF_ENDPOINT` (Linux: `export HF_ENDPOINT=...`) to a Hugging Face mirror first; every file is still checked against the SHA-256 OpenAmika pins for it (a model you choose yourself in `settings.json` is the exception: it is not pinned). |
| `does not see the GPU (CUDA)` | Update your NVIDIA driver (CUDA 12.8) and run the setup again. Without an NVIDIA card: `powershell -ExecutionPolicy Bypass -File scripts\setup_windows.ps1 --cpu` (Linux: `./scripts/setup_linux.sh --cpu`). |
| `The filename or extension is too long` | The folder's path is too long for Windows: move OpenAmika to a short folder such as `C:\OpenAmika` and run the setup there. |
| `settings.json not found` | Run `powershell -ExecutionPolicy Bypass -File scripts\setup_windows.ps1` (Linux: `./scripts/setup_linux.sh`) first. |
| `No Live2D model yet` on the stage, or `!! Live2D model` / `!! her voice` in `launch.py --check` | Run `envs\brain\Scripts\python.exe scripts\setup_tts.py` (Linux: `envs/brain/bin/python scripts/setup_tts.py`). |
| `no OpenRouter key yet` (`launch.py --check`, the setup summary) | Paste your key in the first-run window, or on Setup → Brain. |
| Her console says `moved to … in settings.json`, or `[Errno 13] … 53000` | Windows reserved that port (Hyper-V, WSL2, Docker Desktop). She moves to the next free port by herself: open the address at the top of her console. |
| `!! TTS (voice)  port 8002 answers but has no voice MekaHime_Amika` | Another voice server uses her port (OpenSakura's uses 8002 too). Stop it, or give her another port: change `8002` in `tts_url` and in `services.tts` (`--port`, `health`) in `settings.json`. |
| Every reply fails | The chat shows the provider's reason: `no credits` (OpenRouter is prepaid: add a few dollars at [openrouter.ai/settings/credits](https://openrouter.ai/settings/credits)), a model OpenRouter no longer offers (Setup → Brain → "Switch back to the OpenRouter preset"), a wrong key (paste a new one on Setup → Brain: it works at once, no restart). |
| She answers in text but you hear nothing | Give her voice about 20 seconds after a start, then click the page once. The health light must show TTS green. |
| Her voice spells a word in CAPITALS letter by letter | Fixed: she lower-cases shouting before she speaks. An acronym she should spell goes into `"tts_keep_caps"` in `config/word_replace.json`. |
| Her voice stutters or is very slow | Close other programs that use the graphics card, or turn her eyes off: `"vision": {"enabled": false}` in `settings.json`. |
| On Ollama she is out of character, forgets things, or her replies come out broken | The model is too small. Use one of 27B or more (70B or more for the full experience), or go back to OpenRouter: Setup → Brain → OpenRouter → "Switch back to the OpenRouter preset". |
| On Ollama she answers very slowly | If `ollama ps` shows a CPU/GPU split instead of `100% GPU`, the model does not fit in your video memory next to her. With `100% GPU`, slow replies after you interrupt her, or while she saves a memory or reflects, are normal for a local model. See [Which language model?](#which-language-model). |
| Her console closes before you can read it | It stays open now after an error and names `logs\launcher.log`. |
| `Amika is busy` when you wipe her memory or reset everything | It waits a few seconds for her to finish; if she is still busy, press **Force wipe (she stops what she is doing)**. The backup is kept either way. |
| `Model selection is busy` on the Setup page | Press **Unlock** next to the message: she stops what she is doing, and the switch goes through. |
| The console's brain row (or the Setup page's `brain start`) is red | The row says why: the port is taken, the environment is broken, the model does not fit, or the key is missing. |
| A helper's card on the Tools page is red, or she says she cannot reach Hermes or nanoMuse | Run `envs\brain\Scripts\python.exe launch.py --check` (Linux: `envs/brain/bin/python launch.py --check`) and look at its `agent` and `hermes key` lines; every message and its fix is in [docs/TOOLS.md](docs/TOOLS.md#when-it-does-not-work). |
| On Discord she takes you for a guest, or Setup → Text her says `She cannot tell which listed account is you` | Type your id into **Your own Discord user id** (Discord: Settings → Advanced → Developer Mode, then right-click your name → Copy User ID) and press **Save & connect**. |
| Setup → Text her says `discord.py is missing: stop OpenAmika and run Update_OpenAmika.bat.` (Linux: `… run ./update_openamika.sh.`) | Do that. Or, with her stopped: `envs\speech\Scripts\python.exe -m pip install -r messengers\requirements.txt` (Linux: `envs/speech/bin/python -m pip install -r messengers/requirements.txt`). |
| `Discord has not granted the Message Content Intent, so she hears @mentions only.` | Discord Developer Portal → your application → Bot → Privileged Gateway Intents → Message Content Intent → Save Changes, then press **Reconnect** on the card. |
| A channel open to everyone shows `Closed: …` or `Switched itself off: …` | `Closed` says what is missing (your user id, her brain, what checks her answers): fix it and the channel opens. `Switched itself off`: read `logs\messengers.log`, then press **Switch back on** next to it. More in [docs/MESSENGERS.md](docs/MESSENGERS.md#if-something-goes-wrong). |

Every part writes a log in `logs\`. For anything else, run `envs\brain\Scripts\python.exe launch.py --diagnose` (Linux:
`envs/brain/bin/python launch.py --diagnose`): it
writes one zip in `logs\` (the startup checks, the end of each log, your settings without keys, versions, free disk and
GPU memory). Attach it when you ask on [Discord](https://discord.gg/mekahime) or open an
[issue](https://github.com/zeekk0/OpenAmika/issues). The zip leaves out what she heard, what she said, what people
wrote her and who they are on Discord or Telegram, and your never-say entries of four characters or more, but a log can
still hold personal details (names, places, folders): read it before you post it publicly, or send it privately.
Using an AI coding agent? Point it at [README_IF_YOU_ARE_AI_AGENT.md](README_IF_YOU_ARE_AI_AGENT.md).

## Optional add-ons

- **Fully Local**: install [Ollama](https://ollama.com), run `ollama pull gemma3:27b` (17 GB; or another model of
  27B or more, see [Which language model?](#which-language-model)), then on the Setup page choose Brain → Ollama →
  Detect models → Use this model. No key needed. For Ollama on another PC, type its address there before Detect models.
- **Another model server**: vLLM, llama.cpp's server, LM Studio or a hosted API, anything OpenAI-compatible. It is
  the way to models Ollama does not load, such as NVIDIA's NVFP4 builds on vLLM. On the Setup page choose Brain →
  OpenAI-compatible, type its address (and its key, if it asks for one) → Detect models → Use this model. Plain
  `http` is for a server on your PC or your own network; anything else must be `https`. The same size advice
  applies. Her cost tile counts a hosted API's charge only when the API reports it with each answer (xAI does);
  any other hosted API's calls show as zero there, and its bill is on its own account.
- **Her helpers**: Hermes Agent or nanoMuse run errands for her, and her desk view shows what they do
  ([below](#her-helpers-hermes-and-nanomuse)). Any other MCP server works too, on the Tools page
  ([docs/TOOLS.md](docs/TOOLS.md)).
- **Smart home** (optional: nothing else needs it): Zigbee plugs she can switch ([IoT/README.md](IoT/README.md)).
  `IoT\Setup_IoT_admin.bat` installs what it needs as administrator; skip it if you have no Zigbee plugs. It stays
  off until you read and accept the IoT safety statement ([docs/IOT_DISCLAIMER.md](docs/IOT_DISCLAIMER.md)) on the
  Tools page. She runs on language models and can make mistakes: never connect heaters, locks, valves or anything
  that could cause harm.
- **Text her** on Discord or Telegram ([docs/MESSENGERS.md](docs/MESSENGERS.md)), set on Setup → Text her. Her bot
  lives on your own Discord server: the bot must share a server with you before a DM works. On Discord she can also
  listen in server channels, join in by herself, and answer everyone in a channel you open to everyone; all of it is
  off until you switch it on there. Discord needs discord.py: the setup installs it, and `Update_OpenAmika.bat`
  (Linux: `./update_openamika.sh`) installs it again when it is missing. On Telegram she takes every id on the list for you, so list only yourself.
- **Your phone**: `Tailscale_Serve_OpenAmika.bat` makes her reachable on your own devices over
  [Tailscale](https://tailscale.com) (Tailscale Serve over https; a mapping of your own over plain http is not
  answered, and Tailscale Funnel stays off for her port, see [speech/README.md](speech/README.md)). From a device
  there, her helpers cannot be set up, tested or started (do that on this PC); everything else her pages offer can be
  done from it, including accepting the smart-home safety statement and approving a helper's request, either of
  which can start a helper already set up on this PC.
- **Desktop pet** (Windows and Linux): she stands on your desktop by herself, always on top of your other windows (on
  Sway or Hyprland, with a window rule: [On Linux](#desktop-pet-mode) below). Press **Desktop pet** on the Use page
  ([below](#desktop-pet-mode)).

## Desktop pet mode

She can also stand on your desktop by herself: a see-through window with only her in it, on top of your other
programs, with her voice, lip-sync and expressions as on the Use page. Works on Windows (Microsoft Edge WebView2) and
Linux (Qt6 WebEngine via `brain/requirements-pet.txt`, in a graphical X11 or Wayland session: **On Linux** below).

**From the Use page (the easy way):** open the expand menu at the top-right of her stage and choose **Desktop pet**.

1. The first time, the page asks for one install (`brain/requirements-pet.txt`): on Windows pywebview, a few
   megabytes; on Linux pywebview and Qt6 WebEngine, a one-time download of about 220 MB from PyPI that can take
   several minutes (the button counts the megabytes, and reloading the page meanwhile does not stop it). Press
   **Install and open**.
2. Her window opens on your desktop and the conversation goes with her: if she was on, she is on there; if your
   microphone was on, it is on there.
3. The page now says *Amika is on your desktop*. Press **Bring her back here** and she is on the page again.

The button shows only in a browser on the PC that runs her (her window opens on that PC's desktop), so not on your
phone.

If **Voice output** is off, she asks before moving: **Enable and move** turns spoken replies on for the pet;
**Cancel** leaves the browser session untouched. A failed move keeps the previous voice setting. After a successful
move, spoken replies stay enabled when you bring her back to the browser.

The microphone and audio output selected in the web page carry over to her desktop window. Hover the microphone
for its input name, or power for the output name. A selected device that the page cannot find (unplugged, or the
browser has not been allowed to read device names yet) moves as System default, and the page tells you; the
selection itself stays saved. If her desktop window cannot find a named device, or finds it twice, the move fails
and the browser session is restored. System default stays System default. The webcam switches off after a
successful move; bring her back and enable it again when you want to use it. Pet controls keep their softer styling.

**Straight to the desktop:** double-click `Start_OpenAmika_Pet.bat` instead of `Start_OpenAmika.bat` on Windows, or run
`./start_openamika_pet.sh` on Linux (both run `launch.py --pet`): when she is ready, her window opens instead of the
browser page. This way does not install anything by itself. Without the install the page opens in your browser as
usual, and its **Desktop pet** button does the install; or do it by hand, once:

```powershell
envs\brain\Scripts\python.exe -m pip install -r brain\requirements-pet.txt   # Windows
```

```bash
envs/brain/bin/python -m pip install -r brain/requirements-pet.txt           # Linux
```

Hover over her for a small bar: power, microphone, the full page, close. Click the microphone and talk as usual.
Drag her to move the window; the mouse wheel over her makes her bigger or smaller; she comes back where you left
her (on Sway or Hyprland, where the compositor places her: **On Linux** below). Closing her window does not stop her:
the **Desktop pet** button (or
`envs\brain\Scripts\python.exe pet.py`, Linux: `envs/brain/bin/python pet.py`) opens it again; `Stop_OpenAmika.bat`
(Linux: `./stop_openamika.sh`) stops everything.

- One conversation at a time: while she is on your desktop, the page waits for her. **Bring her back here** on the
  page, or the full-page button on her window, moves her back.
- Her desktop window has no text box: talk to her, or bring her back to the page to type.
- Meet her on the full page first: the first-run wizard, the camera, the background photo and her helpers' paper
  doll are there.
- The see-through corners of her window still take your clicks: keep it snug around her.

**On Linux:**

- Qt6 WebEngine's wheels need glibc 2.34 or newer (Ubuntu 22.04 or later, Debian 12, a current Arch Linux; 2.39 on
  aarch64): on an older system **Install and open** says so instead of installing. On X11, or under XWayland, Qt 6
  also needs the `xcb-cursor` library: `sudo apt install libxcb-cursor0` (Arch: `sudo pacman -S xcb-util-cursor`).
  When her window does not open, `logs/pet.log` names what was missing.
- Chromium's sandbox keeps her page in two layers: a seccomp filter, and namespaces of its own. Once her page is
  up, `logs/pet.log` says which of them her window has. On Ubuntu 23.10 and later (24.04 LTS and 26.04 LTS too) a
  program may make those namespaces only under an AppArmor profile of its own, and the Qt WebEngine that pip
  installs has none: her window then keeps the seccomp filter without the namespace layer. To give it both, install
  the profiles for her window once, from this folder, and open her window again:

  ```bash
  envs/brain/bin/python pet.py --apparmor-profile | sudo tee /etc/apparmor.d/openamika-pet
  sudo apparmor_parser -r /etc/apparmor.d/openamika-pet
  ```

  Her window then has both layers, on Ubuntu 26.04 too, and `logs/pet.log` says which it has. The profiles name
  this folder's `scripts/pet_apparmor.sh`, which `pet.py` runs itself through when it starts, and the Qt WebEngine
  in its `envs/brain`: run both lines again after you move the folder or make `envs/brain` anew. Both files belong
  to your user, so any of your programs can run through them and make user namespaces: for your user, Ubuntu's
  restriction no longer holds. To take the profiles away again:
  `sudo apparmor_parser -R /etc/apparmor.d/openamika-pet && sudo rm /etc/apparmor.d/openamika-pet`. Should Chromium
  stop her window at its start because it finds no sandbox it can use, the **Desktop pet** button and
  `./start_openamika_pet.sh` start her once more without it, and `logs/pet.log` says that too.
- On X11 her see-through window needs a compositor; GNOME, KDE Plasma, Xfce and Cinnamon run one by default. Without
  one she shows in a black box, and `logs/pet.log` says so.
- On GNOME's and KDE Plasma's Wayland session (Ubuntu's and Fedora's default), an app may not place its own window or
  keep it above the others, so her window runs through XWayland there, where it does both as on X11 (`logs/pet.log`
  says so; with fractional scaling an XWayland window can look a little soft). To keep it native, start her with
  `QT_QPA_PLATFORM=wayland ./start_openamika_pet.sh` (or `QT_QPA_PLATFORM=wayland ./start_openamika.sh` for the
  **Desktop pet** button): then she opens where the desktop puts her and is not kept on top unless you ask its window
  menu (GNOME: Alt+Space → Always on Top; KDE Plasma: Alt+F3 → More Actions → Keep Above Others). Dragging her
  moves her either way: her window asks the desktop to move it.
- On Hyprland or Sway, the compositor's rules decide floating and pinning: add a window rule matching the title
  `OpenAmika` to keep her floating and pinned across workspaces.

## Her helpers: Hermes and nanoMuse

She can hand errands to a helper program on your PC, [Hermes Agent](https://hermes-agent.nousresearch.com) or
[nanoMuse](https://github.com/nano-muse/nanoMuse): it searches the web, uses a browser and works with files. She
decides whether to help, gives the helper the task after she has answered you, relays its questions, and tells you
the result in her own words. While a helper is switched on, **her desk view (what she does right now)** sits at the
bottom right of her stage: MekaHime's little folded-paper doll acts out the helper's side, so you can see what is
being done for you. Each helper runs its own model on OpenRouter, and the key she uses works for it.

**Hermes Agent**: install it from a PowerShell window. This form of its installer asks no questions; the lines
after it do the setup OpenAmika needs:

```powershell
& ([scriptblock]::Create((irm https://hermes-agent.nousresearch.com/install.ps1))) -NonInteractive
```

Then, in a new PowerShell window:

```powershell
hermes model                                    # choose OpenRouter, paste your key, then "Enter custom model name": z-ai/glm-5
$key = [guid]::NewGuid().ToString('N')          # a random key for its API server
hermes config set API_SERVER_ENABLED true
hermes config set API_SERVER_KEY $key
hermes gateway stop                             # a Hermes already running reads the key only when it starts again
```

**nanoMuse**: clone it into the `Nanomuse` folder, give it a `config.toml` and put your key in its own vault; the
commands and the file are in [docs/TOOLS.md](docs/TOOLS.md#set-up-nanomuse).

**Connect them.** In the OpenAmika folder, run `Copy-Item config\tools.example.json config\tools.json` (only if
there is no `config\tools.json` yet) and `notepad config\tools.json`. Set `"enabled": true` at the top and in the
helper's entry. For nanoMuse, `"NANOMUSE_LANGUAGE"` is the language it answers in (`"en"`; or `"ja"`, `"zh-CN"`).
For Hermes, copy its key with this line and paste it (Ctrl+V) as `"HERMES_API_KEY"`:

```powershell
(Select-String -Path "$env:LOCALAPPDATA\hermes\.env" -Pattern '^API_SERVER_KEY=(.+)').Matches[0].Groups[1].Value | Set-Clipboard
```

Save and start her (`.\Start_OpenAmika.bat`): she starts her helpers herself. On the Tools page the helper's card
turns green (`agent online`).

**Her desk view.** Open the Use page: the little paper doll slides onto her stage. Ask her, for example, "Can you
have Hermes check tomorrow's weather?". She answers, types the task in her speech bubble, and the desk view takes
over: the doll thinks while the helper works, speaks the helper's steps in its own bubble, looks surprised when the
helper has a question or needs your OK (say yes or no, or click Approve on the Use page), and is happy when the
result comes, which she then tells you. It comes with `setup_tts.py` (`OK paper doll Host` in its summary).

Every step in detail, and what each message means: [docs/TOOLS.md](docs/TOOLS.md#her-helpers-set-up-hermes-agent-and-nanomuse).

## Licenses

- OpenAmika's code is **MIT** ([LICENSE](LICENSE)). Third-party parts keep their own licenses
  ([THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)); the Live2D Cubism Core in `ui/vendor/` is not MIT.
- **Amika herself is not MIT.** Her character, art, voice, Live2D model and their weights, and the paper doll of her
  desk view ([MekaHime/MekaHime_Amika](https://huggingface.co/MekaHime/MekaHime_Amika)), belong to
  MekaHime Inc. and are free under a personal-use license: personal use only, 18+, no redistribution or re-hosting,
  and no training other models on them. Two creator rules: earn on social media (videos, streams, ads, memberships,
  sponsorships) with no limit, crediting MekaHime.AI visibly; and fan merch up to US$1,000 in total, as an
  individual, made from fan art you recreated yourself (never an original image MekaHime published on its website
  or social media), with "MekaHime.AI" on the visible side and a small "Fan Art" label. Any other commercial use needs a
  license from MekaHime (hi@mekahime.com). The [LICENSE](https://huggingface.co/MekaHime/MekaHime_Amika/blob/main/LICENSE)
  on Hugging Face governs.
- Hermes Agent (MIT) and nanoMuse (GPL-3.0-or-later) are separate programs you install yourself; OpenAmika only
  talks to them.
- Built on [SenseVoice](https://github.com/FunAudioLLM/SenseVoice), [GPT-SoVITS](https://github.com/RVC-Boss/GPT-SoVITS),
  [bge-m3](https://huggingface.co/BAAI/bge-m3), [Qwen3-VL](https://github.com/QwenLM/Qwen3-VL),
  [pixi-live2d-display](https://github.com/guansss/pixi-live2d-display) with the
  [Live2D Cubism SDK](https://www.live2d.com/en/sdk/about/), [OpenRouter](https://openrouter.ai),
  [Ollama](https://ollama.com) and the [Model Context Protocol](https://modelcontextprotocol.io). Thank you.

## Support

Questions and bugs: [GitHub issues](https://github.com/zeekk0/OpenAmika/issues), hi@mekahime.com, or
[Discord](https://discord.gg/mekahime). Support the project: https://www.mekahime.com/donate

### Thank you, Pump.fun community

OpenAmika Dev would like to thank the Pump.fun Solana community for donating fees to OpenAmika:
[<img src="ui/assets/pumpfun-pill.webp" alt="" width="16" height="16"> $AMIKA on Pump.fun](https://pump.fun/coin/6NkaU1hq3MqwPapru9uLyKaKGQwAZR1Uf6SHGLHQpump)

Contract address: `6NkaU1hq3MqwPapru9uLyKaKGQwAZR1Uf6SHGLHQpump`

<sub>OpenAmika does not endorse its developers or its users buying or selling this cryptocurrency: this is simply a
shout-out to a sponsor. OpenAmika Dev <b>does</b> benefit from the transactions of $AMIKA.</sub>

<p align="center">
  <a href="https://www.mekahime.com">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/images/mekahime-logo-white.png">
      <img src="docs/images/mekahime-logo-card.png" alt="MekaHime" width="220">
    </picture>
  </a>
</p>
