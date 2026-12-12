#!/usr/bin/env bash
# Compare packaged files to the inputs before uploading release artifacts.
set -euo pipefail
cd "$(dirname "$0")/../.."
out="${OUT_DIR:-dist/linux}"
expected=target/linux/THIRD-PARTY-NOTICES.txt
path=usr/share/licenses/stagepulse/THIRD-PARTY-NOTICES.txt
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

dpkg-deb -x "$out"/*.deb "$tmp"
cmp "$expected" "$tmp/$path"
for file in "$out"/*.rpm "$out"/*.pkg.tar.zst; do
    bsdtar -xOf "$file" '*/THIRD-PARTY-NOTICES.txt' | cmp "$expected" -
done
appimage="$(realpath "$out"/*.AppImage)"
(cd "$tmp" && "$appimage" --appimage-extract "$path")
cmp "$expected" "$tmp/squashfs-root/$path"
bsdtar -xOf "$out"/*-rbr-plugin.zip LICENSE | cmp LICENSE -
bsdtar -xOf "$out"/*-rbr-plugin.zip 'StagePulse Plugin.dll' | cmp 'plugins/rbr-stagepulse/dist/StagePulse Plugin.dll' -
