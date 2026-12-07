#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
OUT_DIR="${SCRIPT_DIR}/dist"
OUT_DLL="${OUT_DIR}/StagePulse Plugin.dll"

mkdir -p "${OUT_DIR}"

if command -v zig >/dev/null 2>&1; then
    echo "Building 32-bit Windows StagePulse Plugin.dll via zig cc..."
    zig cc -target x86-windows-gnu -shared -O2 -s -Wall -Wextra \
        -o "${OUT_DLL}" \
        "${SCRIPT_DIR}/stagepulse_rbr_plugin.c" \
        -lws2_32 -lwinmm
elif command -v i686-w64-mingw32-gcc >/dev/null 2>&1; then
    echo "Building 32-bit Windows StagePulse Plugin.dll via i686-w64-mingw32-gcc..."
    i686-w64-mingw32-gcc -shared -O2 -s -Wall -Wextra \
        -o "${OUT_DLL}" \
        "${SCRIPT_DIR}/stagepulse_rbr_plugin.c" \
        -lws2_32 -lwinmm
else
    echo "Error: Neither 'zig' nor 'i686-w64-mingw32-gcc' found in PATH." >&2
    exit 1
fi

ls -lh "${OUT_DLL}"
file "${OUT_DLL}" || true
