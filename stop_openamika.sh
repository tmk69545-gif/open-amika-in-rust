#!/usr/bin/env bash
# Stop the launcher and services belonging to this checkout. --check only inspects.
# started with sh (dash on Ubuntu, bash's POSIX mode on Arch): this is a bash script (scripts/setup_linux.sh says more)
if [ -z "${BASH_VERSION:-}" ] || shopt -oq posix; then unset POSIXLY_CORRECT; exec bash "$0" "$@"; fi
set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")")" && pwd -P)   # through a link too
if (( $# == 0 )); then
    flag=--stop
elif (( $# == 1 )) && [[ $1 == --check ]]; then
    flag=--is-running
else
    printf '%s\n' 'Usage: ./stop_openamika.sh [--check]' >&2
    exit 2
fi

rs_bin="$root/rust/target/release/openamika"
if [[ -x "$rs_bin" ]]; then
    exec "$rs_bin" --root "$root" "$flag"
fi

# The brain python settings.json names, else envs/brain/bin/python, else any Python 3.9+ (--stop and --is-running
# need only the standard library). On Arch there may be no system python at all: the one that reads settings.json is
# then her brain python itself or uv's. Root is not refused here: a stack started as root is stopped as root.
# scripts/setup_linux.sh has the helpers that find them. A stop must work in a folder where that file is missing or
# damaged (a copy or an update that did not finish): then the first of envs/brain/bin/python, python3 and python that
# is Python 3.9+, and a line that says so. Without this, bash's "No such file or directory" ended the stop with 1, which
# for --check means "she is running".
python=
if source "$root/scripts/setup_linux.sh" 2>/dev/null &&
   declare -F openamika_tool_python openamika_brain_python >/dev/null; then
    if tool=$(openamika_tool_python 2>/dev/null); then
        configured=$(openamika_brain_python "$tool" "$root" 2>/dev/null) || configured=   # unreadable: the next one
        for candidate in "$configured" "$root/envs/brain/bin/python" "$tool"; do
            if [[ -n $candidate && -f $candidate && -x $candidate ]]; then
                python=$candidate
                break
            fi
        done
    fi
else
    printf '%s\n' \
        'scripts/setup_linux.sh is missing or damaged in this folder: looking for envs/brain/bin/python, python3 or python without it.' \
        'In a git clone, git checkout -- scripts/setup_linux.sh brings it back.' >&2
    for candidate in "$root/envs/brain/bin/python" "$(command -v python3 || true)" "$(command -v python || true)"; do
        if [[ -n $candidate && -f $candidate && -x $candidate ]] &&
           "$candidate" -I -c 'import sys; sys.exit(sys.version_info < (3, 9))' 2>/dev/null; then
            python=$candidate
            break
        fi
    done
fi
if [[ -z $python ]]; then
    printf '%s\n' 'OpenAmika needs Python 3 to stop or check its processes.' >&2
    exit 2
fi
export OPENAMIKA_PAUSE_ON_ERROR=0
exec "$python" -I -X utf8 "$root/launch.py" "$flag"
