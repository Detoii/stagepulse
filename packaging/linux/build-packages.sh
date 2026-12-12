#!/usr/bin/env bash
set -euo pipefail

# Builds Linux distribution artifacts for StagePulse into dist/linux/:
#   - .deb, .rpm, .pkg.tar.zst (via nfpm)
#   - .AppImage (via packaging/linux/build-appimage.sh)
#   - standalone RBR plugin ZIP and udev rules
#   - SHA256SUMS.txt

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
OUT_DIR="${OUT_DIR:-${REPO_ROOT}/dist/linux}"
NFPM_BIN="${NFPM:-nfpm}"
BUILD_CARGO=0
SKIP_NFPM=0
SKIP_APPIMAGE=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --version)
            STAGEPULSE_VERSION="$2"
            shift 2
            ;;
        --build)
            BUILD_CARGO=1
            shift
            ;;
        --skip-nfpm)
            SKIP_NFPM=1
            shift
            ;;
        --skip-appimage)
            SKIP_APPIMAGE=1
            shift
            ;;
        -h|--help)
            cat << 'EOF'
Usage: packaging/linux/build-packages.sh [options]
  --version X.Y.Z   Override package version (default: workspace version in Cargo.toml)
  --build           Run cargo build --locked --release --bin stagepulse first
  --skip-nfpm       Skip .deb / .rpm / .pkg.tar.zst packaging
  --skip-appimage   Skip AppImage packaging
EOF
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            exit 1
            ;;
    esac
done

cd "${REPO_ROOT}"

if [[ -z "${STAGEPULSE_VERSION:-}" ]]; then
    STAGEPULSE_VERSION="$(sed -nE 's/^version[[:space:]]*=[[:space:]]*"([^"]+)"/\1/p' "${REPO_ROOT}/Cargo.toml" | head -n 1)"
fi
export STAGEPULSE_VERSION="${STAGEPULSE_VERSION#v}"

echo "=== Packaging StagePulse v${STAGEPULSE_VERSION} for Linux (x86_64) ==="

if [[ "${BUILD_CARGO}" -eq 1 || ! -x "${REPO_ROOT}/target/release/stagepulse" ]]; then
    echo "Building release binary..."
    cargo build --locked --release --bin stagepulse
fi

PLUGIN_DLL="${REPO_ROOT}/plugins/rbr-stagepulse/dist/StagePulse Plugin.dll"
if [[ ! -f "${PLUGIN_DLL}" ]]; then
    echo "Building 32-bit RBR FFB plugin DLL..."
    bash "${REPO_ROOT}/plugins/rbr-stagepulse/build.sh"
fi

mkdir -p "${OUT_DIR}"
python3 packaging/notices.py linux

if [[ "${SKIP_NFPM}" -eq 0 ]]; then
    if ! command -v "${NFPM_BIN}" >/dev/null 2>&1 && [[ ! -x "${NFPM_BIN}" ]]; then
        echo "Error: nfpm not found (set NFPM=/path/to/nfpm, install nfpm, or pass --skip-nfpm)." >&2
        exit 1
    fi

    echo "Building .deb, .rpm, and .pkg.tar.zst via nfpm..."
    "${NFPM_BIN}" package -f "${SCRIPT_DIR}/nfpm.yaml" -p deb \
        -t "${OUT_DIR}/stagepulse_${STAGEPULSE_VERSION}_amd64.deb"
    "${NFPM_BIN}" package -f "${SCRIPT_DIR}/nfpm.yaml" -p rpm \
        -t "${OUT_DIR}/stagepulse-${STAGEPULSE_VERSION}-1.x86_64.rpm"
    "${NFPM_BIN}" package -f "${SCRIPT_DIR}/nfpm.yaml" -p archlinux \
        -t "${OUT_DIR}/stagepulse-${STAGEPULSE_VERSION}-1-x86_64.pkg.tar.zst"
fi

if [[ "${SKIP_APPIMAGE}" -eq 0 ]]; then
    echo "Building AppImage..."
    STAGEPULSE_NOTICES="${REPO_ROOT}/target/linux/THIRD-PARTY-NOTICES.txt" \
        OUT_DIR="${OUT_DIR}" STAGEPULSE_VERSION="${STAGEPULSE_VERSION}" \
        bash "${SCRIPT_DIR}/build-appimage.sh"
fi

# Retire the loose DLL from earlier runs before hashing release assets.
rm -f "${OUT_DIR}/StagePulse Plugin.dll"
python3 -m zipfile -c "${OUT_DIR}/StagePulse-${STAGEPULSE_VERSION}-rbr-plugin.zip" "${PLUGIN_DLL}" LICENSE
install -m 0644 "${REPO_ROOT}/packaging/70-stagepulse-dualsense.rules" "${OUT_DIR}/70-stagepulse-dualsense.rules"

(
    cd "${OUT_DIR}"
    rm -f SHA256SUMS.txt
    sha256sum -- * > SHA256SUMS.txt
)

echo "=== Linux artifacts in ${OUT_DIR} ==="
ls -lh "${OUT_DIR}"
