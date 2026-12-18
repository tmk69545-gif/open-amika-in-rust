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
BUILD_MODE="auto"
RUN_EXTRA_ARGS=()

for arg in "$@"; do
  case "$arg" in
    --auto) AUTO_LOCAL=1; AUTO_DEPS=1 ;;
    --prebuilt) BUILD_MODE="prebuilt" ;;
    --source|--build) BUILD_MODE="source" ;;
    --no-launch) NO_LAUNCH=1 ;;
    --rebuild) REBUILD=1; BUILD_MODE="source" ;;
    --accept-voice-license) ACCEPT_LICENSE=1 ;;
    --check) CHECK_ONLY=1; NO_LAUNCH=1; NO_WIZARD=1 ;;
    --no-wizard) NO_WIZARD=1 ;;
    --auto-deps) AUTO_DEPS=1 ;;
    --pet|--no-browser|--setup|--guide) RUN_EXTRA_ARGS+=("$arg") ;;
    -h|--help)
      cat <<'EOF'
OpenAmika — All-in-One Pure-Rust Setup (Linux / macOS / Android Termux / Git Bash)

Usage: ./setup.sh [OPTIONS]
  --auto                  One-command automatic local setup (OS deps + Ollama + Qwen)
  --prebuilt              Download pre-compiled GitHub Release binaries (fast, no Rust compiler needed)
  --source                Compile binaries from source on this device (`cargo build --release`)
  --accept-voice-license  Download Live2D avatar automatically (MekaHime 18+ personal license)
  --rebuild               Force recompile pure-Rust release binaries from source
  --auto-deps             Auto-install missing OS dependencies without prompting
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

termux_sync_and_install() {
  pkg update -y || true
  DEBIAN_FRONTEND=noninteractive apt-get full-upgrade -y -o Dpkg::Options::="--force-confdef" -o Dpkg::Options::="--force-confold" || yes | pkg upgrade -y || true
  pkg install -y openssl "$@" || true
  if ! command -v ollama >/dev/null 2>&1; then
    pkg install -y ollama || { pkg install -y tur-repo && pkg update -y && pkg install -y ollama; } || true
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
          termux_sync_and_install rust git clang cmake make pkg-config ffmpeg termux-api
        fi
      fi
      ;;
    macos)
      if ! xcode-select -p >/dev/null 2>&1; then
        echo '  Xcode Command Line Tools required (xcode-select --install).'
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

install_android_runtime_only() {
  if command -v pkg >/dev/null 2>&1; then
    termux-wake-lock 2>/dev/null || true
    local need=0
    for cmd in curl tar git ffmpeg ollama; do
      command -v "$cmd" >/dev/null 2>&1 || need=1
    done
    if (( need == 1 )) && ask_yes_default "  Install lightweight Termux runtime packages (openssl, git, curl, tar, ffmpeg, termux-api, ollama)? [Y/n] "; then
      termux_sync_and_install git curl tar ffmpeg termux-api
    fi
  fi
}

prebuilt_asset_name() {
  local arch
  arch=$(uname -m || echo "")
  case "$PLATFORM:$arch" in
    android:aarch64|android:arm64) echo "openamika-android-aarch64.tar.gz" ;;
    linux:x86_64) echo "openamika-linux-x86_64.tar.gz" ;;
    macos:arm64) echo "openamika-macos-arm64.tar.gz" ;;
    windows:x86_64) echo "openamika-windows-x86_64.zip" ;;
    *) echo "" ;;
  esac
}

verify_sha256_file() {
  local sums_file="$1" asset="$2" target_file="$3"
  local expected actual=""
  expected=$(awk -v f="$asset" '$2 == f || $2 == ("*" f) { print $1; exit }' "$sums_file" 2>/dev/null || true)
  if [[ -z "$expected" ]]; then
    return 0
  fi
  if command -v sha256sum >/dev/null 2>&1; then
    actual=$(sha256sum "$target_file" | awk '{print $1}')
  elif command -v shasum >/dev/null 2>&1; then
    actual=$(shasum -a 256 "$target_file" | awk '{print $1}')
  fi
  if [[ -n "$actual" && "$actual" != "$expected" ]]; then
    printf '[error] SHA-256 mismatch for %s\n' "$asset" >&2
    return 1
  fi
  return 0
}

