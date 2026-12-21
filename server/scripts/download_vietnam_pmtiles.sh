#!/usr/bin/env bash
set -euo pipefail

# Extracts the latest self-hosted Vietnam vector map (PMTiles) from Protomaps daily builds
# using HTTP range requests (downloads only Vietnam ~100-200 MB, NOT the 120 GB planet file!).
#
# Usage:
#   ./download_vietnam_pmtiles.sh [OUTPUT_PATH]

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TILES_DIR="${SCRIPT_DIR}/../tiles"
OUT_FILE="${1:-${TILES_DIR}/vietnam.pmtiles}"
# Default bbox covers Vietnam mainland + East Sea + Hoang Sa & Truong Sa archipelagos
BBOX="${BBOX:-102.0,6.0,118.0,23.6}"

mkdir -p "$(dirname "${OUT_FILE}")"

PMTILES_BIN="$(command -v pmtiles || true)"
if [ -z "${PMTILES_BIN}" ]; then
  ARCH="$(uname -m)"
  case "${ARCH}" in
    x86_64|amd64) ARCH_SUFFIX="Linux_x86_64" ;;
    aarch64|arm64) ARCH_SUFFIX="Linux_arm64" ;;
    *) echo "Unsupported arch: ${ARCH}" && exit 1 ;;
  esac

  PMTILES_VER="1.31.2"
  TMP_DIR="$(mktemp -d)"
  trap 'rm -rf "${TMP_DIR}"' EXIT
  echo "==> Downloading go-pmtiles v${PMTILES_VER} (${ARCH_SUFFIX})..."
  curl -fsSL "https://github.com/protomaps/go-pmtiles/releases/download/v${PMTILES_VER}/go-pmtiles_${PMTILES_VER}_${ARCH_SUFFIX}.tar.gz" \
    | tar -xz -C "${TMP_DIR}" pmtiles
  PMTILES_BIN="${TMP_DIR}/pmtiles"
fi

echo "==> Fetching latest Protomaps daily build key..."
LATEST_KEY="$(curl -fsSL https://build-metadata.protomaps.dev/builds.json | grep -oE '"key":"[0-9]+\.pmtiles"' | tail -n 1 | cut -d'"' -f4)"
if [ -z "${LATEST_KEY}" ]; then
  echo "ERROR: Could not resolve latest Protomaps build key." >&2
  exit 1
fi

SRC_URL="https://build.protomaps.com/${LATEST_KEY}"
TMP_OUT="${OUT_FILE}.tmp"

echo "==> Extracting Vietnam (${BBOX}) from ${SRC_URL}"
echo "==> Output: ${OUT_FILE}"
"${PMTILES_BIN}" extract "${SRC_URL}" "${TMP_OUT}" --bbox="${BBOX}" --maxzoom=15
mv "${TMP_OUT}" "${OUT_FILE}"

echo "==> Done! Self-hosted Vietnam vector map ready:"
ls -lh "${OUT_FILE}"
