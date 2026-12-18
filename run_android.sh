#!/usr/bin/env bash
# OpenAmika — Easy Runner for Android (Termux)
if [ -z "${BASH_VERSION:-}" ] || shopt -oq posix; then unset POSIXLY_CORRECT; exec bash "$0" "$@"; fi
set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")" && pwd -P)
cd -- "$root"

rs_bin="$root/rust/target/release/openamika"
if [[ ! -x "$rs_bin" || ! -f "$root/settings.json" ]]; then
  bash "$root/scripts/setup_android_termux.sh"
fi

echo "Starting OpenAmika on Android... Open http://127.0.0.1:53000 in Chrome."
exec "$rs_bin" --root "$root" "$@"
