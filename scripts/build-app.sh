#!/bin/bash
# Build build/Tourbillon.app: Rust core (staticlib) + Swift/AppKit UI.
#   scripts/build-app.sh            release build, ad-hoc signed
#   SIGN_IDENTITY="Apple Development: …" scripts/build-app.sh
#       sign with a real identity instead (Accessibility permission then
#       survives rebuilds; ad-hoc signatures change with every build).
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$PWD
APP=$ROOT/build/Tourbillon.app
ARCH=$(uname -m)

echo "==> cargo build --release"
cargo build --release --lib --bin tourbillon-keys --bin tourbillon

echo "==> swiftc"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
swiftc -O -swift-version 5 \
  -target "$ARCH-apple-macos14.0" \
  -import-objc-header macos/tourbillon.h \
  macos/Sources/*.swift \
  -L target/release -ltourbillon \
  -framework AppKit -framework SwiftUI -framework Carbon -framework ApplicationServices \
  -framework CoreGraphics -framework CoreFoundation -framework IOKit -framework QuartzCore \
  -framework ServiceManagement -framework Security \
  -lIOReport \
  -Xlinker -dead_strip \
  -o "$APP/Contents/MacOS/Tourbillon"

cp macos/Info.plist "$APP/Contents/Info.plist"
# The `tourbillon` CLI (`tourbillon watch`); Settings › Performance links it
# into ~/.local/bin. Helpers/, not MacOS/: "tourbillon" and "Tourbillon"
# collide on a case-insensitive volume.
mkdir -p "$APP/Contents/Helpers"
cp target/release/tourbillon "$APP/Contents/Helpers/tourbillon"
if [ -f macos/Resources/AppIcon.icns ]; then cp macos/Resources/AppIcon.icns "$APP/Contents/Resources/"; fi

echo "==> codesign"
codesign --force --sign "${SIGN_IDENTITY:--}" --identifier com.wabarurse.tourbillon.cli \
  --timestamp=none "$APP/Contents/Helpers/tourbillon"
codesign --force --sign "${SIGN_IDENTITY:--}" --identifier com.wabarurse.tourbillon \
  --timestamp=none "$APP"
codesign --verify --verbose=1 "$APP"
echo "built $APP"
