#!/usr/bin/env bash
# OpenAmika — All-in-One Cross-Platform Pure-Rust Setup
# Works on: Linux (Ubuntu/Debian/Arch/Fedora), macOS (Intel & Apple Silicon),
#           Android (Termux), and Windows (Git Bash / MSYS2 / WSL).
if [ -z "${BASH_VERSION:-}" ] || shopt -oq posix; then unset POSIXLY_CORRECT; exec bash "$0" "$@"; fi
set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")" && pwd -P)
cd -- "$root"

NO_LAUNCH=0
REBUILD=0
ACCEPT_LICENSE=0
CHECK_ONLY=0
NO_WIZARD=0
AUTO_DEPS=0
AUTO_LOCAL=0
RUN_EXTRA_ARGS=()

for arg in "$@"; do
  case "$arg" in
    --auto) AUTO_LOCAL=1; AUTO_DEPS=1 ;;
    --no-launch) NO_LAUNCH=1 ;;
    --rebuild) REBUILD=1 ;;
    --accept-voice-license) ACCEPT_LICENSE=1 ;;
    --check) CHECK_ONLY=1; NO_LAUNCH=1; NO_WIZARD=1 ;;
    --no-wizard) NO_WIZARD=1 ;;
    --auto-deps) AUTO_DEPS=1 ;;
    --pet|--no-browser|--guide) RUN_EXTRA_ARGS+=("$arg") ;;
    -h|--help)
      cat <<'EOF'
OpenAmika — All-in-One Pure-Rust Setup (Linux / macOS / Android Termux / Git Bash)

Usage: ./setup.sh [OPTIONS]
  --auto                  One-command automatic local setup (OS deps + Rust + Ollama + Qwen)
  --accept-voice-license  Download Live2D avatar automatically (MekaHime 18+ personal license)
  --rebuild               Force rebuild pure-Rust release binaries
  --auto-deps             Auto-install missing OS build dependencies without prompting
  --no-wizard             Skip interactive Ollama/Qwen/API setup wizard
  --no-launch             Finish setup without starting OpenAmika UI
  --check                 Non-interactive config + preflight check only
  --pet                   Launch into transparent Companion Pet window after setup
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

detect_platform() {
  if [[ -n "${TERMUX_VERSION:-}" || -d "/data/data/com.termux/files/usr" ]]; then
    echo "android"
    return
  fi
  case "$(uname -s || echo Linux)" in
    Darwin) echo "macos" ;;
    MINGW*|MSYS*|CYGWIN*) echo "windows" ;;
    *) echo "linux" ;;
  esac
}

PLATFORM=$(detect_platform)

echo "=============================================================="
echo "  OpenAmika All-in-One Pure-Rust Setup"
echo "  Platform: ${PLATFORM} | Folder: ${root}"
echo "=============================================================="

ask_yes_default() {
  local prompt="$1"
  if (( AUTO_DEPS == 1 )); then
    return 0
  fi
  if [[ ! -t 0 ]]; then
    return 1
  fi
  local ans=""
  read -r -p "$prompt" ans
  [[ -z "$ans" || "$ans" =~ ^[Yy] ]]
}

ensure_rust_toolchain() {
  if [[ -f "${HOME:-}/.cargo/env" ]]; then
    # shellcheck disable=SC1091
    source "${HOME}/.cargo/env"
  fi
  if command -v cargo >/dev/null 2>&1; then
    return 0
  fi
  echo "  Rust toolchain (cargo) is not installed yet."
  if [[ "$PLATFORM" == "android" ]]; then
    if command -v pkg >/dev/null 2>&1 && ask_yes_default "  Install Rust + Android Termux dependencies now? [Y/n] "; then
      pkg update -y || true
      pkg install -y rust git clang pkg-config openssl ffmpeg termux-api || true
    fi
  elif ask_yes_default "  Install official Rust toolchain via rustup.rs now? [Y/n] "; then
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
    if [[ -f "${HOME:-}/.cargo/env" ]]; then
      # shellcheck disable=SC1091
      source "${HOME}/.cargo/env"
    fi
  fi
  if ! command -v cargo >/dev/null 2>&1; then
    printf '[error] Rust toolchain (cargo) is missing. Install from https://rustup.rs and re-run ./setup.sh\n' >&2
    exit 1
  fi
}

