#!/usr/bin/env bash
# Start OpenAmika in this terminal. Ctrl+C stops the stack.
# started with sh (dash on Ubuntu, bash's POSIX mode on Arch): this is a bash script (scripts/setup_linux.sh says more)
if [ -z "${BASH_VERSION:-}" ] || shopt -oq posix; then unset POSIXLY_CORRECT; exec bash "$0" "$@"; fi
set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")" && pwd -P)   # through a link too
cd -- "$root"
rs_bin="$root/rust/target/release/openamika"
if [[ -x "$rs_bin" ]]; then
    exec "$rs_bin" --root "$root" "$@"
fi
source "$root/scripts/setup_linux.sh"
openamika_refuse_foreign_root "$root" || exit 1    # sudo in someone's folder: her logs would belong to root
if [[ ! -f settings.json ]]; then
    printf '%s\n' 'settings.json is missing. Run ./scripts/setup_linux.sh first.' >&2
    exit 1
fi
tool_python=$(openamika_tool_python)
brain_python=$(openamika_brain_python "$tool_python" "$root")
if [[ ! -f $brain_python || ! -x $brain_python ]]; then
    printf 'Cannot run the brain Python at %s. Run ./scripts/setup_linux.sh or fix brain_python in settings.json.\n' "$brain_python" >&2
    exit 1
fi
export OPENAMIKA_PAUSE_ON_ERROR=0
exec "$brain_python" -X utf8 "$root/launch.py" "$@"
