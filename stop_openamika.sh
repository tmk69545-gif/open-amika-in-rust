#!/usr/bin/env bash
# Stop the OpenAmika pure-Rust runtime cleanly. Pass --check to probe status.
if [ -z "${BASH_VERSION:-}" ] || shopt -oq posix; then unset POSIXLY_CORRECT; exec bash "$0" "$@"; fi
set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")" && pwd -P)
if (( $# == 0 )); then
  flag=--stop
elif (( $# == 1 )) && [[ $1 == --check ]]; then
  flag=--is-running
else
  printf '%s\n' 'Usage: ./stop_openamika.sh [--check]' >&2
  exit 2
fi

rs_bin="$root/rust/target/release/openamika"
if [[ ! -x "$rs_bin" ]]; then
  printf '%s\n' 'OpenAmika binary is not built yet. Run ./setup.sh first.' >&2
  exit 2
fi
exec "$rs_bin" --root "$root" "$flag"
