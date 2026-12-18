#!/usr/bin/env bash
# OpenAmika — Pure-Rust Android (Termux) Setup Script
# Installs native Termux packages, compiles pure-Rust `openamika` (no X11/WebKitGTK needed),
# configures low-RAM defaults, and prepares `./run_android.sh`.
if [ -z "${BASH_VERSION:-}" ] || shopt -oq posix; then unset POSIXLY_CORRECT; exec bash "$0" "$@"; fi
set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")/..")" && pwd -P)
cd -- "$root"

echo "=============================================================="
echo "  OpenAmika Pure-Rust Setup for Android (Termux)"
echo "  Folder: $root"
echo "=============================================================="

if command -v pkg >/dev/null 2>&1; then
  echo "[1/4] Checking Termux packages (rust, clang, pkg-config, openssl, ffmpeg, termux-api)..."
  pkg update -y || true
  pkg install -y rust git clang pkg-config openssl ffmpeg termux-api || true
fi

rs_bin="$root/rust/target/release/openamika"
scripts_bin="$root/rust/target/release/openamika-scripts"

if [[ ! -x "$rs_bin" ]]; then
  echo "[2/4] Compiling pure-Rust openamika for Android ARM64..."
  cargo build --release --target-dir "$root/rust/target" --manifest-path "$root/rust/app/Cargo.toml" --bin openamika
  cargo build --release --target-dir "$root/rust/target" --manifest-path "$root/rust/scripts-rs/Cargo.toml" --bin openamika-scripts
else
  echo "[2/4] Binary already compiled: $rs_bin"
fi

echo "[3/4] Running low-RAM pure-Rust setup..."
"$rs_bin" --root "$root" setup

if ! find "$root/avatar/models" -maxdepth 2 -name '*.model3.json' 2>/dev/null | grep -q .; then
  echo "  Downloading Live2D avatar model (~90 MB)..."
  "$scripts_bin" setup-tts --root "$root" --assets-only --accept-voice-license || true
fi

echo "[4/4] Done!"
cat <<'EOF'
Free Android Setup Links:
  - Groq Cloud (Fastest Free Cloud Brain & Vision): https://console.groq.com/keys
  - Google AI Studio (Gemini Multimodal):            https://aistudio.google.com/apikey
  - OpenRouter (:free models):                       https://openrouter.ai/keys
  - Free GPU Voice (Google Colab T4):                https://colab.research.google.com

Start on Android:
  ./run_android.sh
Then open http://127.0.0.1:53000/guide in Android Chrome!
EOF
