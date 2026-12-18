#!/usr/bin/env bash
# OpenAmika — Easy Runner for Android (Termux)
if [ -z "${BASH_VERSION:-}" ] || shopt -oq posix; then unset POSIXLY_CORRECT; exec bash "$0" "$@"; fi
set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")" && pwd -P)
cd -- "$root"

rs_bin="$root/rust/target/release/openamika"
if [[ ! -x "$rs_bin" || ! -f "$root/settings.json" ]]; then
  bash "$root/scripts/setup_android_termux.sh" --auto --no-launch
fi

termux-wake-lock 2>/dev/null || true
if command -v ollama >/dev/null 2>&1 && [[ -f "$root/config/llm_roles.json" ]] && grep -q '"ollama:' "$root/config/llm_roles.json"; then
  if ! curl -sf http://127.0.0.1:11434/api/version >/dev/null 2>&1; then
    mkdir -p "$root/logs"
    echo "Starting local Ollama server..."
    nohup ollama serve >"$root/logs/ollama.log" 2>&1 </dev/null &
    for _ in $(seq 1 20); do
      curl -sf http://127.0.0.1:11434/api/version >/dev/null 2>&1 && break
      sleep 0.5
    done
  fi
fi

echo "Starting OpenAmika on Android... Open http://127.0.0.1:53000 in Chrome."
exec "$rs_bin" --root "$root" "$@"