install_os_prerequisites() {
  echo "[1/5] Checking OS build & media prerequisites (${PLATFORM})..."
  case "$PLATFORM" in
    android)
      if command -v pkg >/dev/null 2>&1; then
        termux-wake-lock 2>/dev/null || true
        local missing=0
        for cmd in cargo clang cmake pkg-config ffmpeg git ollama; do
          command -v "$cmd" >/dev/null 2>&1 || missing=1
        done
        if (( missing == 1 )) && ask_yes_default "  Install Termux packages (rust, git, clang, cmake, openssl, ffmpeg, termux-api, ollama)? [Y/n] "; then
          pkg update -y || true
          pkg install -y rust git clang cmake make pkg-config openssl ffmpeg termux-api || true
          if ! command -v ollama >/dev/null 2>&1; then
            pkg install -y ollama || { pkg install -y tur-repo && pkg update -y && pkg install -y ollama; } || true
          fi
        fi
      fi
      ;;
    macos)
      if ! xcode-select -p >/dev/null 2>&1; then
        echo "  Xcode Command Line Tools required (`xcode-select --install`)."
        xcode-select --install || true
      fi
      if command -v brew >/dev/null 2>&1 && ! command -v ffmpeg >/dev/null 2>&1; then
        if ask_yes_default "  Install optional ffmpeg via Homebrew for webcam/media support? [Y/n] "; then
          brew install ffmpeg || true
        fi
      fi
      ;;
    linux)
      if command -v apt-get >/dev/null 2>&1; then
        local need_apt=0
        for pkg in build-essential pkg-config libssl-dev curl ffmpeg libwebkit2gtk-4.1-dev libgtk-3-dev; do
          dpkg -s "$pkg" >/dev/null 2>&1 || need_apt=1
        done
        if (( need_apt == 1 )); then
          echo "  Missing Linux packages (compiler / OpenSSL / ffmpeg / WebKitGTK for transparent Desktop Pet)."
          if ask_yes_default "  Run sudo apt install for build tools, ffmpeg & WebKitGTK? [Y/n] "; then
            sudo apt-get update && sudo apt-get install -y \
              build-essential pkg-config libssl-dev curl ffmpeg libwebkit2gtk-4.1-dev libgtk-3-dev
          fi
        fi
      elif command -v pacman >/dev/null 2>&1; then
        if ! pkg-config --exists webkit2gtk-4.1 gtk+-3.0 2>/dev/null; then
          if ask_yes_default "  Install Arch packages (base-devel, openssl, pkgconf, curl, ffmpeg, webkit2gtk-4.1, gtk3)? [Y/n] "; then
            sudo pacman -S --needed base-devel openssl pkgconf curl ffmpeg webkit2gtk-4.1 gtk3
          fi
        fi
      elif command -v dnf >/dev/null 2>&1; then
        if ! pkg-config --exists webkit2gtk-4.1 gtk+-3.0 2>/dev/null; then
          if ask_yes_default "  Install Fedora packages (gcc, openssl-devel, ffmpeg, webkit2gtk4.1-devel, gtk3-devel)? [Y/n] "; then
            sudo dnf install -y gcc gcc-c++ make pkg-config openssl-devel curl ffmpeg webkit2gtk4.1-devel gtk3-devel
          fi
        fi
      fi
      ;;
    windows)
      if ! command -v winget.exe >/dev/null 2>&1; then
        echo "  Running inside Windows shell; tip: Setup_OpenAmika.bat also checks MSVC/WebView2 automatically."
      fi
      ;;
  esac
  ensure_rust_toolchain
}

if (( CHECK_ONLY == 0 )); then
  install_os_prerequisites
fi

exe_suffix=""
[[ "$PLATFORM" == "windows" ]] && exe_suffix=".exe"

