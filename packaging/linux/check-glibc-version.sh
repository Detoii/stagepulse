#!/usr/bin/env bash
set -euo pipefail

binary="${1:?Usage: $0 <StagePulse binary>}"
maximum_glibc=2.36

required_glibc="$(LC_ALL=C readelf --wide --version-info "$binary" \
    | sed -nE 's/.*Name: GLIBC_([0-9]+(\.[0-9]+)+).*/\1/p' \
    | sort -V | tail -n 1)"

if [[ -z "$required_glibc" ]]; then
    echo "Error: Could not determine the glibc requirement for $binary." >&2
    exit 1
fi

if [[ "$(printf '%s\n' "$required_glibc" "$maximum_glibc" | sort -V | tail -n 1)" != "$maximum_glibc" ]]; then
    echo "Error: $binary requires glibc $required_glibc. Debian 12 provides glibc $maximum_glibc." >&2
    exit 1
fi

echo "$binary requires glibc $required_glibc (Debian 12 provides $maximum_glibc)."
