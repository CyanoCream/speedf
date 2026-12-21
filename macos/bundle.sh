#!/bin/sh
# Builds "Speedf.app" (universal: Apple Silicon + Intel) into target/.
# Usage: sh macos/bundle.sh            # universal
#        TARGETS=aarch64-apple-darwin sh macos/bundle.sh   # one architecture
set -eu
cd "$(dirname "$0")/.."

TARGETS="${TARGETS:-aarch64-apple-darwin x86_64-apple-darwin}"
BINS=""
for t in $TARGETS; do
    rustup target add "$t" >/dev/null
    cargo build --release --target "$t"
    BINS="$BINS target/$t/release/speedf"
done

APP="target/Speedf.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Frameworks" "$APP/Contents/Resources"
# shellcheck disable=SC2086
lipo -create -output "$APP/Contents/MacOS/speedf" $BINS
cp vendor/pdfium-mac/lib/libpdfium.dylib "$APP/Contents/Frameworks/"
cp macos/Info.plist "$APP/Contents/Info.plist"

# Ad-hoc signature so Gatekeeper on this Mac runs it; use a Developer ID to distribute.
codesign --force --deep --sign - "$APP"
echo "Built $APP"
