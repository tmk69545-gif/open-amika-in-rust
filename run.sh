#!/usr/bin/env bash
# OpenAmika — Easy One-Command Runner (Pure Rust)
# First launch automatically opens the Free Setup Guide (/guide); subsequent launches open /use.
if [ -z "${BASH_VERSION:-}" ] || shopt -oq posix; then unset POSIXLY_CORRECT; exec bash "$0" "$@"; fi
set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")" && pwd -P)
cd -- "$root"

rs_bin="$root/rust/target/release/openamika"

case "${1:-}" in
  -h|--help)
    cat <<'EOF'
OpenAmika — Easy Runner

Usage:
  ./run.sh             Start OpenAmika (opens Free Setup Guide on first run, Chat UI afterwards)
  ./run.sh --guide     Start OpenAmika and open the Free First-Time Setup Guide (/guide)
  ./run.sh --pet       Start OpenAmika directly in Companion / Desktop Pet mode
  ./run.sh --check     Run pre-flight check without starting servers
  ./run.sh --status    Check whether OpenAmika is currently running
  ./run.sh --stop      Stop all running OpenAmika services cleanly
  ./run.sh --no-browser Start background services without opening a browser tab
EOF
    exit 0
    ;;
  --stop)
    exec "$root/stop_openamika.sh"
    ;;
  --status)
    set +e
    out=$("$rs_bin" --root "$root" --is-running 2>&1)
    rc=$?
    set -e
    if (( rc == 0 )); then
      echo "OpenAmika is stopped."
    elif (( rc == 1 )); then
      echo "OpenAmika is running: ${out}"
    else
      echo "Status check error: ${out}" >&2
    fi
    exit "$rc"
    ;;
esac

if [[ ! -x "$rs_bin" || ! -f "$root/settings.json" ]]; then
  echo "First-time environment detected — running setup.sh..."
  "$root/setup.sh" --no-launch
fi

exec "$rs_bin" --root "$root" "$@"
