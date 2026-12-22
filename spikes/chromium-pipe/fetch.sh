#!/bin/sh
# Throwaway spike: download the pinned ungoogled-chromium-macos release, check
# its published sha256, unpack Chromium.app into target/chromium-spike/.
# Nothing here is committed but this script.
set -eu

TAG="159.0.8154.107-1.1"
ASSET="ungoogled-chromium_${TAG}_arm64-macos.dmg"
# Published in the release notes and as the GitHub asset digest.
SHA256="a8317876f4aa44ea96097ad82989ac209b059c3055c84799a45126946d6539bb"
URL="https://github.com/ungoogled-software/ungoogled-chromium-macos/releases/download/${TAG}/${ASSET}"

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
OUT="$ROOT/target/chromium-spike"
mkdir -p "$OUT"

if [ ! -f "$OUT/$ASSET" ]; then
  curl --fail --location --proto '=https' --tlsv1.2 -o "$OUT/$ASSET.part" "$URL"
  mv "$OUT/$ASSET.part" "$OUT/$ASSET"
fi

echo "$SHA256  $OUT/$ASSET" | shasum -a 256 -c -

if [ ! -d "$OUT/Chromium.app" ]; then
  MOUNT="$(mktemp -d "${TMPDIR:-/tmp}/chromium-spike-mount.XXXXXX")"
  hdiutil attach -nobrowse -readonly -noautoopen -mountpoint "$MOUNT" "$OUT/$ASSET" >/dev/null
  ditto "$MOUNT/Chromium.app" "$OUT/Chromium.app"
  hdiutil detach "$MOUNT" >/dev/null
  rmdir "$MOUNT"
fi

echo "unpacked: $OUT/Chromium.app"
