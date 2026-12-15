#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
#
# Linux release / local build script for Wispr Bro.
# Builds the pinned `llama-server` sidecar, then runs `tauri build` with the
# fork config overlay (`src-tauri/tauri.fork.conf.json`).
#
# Usage:
#   scripts/wb-release/linux.sh [--bundles appimage,deb] [--no-bundle]

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "${ROOT}"

BUNDLES=""
NO_BUNDLE=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --bundles)
      BUNDLES="$2"
      shift 2
      ;;
    --no-bundle)
      NO_BUNDLE=1
      shift
      ;;
    -h | --help)
      sed -n '2,12p' "$0"
      exit 0
      ;;
    *)
      echo "linux.sh: unknown option: $1" >&2
      exit 2
      ;;
  esac
done

# Arch Linux ships OpenSSL 4.x as default and openssl-3 side-by-side.
if [[ -z "${OPENSSL_LIB_DIR:-}" && -d /usr/lib/openssl-3 && -d /usr/include/openssl-3 ]]; then
  export OPENSSL_LIB_DIR=/usr/lib/openssl-3
  export OPENSSL_INCLUDE_DIR=/usr/include/openssl-3
fi

# Fall back to CPU-only transcribe-cpp when vulkan-headers are not installed.
if [[ -z "${TRANSCRIBE_CMAKE_ARGS:-}" && ! -f /usr/include/vulkan/vulkan.h && ! -f /usr/local/include/vulkan/vulkan.h ]]; then
  export TRANSCRIBE_CMAKE_ARGS="-DTRANSCRIBE_VULKAN=OFF"
fi

echo "linux.sh: building llama-server sidecar..."
./ci/llama-server/build.sh --if-missing

# Updater artifacts are signed with TAURI_SIGNING_PRIVATE_KEY. Without that key
# tauri exits 1 with "A public key has been found, but no private key", after it
# has already written the deb and the AppImage, because the fork config carries
# an updater pubkey and createUpdaterArtifacts is on. There is nothing to sign
# with here, so skip the updater artifacts and keep the bundles.
ARGS=(--config src-tauri/tauri.fork.conf.json)
if [[ -z "${TAURI_SIGNING_PRIVATE_KEY:-}" ]]; then
  ARGS+=(--config src-tauri/tauri.noupdater.conf.json)
fi
if [[ "${NO_BUNDLE}" -eq 1 ]]; then
  ARGS+=(--no-bundle)
elif [[ -n "${BUNDLES}" ]]; then
  ARGS+=(--bundles "${BUNDLES}")
fi

echo "linux.sh: running tauri build ${ARGS[*]}..."
bunx tauri build "${ARGS[@]}"
