#!/usr/bin/env bash
# macOS Finder double-click launcher for OpenAmika (Pure Rust)
root=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
cd -- "$root"
exec bash "$root/run.sh" "$@"
