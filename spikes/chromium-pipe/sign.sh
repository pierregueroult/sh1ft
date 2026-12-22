#!/bin/sh
# Throwaway spike: re-sign the unpacked Chromium.app inside-out, as a helper of
# a host bundle, with the entitlements of Chromium's own signing scripts
# (chrome/installer/mac/signing/parts.py, chrome/app/*.plist).
#
# Usage: sign.sh <host.app> [identity] [mode]
#   identity defaults to "-" (ad-hoc). The entitlement plists are written under
#   target/chromium-spike/entitlements/.
#   mode: `chromium` (default, parts.py as is), `no-runtime` (no hardened runtime,
#   no restrict), `dlv` (hardened runtime without restrict, plus
#   disable-library-validation on every component). Ad-hoc code has no Team ID:
#   in `chromium` mode the hardened runtime refuses to map the ad-hoc framework,
#   and `restrict` without library validation forbids dyld's @executable_path.
set -eu

HOST="$1"
IDENTITY="${2:--}"
MODE="${3:-chromium}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
OUT="$ROOT/target/chromium-spike"
SRC="$OUT/Chromium.app"
APP="$HOST/Contents/Helpers/Chromium.app"
ENT="$OUT/entitlements"
FW="$APP/Contents/Frameworks/Chromium Framework.framework"
HELPERS="$FW/Helpers"

# parts.py: FULL_HARDENED_RUNTIME_OPTIONS = restrict, library, runtime, kill;
# renderer and GPU helpers drop `library` (library validation vs. JIT).
FULL="restrict,library,runtime,kill"
JIT_OPTS="restrict,runtime,kill"
DLV=""
case "$MODE" in
  chromium) ;;
  no-runtime) FULL="kill"; JIT_OPTS="kill" ;;
  dlv) FULL="runtime,kill"; JIT_OPTS="runtime,kill"; DLV="<key>com.apple.security.cs.disable-library-validation</key><true/>" ;;
  *) echo "unknown mode $MODE" >&2; exit 2 ;;
esac

plist() {
  printf '%s\n' '<?xml version="1.0" encoding="UTF-8"?>' \
    '<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">' \
    '<plist version="1.0">' '<dict>' "$@" "$DLV" '</dict>' '</plist>'
}

mkdir -p "$ENT" "$HOST/Contents/Helpers"
# chrome/app/app-entitlements.plist (non-branded build).
plist '<key>com.apple.security.device.audio-input</key><true/>' \
  '<key>com.apple.security.device.bluetooth</key><true/>' \
  '<key>com.apple.security.device.camera</key><true/>' \
  '<key>com.apple.security.device.print</key><true/>' \
  '<key>com.apple.security.device.usb</key><true/>' \
  '<key>com.apple.security.personal-information.location</key><true/>' \
  '<key>com.apple.security.personal-information.photos-library</key><true/>' > "$ENT/app.plist"
# chrome/app/helper-renderer-entitlements.plist and helper-gpu-entitlements.plist.
plist '<key>com.apple.security.cs.allow-jit</key><true/>' > "$ENT/jit.plist"
# Components Chromium signs without entitlements (empty unless `dlv`).
plist > "$ENT/plain.plist"
for f in "$ENT"/*.plist; do plutil -lint -s "$f"; done

rm -rf "$APP"
ditto "$SRC" "$APP"
xattr -cr "$APP"

sign() { codesign --force --timestamp=none --sign "$IDENTITY" "$@"; }

# Inside-out: libraries, helper tools, helper apps, framework, then the app.
for lib in "$FW"/Libraries/*.dylib; do sign "$lib"; done
for tool in chrome_crashpad_handler app_mode_loader web_app_shortcut_copier; do
  sign --options "$FULL" --entitlements "$ENT/plain.plist" "$HELPERS/$tool"
done
for helper in "$HELPERS"/*.app; do
  case "$helper" in
    *Renderer\).app|*GPU\).app) sign --options "$JIT_OPTS" --entitlements "$ENT/jit.plist" "$helper" ;;
    *) sign --options "$FULL" --entitlements "$ENT/plain.plist" "$helper" ;;
  esac
done
sign "$FW"
sign --options "$FULL" --entitlements "$ENT/app.plist" "$APP"
codesign --verify --deep --strict "$APP"
echo "signed: $APP ($IDENTITY, mode $MODE, options $FULL)"
