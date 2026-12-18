#!/usr/bin/env bash
# OpenAmika — One-Step Free Setup Script (Pure Rust)
# Initializes pure-Rust binaries, low-RAM configs, Live2D avatar check,
# Desktop shortcut, and opens the interactive Free Setup Guide (/guide).
if [ -z "${BASH_VERSION:-}" ] || shopt -oq posix; then unset POSIXLY_CORRECT; exec bash "$0" "$@"; fi
set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")" && pwd -P)
cd -- "$root"

NO_LAUNCH=0
REBUILD=0
ACCEPT_LICENSE=0
CHECK_ONLY=0
RUN_EXTRA_ARGS=()

for arg in "$@"; do
  case "$arg" in
    --no-launch) NO_LAUNCH=1 ;;
    --rebuild) REBUILD=1 ;;
    --accept-voice-license) ACCEPT_LICENSE=1 ;;
    --check) CHECK_ONLY=1; NO_LAUNCH=1 ;;
    --pet|--no-browser|--guide) RUN_EXTRA_ARGS+=("$arg") ;;
    -h|--help)
      cat <<'EOF'
OpenAmika — One-Step Free Setup

Usage: ./setup.sh [OPTIONS]
  --rebuild               Rebuild pure-Rust release binaries
  --accept-voice-license  Download Live2D avatar assets non-interactively (MekaHime 18+ hobby license)
  --no-launch             Finish setup without starting OpenAmika UI
  --check                 Run setup + preflight check only
  --pet                   Launch into Companion Pet window after setup
  -h, --help              Show this help
EOF
      exit 0
      ;;
    *)
      printf 'Unknown option: %s (use --help)\n' "$arg" >&2
      exit 2
      ;;
  esac
done

rs_bin="$root/rust/target/release/openamika"
pet_bin="$root/rust/target/release/openamika-pet"
scripts_bin="$root/rust/target/release/openamika-scripts"

echo "=============================================================="
echo "  OpenAmika Pure-Rust Setup"
echo "  Folder: $root"
echo "=============================================================="