download_prebuilt_binaries() {
  local asset repo_base tag tmpdir url sums_url
  asset=$(prebuilt_asset_name)
  if [[ -z "$asset" ]]; then
    echo "  [note] No pre-compiled archive matches ${PLATFORM}/$(uname -m)."
    return 1
  fi
  command -v curl >/dev/null 2>&1 || return 1
  repo_base="${OPENAMIKA_REPO:-https://github.com/tmk69545-gif/open-amika-in-rust}"
  tag="${OPENAMIKA_RELEASE_TAG:-latest}"
  url="${repo_base}/releases/download/${tag}/${asset}"
  sums_url="${repo_base}/releases/download/${tag}/SHA256SUMS.txt"

  tmpdir=$(mktemp -d)
  echo "  Downloading pre-compiled binaries (${asset}) from GitHub Releases (${tag})..."
  if ! curl -fsSL "$url" -o "$tmpdir/$asset"; then
    rm -rf "$tmpdir"
    return 1
  fi
  if curl -fsSL "$sums_url" -o "$tmpdir/SHA256SUMS.txt" 2>/dev/null; then
    if ! verify_sha256_file "$tmpdir/SHA256SUMS.txt" "$asset" "$tmpdir/$asset"; then
      rm -rf "$tmpdir"
      return 1
    fi
  fi

  mkdir -p "$root/rust/target/release"
  if [[ "$asset" == *.zip ]]; then
    command -v unzip >/dev/null 2>&1 || { rm -rf "$tmpdir"; return 1; }
    unzip -oq "$tmpdir/$asset" -d "$root/rust/target/release"
  else
    tar -xzf "$tmpdir/$asset" -C "$root/rust/target/release"
  fi
  rm -rf "$tmpdir"
  chmod +x "$rs_bin" "$scripts_bin" 2>/dev/null || true
  [[ -x "$pet_bin" ]] 2>/dev/null && chmod +x "$pet_bin" 2>/dev/null || true
  if ! "$rs_bin" --help >/dev/null 2>&1; then
    echo "  [warn] Downloaded binary could not execute on this system."
    rm -f "$rs_bin" "$scripts_bin" "$pet_bin"
    return 1
  fi
  echo "  OK: Pre-compiled binaries ready in rust/target/release/."
  return 0
}

exe_suffix=""
[[ "$PLATFORM" == "windows" ]] && exe_suffix=".exe"

rs_bin="$root/rust/target/release/openamika${exe_suffix}"
pet_bin="$root/rust/target/release/openamika-pet${exe_suffix}"
scripts_bin="$root/rust/target/release/openamika-scripts${exe_suffix}"

have_binaries=0
if [[ -x "$rs_bin" && -x "$scripts_bin" ]]; then
  if [[ "$PLATFORM" == "android" || -x "$pet_bin" ]]; then
    have_binaries=1
  fi
fi

if (( CHECK_ONLY == 1 )); then
  :
elif (( REBUILD == 0 && have_binaries == 1 )) && [[ "$BUILD_MODE" == "auto" ]]; then
  if [[ "$PLATFORM" == "android" ]]; then
    install_android_runtime_only
  fi
  echo "[2/5] Pure-Rust binaries already installed (pass --rebuild or --prebuilt to update)."
else
  chosen_mode="$BUILD_MODE"
  if [[ "$chosen_mode" == "auto" && "$PLATFORM" == "android" ]]; then
    if (( AUTO_LOCAL == 1 )) || [[ ! -t 0 ]]; then
      chosen_mode="prebuilt_or_source"
    else
      echo ""
      echo "Choose Android (Termux) binary setup method:"
      echo "  [1] Pre-compiled binary from GitHub Releases (Recommended — fast, low RAM/storage)"
      echo "  [2] Compile on phone from source (cargo build --release, takes ~15-25 min)"
      method_ans=""
      read -r -p "Select option [1/2] (Enter = 1 Pre-compiled): " method_ans
      if [[ "$method_ans" == "2" ]]; then
        chosen_mode="source"
      else
        chosen_mode="prebuilt_or_source"
      fi
    fi
  elif [[ "$chosen_mode" == "auto" ]]; then
    chosen_mode="source"
  fi

  prebuilt_ok=0
  if [[ "$chosen_mode" == "prebuilt" || "$chosen_mode" == "prebuilt_or_source" ]]; then
    echo "[1/5] Preparing runtime dependencies (${PLATFORM})..."
    [[ "$PLATFORM" == "android" ]] && install_android_runtime_only
    echo "[2/5] Installing pre-compiled pure-Rust binaries (${PLATFORM})..."
    if download_prebuilt_binaries; then
      prebuilt_ok=1
    elif [[ "$chosen_mode" == "prebuilt" ]]; then
      printf '[error] Could not download pre-compiled binaries for %s/%s. Try --source to compile locally.\n' "$PLATFORM" "$(uname -m)" >&2
      exit 1
    else
      echo "  Pre-compiled download unavailable — falling back to compiling from source..."
    fi
  fi

  if (( prebuilt_ok == 0 )); then
    install_os_prerequisites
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
  fi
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
  exec "$rs_bin" --root "$root" --setup "${RUN_EXTRA_ARGS[@]}"
fi
