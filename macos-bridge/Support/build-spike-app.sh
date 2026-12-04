#!/bin/zsh
# Build tap-spike as a signed .app so macOS attributes the audio-capture permission to it.
# Usage: Support/build-spike-app.sh [signing-identity-sha1]
set -euo pipefail
cd "$(dirname "$0")/.."
IDENTITY="${1:-EAADFBD1CDB0936C9F318185AAF02A69627D7615}"
APP=.build/MRTapSpike.app

swift build -c release
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp .build/release/tap-spike "$APP/Contents/MacOS/tap-spike"
cp Support/TapSpike-Info.plist "$APP/Contents/Info.plist"
codesign --force --options runtime --sign "$IDENTITY" \
  --entitlements Support/TapSpike.entitlements "$APP"
codesign --verify --verbose=2 "$APP"
echo "built $APP"