if (( REBUILD == 1 )) || [[ ! -x "$rs_bin" || ! -x "$pet_bin" ]]; then
  if ! command -v cargo >/dev/null 2>&1; then
    printf '[error] Rust toolchain (cargo) is missing. Install from https://rustup.rs first.\n' >&2
    exit 1
  fi
  os_name=$(uname -s || echo Linux)
  pet_features=()
  if [[ "$os_name" == "Darwin" ]]; then
    pet_features=(--features pet-webview)
  elif command -v pkg-config >/dev/null 2>&1 && pkg-config --exists webkit2gtk-4.1 gtk+-3.0; then
    pet_features=(--features pet-webview)
  fi
  echo "[1/5] Building pure-Rust release binaries (${os_name})..."
  cargo build --release --target-dir "$root/rust/target" --manifest-path "$root/rust/app/Cargo.toml" --bin openamika
  cargo build --release --target-dir "$root/rust/target" --manifest-path "$root/rust/openamika-pet/Cargo.toml" --bin openamika-pet "${pet_features[@]}"
  cargo build --release --target-dir "$root/rust/target" --manifest-path "$root/rust/scripts-rs/Cargo.toml" --bin openamika-scripts
  if [[ "$os_name" == "Linux" ]] && [[ ${#pet_features[@]} -eq 0 ]]; then
    echo "  [note] Built Chromium pet fallback because webkit2gtk dev headers are not installed yet."
    echo "         For a 100% transparent floating pet on Ubuntu/Debian run:"
    echo "           sudo apt install -y libwebkit2gtk-4.1-dev libgtk-3-dev && ./setup.sh --rebuild"
  fi
else
  echo "[1/5] Pure-Rust binaries already built (use --rebuild to recompile)."
fi

echo "[2/5] Initializing settings.json, brain/.env, embedder, and Ollama auto-check..."
"$rs_bin" --root "$root" setup

echo "[3/5] Checking Live2D avatar model..."
if find "$root/avatar/models" -maxdepth 2 -name '*.model3.json' 2>/dev/null | grep -q .; then
  echo "  Live2D model ready in avatar/models/."
else
  if [[ ! -x "$scripts_bin" ]] && command -v cargo >/dev/null 2>&1; then
    cargo build --release --target-dir "$root/rust/target" --manifest-path "$root/rust/scripts-rs/Cargo.toml" --bin openamika-scripts
  fi
  if [[ -x "$scripts_bin" ]]; then
    if (( ACCEPT_LICENSE == 1 )); then
      "$scripts_bin" setup-tts --root "$root" --assets-only --accept-voice-license
    elif [[ -t 0 ]]; then
      echo "  No Live2D avatar found yet (~90 MB download from huggingface.co/MekaHime/MekaHime_Amika)."
      echo "  MekaHime asset license: personal, non-commercial hobby use only (18+)."
      read -r -p "  Accept MekaHime license and download Live2D avatar now? [Y/n] " ans
      if [[ -z "$ans" || "$ans" =~ ^[Yy] ]]; then
        "$scripts_bin" setup-tts --root "$root" --assets-only --accept-voice-license
      else
        echo "  Skipped avatar download (you can re-run ./setup.sh --accept-voice-license later)."
      fi
    else
      echo "  Non-interactive run: pass --accept-voice-license to auto-download Live2D avatar."
    fi
  fi
fi

echo "[4/5] Checking system helpers & creating easy Desktop launcher..."
command -v ffmpeg >/dev/null 2>&1 && echo "  ffmpeg  : OK (webcam capture fallback)" || echo "  ffmpeg  : optional (install: sudo apt install ffmpeg)"
if command -v chromium >/dev/null 2>&1 || command -v google-chrome >/dev/null 2>&1 || command -v firefox >/dev/null 2>&1; then
  echo "  browser : OK (UI & Companion Pet window)"
else
  echo "  browser : not found (install chromium or firefox)"
fi
command -v ollama >/dev/null 2>&1 && echo "  ollama  : installed (optional offline LLM)" || echo "  ollama  : optional (https://ollama.com/download)"

desktop_file="$root/OpenAmika.desktop"
cat > "$desktop_file" <<EOF
[Desktop Entry]
Type=Application
Name=OpenAmika
Comment=Start OpenAmika AI Companion (Pure Rust)
Exec="$root/run.sh"
Path=$root
Terminal=true
Categories=Utility;AudioVideo;
EOF
chmod +x "$desktop_file" "$root/run.sh" "$root/run_android.sh" "$root/OpenAmika.command" "$root/start_openamika.sh" "$root/start_openamika_pet.sh" "$root/stop_openamika.sh" "$root/setup.sh" 2>/dev/null || true

if [[ -d "${HOME:-}/.local/share/applications" ]]; then
  cp "$desktop_file" "${HOME}/.local/share/applications/openamika.desktop"
  echo "  App menu shortcut installed: ${HOME}/.local/share/applications/openamika.desktop"
fi
echo "  Desktop launcher saved: $desktop_file"

echo "[5/5] Pre-flight check..."
"$rs_bin" --root "$root" --check || true

cat <<'EOF'

--------------------------------------------------------------
100% FREE API & VOICE LINKS (also shown inside the UI Guide):
  1. Groq Cloud (Fastest Free Brain & Vision):
     https://console.groq.com/keys
  2. Google AI Studio / Gemini (Free Tier Multimodal):
     https://aistudio.google.com/apikey
  3. OpenRouter Free Models (:free, $0 credit needed):
     https://openrouter.ai/keys  |  https://openrouter.ai/models?max_price=0
  4. Ollama (100% Local Offline LLM, 4 GB+ RAM):
     https://ollama.com/download  (e.g. `ollama pull qwen2.5:3b`)
  5. Free Authentic Amika Voice (Google Colab T4 GPU):
     https://colab.research.google.com
     Upload: scripts/OpenAmika_Free_GPU_Voice.ipynb -> T4 GPU -> Run all

Easy Run Commands:
  ./run.sh          -> Start OpenAmika (opens Free Guide on first launch)
  ./run.sh --guide  -> Open the Free First-Time Setup Guide UI
  ./run.sh --pet    -> Launch Companion / Desktop Pet window
  ./run.sh --stop   -> Stop all OpenAmika processes
--------------------------------------------------------------
EOF

if (( CHECK_ONLY == 1 || NO_LAUNCH == 1 )); then
  exit 0
fi

exec "$root/run.sh" --guide "${RUN_EXTRA_ARGS[@]}"
