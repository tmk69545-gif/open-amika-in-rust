#!/usr/bin/env bash
# Start OpenAmika (Pure Rust) in this terminal. Ctrl+C stops the stack.
if [ -z "${BASH_VERSION:-}" ] || shopt -oq posix; then unset POSIXLY_CORRECT; exec bash "$0" "$@"; fi
set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")" && pwd -P)
cd -- "$root"
exec "$root/run.sh" "$@"