rs_bin="$root/rust/target/release/openamika${exe_suffix}"
pet_bin="$root/rust/target/release/openamika-pet${exe_suffix}"
scripts_bin="$root/rust/target/release/openamika-scripts${exe_suffix}"

need_build=0
if (( REBUILD == 1 )) || [[ ! -x "$rs_bin" || ! -x "$scripts_bin" ]]; then
  need_build=1
elif [[ "$PLATFORM" != "android" && ! -x "$pet_bin" ]]; then
  need_build=1
fi

if (( need_build == 1 )); then
  echo "[2/5] Building pure-Rust release binaries (${PLATFORM})..."
  cargo build --release --target-dir "$root/rust/target" --manifest-path "$root/rust/app/Cargo.toml" --bin openamika
  cargo build --release --target-dir "$root/rust/target" --manifest-path "$root/rust/scripts-rs/Cargo.toml" --bin openamika-scripts
  if [[ "$PLATFORM" != "android" ]]; then
    pet_features=()
    if [[ "$PLATFORM" == "macos" || "$PLATFORM" == "windows" ]]; then
      pet_features=(--features pet-webview)
    elif command -v pkg-config >/dev/null 2>&1 && pkg-config --exists webkit2gtk-4.1 gtk+-3.0; then
      pet_features=(--features pet-webview)
    fi
    cargo build --release --target-dir "$root/rust/target" --manifest-path "$root/rust/openamika-pet/Cargo.toml" --bin openamika-pet "${pet_features[@]}"
    if [[ "$PLATFORM" == "linux" ]] && [[ ${#pet_features[@]} -eq 0 ]]; then
      echo "  [note] Built Chromium pet fallback because webkit2gtk dev headers are not installed."
      echo "         For native transparent Desktop Pet run: sudo apt install -y libwebkit2gtk-4.1-dev libgtk-3-dev && ./setup.sh --rebuild"
    fi
  else
    echo "  [android] Skipping desktop-only openamika-pet (Android runs UI/Mic/Camera in Chrome mobile)."
  fi
else
  echo "[2/5] Pure-Rust binaries already built (pass --rebuild to recompile)."
fi

chmod +x "$root/run.sh" "$root/run_android.sh" "$root/OpenAmika.command" "$root/start_openamika.sh" "$root/start_openamika_pet.sh" "$root/stop_openamika.sh" "$root/setup.sh" "$root/scripts/setup_android_termux.sh" 2>/dev/null || true

if [[ "$PLATFORM" == "linux" ]]; then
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
  chmod +x "$desktop_file" 2>/dev/null || true
  if [[ -d "${HOME:-}/.local/share/applications" ]]; then
    cp "$desktop_file" "${HOME}/.local/share/applications/openamika.desktop"
  fi
fi

if (( AUTO_LOCAL == 1 )) || { (( NO_WIZARD == 0 )) && [[ -t 0 ]]; }; then
  wizard_args=(--root "$root" setup --wizard)
  (( AUTO_LOCAL == 1 )) && wizard_args+=(--auto)
  (( ACCEPT_LICENSE == 1 )) && wizard_args+=(--accept-voice-license)
  "$rs_bin" "${wizard_args[@]}"
else
  echo "[3/5] Initializing low-RAM configs (non-interactive)..."
  "$rs_bin" --root "$root" setup
  if (( ACCEPT_LICENSE == 1 )) && ! find "$root/avatar/models" -maxdepth 2 -name '*.model3.json' 2>/dev/null | grep -q .; then
    "$scripts_bin" setup-tts --root "$root" --assets-only --accept-voice-license
  fi
  echo "[4/5] Running pre-flight check..."
  "$rs_bin" --root "$root" --check || true
fi

if (( CHECK_ONLY == 1 || NO_LAUNCH == 1 )); then
  exit 0
fi

if [[ "$PLATFORM" == "android" ]]; then
  exec "$root/run_android.sh"
fi

echo ""
if ask_yes_default "Launch OpenAmika right now? [Y/n] "; then
  exec "$rs_bin" --root "$root" --guide "${RUN_EXTRA_ARGS[@]}"
fi
