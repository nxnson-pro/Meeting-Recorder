#!/bin/zsh
# Build mr-rec as a signed .app (target/MRRec.app) so macOS attributes mic + system-audio
# permissions to it. Usage: crates/mr-rec/macos/build-app.sh [signing-identity-sha1]
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
IDENTITY="${1:-EAADFBD1CDB0936C9F318185AAF02A69627D7615}"
APP="$ROOT/target/MRRec.app"
export PATH=/opt/homebrew/opt/rustup/bin:/opt/homebrew/bin:$PATH
cargo build --release -p mr-rec --manifest-path "$ROOT/Cargo.toml"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS"
cp "$ROOT/target/release/mr-rec" "$APP/Contents/MacOS/mr-rec"
cp "$ROOT/crates/mr-rec/macos/Info.plist" "$APP/Contents/Info.plist"
codesign --force --options runtime --sign "$IDENTITY" \
  --entitlements "$ROOT/crates/mr-rec/macos/mr-rec.entitlements" "$APP"
codesign --verify "$APP"
echo "built $APP"
