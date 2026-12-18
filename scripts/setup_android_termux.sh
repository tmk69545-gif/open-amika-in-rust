#!/usr/bin/env bash
# OpenAmika — Android (Termux) entry point forwarding to the unified setup.sh wizard.
if [ -z "${BASH_VERSION:-}" ] || shopt -oq posix; then unset POSIXLY_CORRECT; exec bash "$0" "$@"; fi
set -euo pipefail

root=$(CDPATH= cd -- "$(dirname -- "$(readlink -f -- "${BASH_SOURCE[0]}")/..")" && pwd -P)
exec "$root/setup.sh" "$@"
