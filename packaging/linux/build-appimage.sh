#!/usr/bin/env bash
set -euo pipefail

# Builds an unsandboxed, zero-bundled-system-libs Type-2 AppImage for StagePulse.
# System libraries (libpipewire-0.3, libudev, libc, Vulkan/GL/Wayland/X11) are
# intentionally NOT bundled so PipeWire SPA modules and host drivers match the
# running desktop session.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
OUT_DIR="${OUT_DIR:-${REPO_ROOT}/dist/linux}"
BIN_PATH="${STAGEPULSE_BIN:-${REPO_ROOT}/target/release/stagepulse}"
PLUGIN_DLL="${STAGEPULSE_PLUGIN_DLL:-${REPO_ROOT}/plugins/rbr-stagepulse/dist/StagePulse Plugin.dll}"
APPIMAGETOOL="${APPIMAGETOOL:-appimagetool}"

if [[ -z "${STAGEPULSE_VERSION:-}" ]]; then
    STAGEPULSE_VERSION="$(sed -nE 's/^version[[:space:]]*=[[:space:]]*"([^"]+)"/\1/p' "${REPO_ROOT}/Cargo.toml" | head -n 1)"
fi
VERSION="${STAGEPULSE_VERSION#v}"

if [[ ! -x "${BIN_PATH}" ]]; then
    echo "Error: Release binary not found or not executable at: ${BIN_PATH}" >&2
    echo "Build it first with: cargo build --locked --release --bin stagepulse" >&2
    exit 1
fi

if ! command -v "${APPIMAGETOOL}" >/dev/null 2>&1 && [[ ! -x "${APPIMAGETOOL}" ]]; then
    echo "Error: appimagetool not found (set APPIMAGETOOL=/path/to/appimagetool or add it to PATH)." >&2
    exit 1
fi

mkdir -p "${OUT_DIR}"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "${WORK_DIR}"' EXIT

APPDIR="${WORK_DIR}/StagePulse.AppDir"
mkdir -p \
    "${APPDIR}/usr/bin" \
    "${APPDIR}/usr/share/applications" \
    "${APPDIR}/usr/share/icons/hicolor/256x256/apps" \
    "${APPDIR}/usr/share/metainfo" \
    "${APPDIR}/usr/share/stagepulse" \
    "${APPDIR}/usr/share/licenses/stagepulse"

install -m 0755 "${BIN_PATH}" "${APPDIR}/usr/bin/stagepulse"

cat > "${APPDIR}/AppRun" << 'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "${HERE}/usr/bin/stagepulse" "$@"
EOF
chmod 0755 "${APPDIR}/AppRun"

install -m 0644 "${SCRIPT_DIR}/stagepulse.desktop" "${APPDIR}/stagepulse.desktop"
printf 'X-AppImage-Version=%s\n' "${VERSION}" >> "${APPDIR}/stagepulse.desktop"
install -m 0644 "${APPDIR}/stagepulse.desktop" "${APPDIR}/usr/share/applications/stagepulse.desktop"
install -m 0644 "${REPO_ROOT}/packaging/stagepulse.png" "${APPDIR}/stagepulse.png"
install -m 0644 "${REPO_ROOT}/packaging/stagepulse.png" "${APPDIR}/usr/share/icons/hicolor/256x256/apps/stagepulse.png"
ln -s "stagepulse.png" "${APPDIR}/.DirIcon"
install -m 0644 "${SCRIPT_DIR}/stagepulse.metainfo.xml" "${APPDIR}/usr/share/metainfo/stagepulse.metainfo.xml"
install -m 0644 "${REPO_ROOT}/packaging/70-stagepulse-dualsense.rules" "${APPDIR}/usr/share/stagepulse/70-stagepulse-dualsense.rules"
if [[ -z "${STAGEPULSE_NOTICES:-}" ]]; then
    python3 "${REPO_ROOT}/packaging/notices.py" linux
    STAGEPULSE_NOTICES="${REPO_ROOT}/target/linux/THIRD-PARTY-NOTICES.txt"
fi
install -m 0644 "${STAGEPULSE_NOTICES}" "${APPDIR}/usr/share/licenses/stagepulse/THIRD-PARTY-NOTICES.txt"
install -m 0644 "${REPO_ROOT}/LICENSE" "${APPDIR}/usr/share/licenses/stagepulse/LICENSE"
install -m 0644 "${REPO_ROOT}/NOTICE" "${APPDIR}/usr/share/licenses/stagepulse/NOTICE"

if [[ -f "${PLUGIN_DLL}" ]]; then
    install -m 0644 "${PLUGIN_DLL}" "${APPDIR}/usr/share/stagepulse/StagePulse Plugin.dll"
else
    echo "Warning: RBR plugin DLL not found at ${PLUGIN_DLL}; skipping inside AppImage." >&2
fi

OUT_APPIMAGE_NAME="StagePulse-${VERSION}-x86_64.AppImage"
OUT_APPIMAGE="${OUT_DIR}/${OUT_APPIMAGE_NAME}"
APPIMAGE_UPDATE_INFO="${APPIMAGE_UPDATE_INFO-gh-releases-zsync|Detoii|StagePulse|latest|StagePulse-*-x86_64.AppImage.zsync}"
TOOL_ARGS=(--no-appstream)
if [[ -n "${APPIMAGE_RUNTIME_FILE:-}" ]]; then
    RUNTIME_ABS="$(readlink -f "${APPIMAGE_RUNTIME_FILE}")"
    TOOL_ARGS+=(--runtime-file "${RUNTIME_ABS}")
fi
if [[ -n "${APPIMAGE_UPDATE_INFO}" && "${APPIMAGE_UPDATE_INFO}" != "none" ]]; then
    if command -v zsyncmake >/dev/null 2>&1; then
        TOOL_ARGS+=(-u "${APPIMAGE_UPDATE_INFO}")
    else
        echo "Warning: zsyncmake not found; skipping embedded AppImage update info (.upd_info)." >&2
    fi
fi

# Resolve appimagetool before changing working directory so relative paths keep working.
if [[ -x "${APPIMAGETOOL}" ]]; then
    APPIMAGETOOL_BIN="$(readlink -f "${APPIMAGETOOL}")"
else
    APPIMAGETOOL_BIN="$(command -v "${APPIMAGETOOL}")"
fi

# Run appimagetool with extract-and-run when FUSE is unavailable (e.g. CI containers).
if [[ ! -e /dev/fuse ]]; then
    export APPIMAGE_EXTRACT_AND_RUN=1
fi

# Run inside OUT_DIR so appimagetool writes any generated .zsync file next to the AppImage.
(
    cd "${OUT_DIR}"
    ARCH=x86_64 "${APPIMAGETOOL_BIN}" "${TOOL_ARGS[@]}" "${APPDIR}" "${OUT_APPIMAGE_NAME}"
)
chmod 0755 "${OUT_APPIMAGE}"

echo "Built AppImage: ${OUT_APPIMAGE}"
ls -lh "${OUT_APPIMAGE}"*
