#!/bin/sh
# Builds one "Speedf.app" per architecture, plus the zips for a GitHub release:
#   target/apple-silicon/Speedf.app   dist/Speedf-mac-apple-silicon.zip
#   target/intel/Speedf.app           dist/Speedf-mac-intel.zip
#   dist/SHA256SUMS                   (checked by install.sh)
# Usage: sh macos/bundle.sh            # both
#        TARGETS=aarch64-apple-darwin sh macos/bundle.sh   # one architecture
set -eu
cd "$(dirname "$0")/.."

export MACOSX_DEPLOYMENT_TARGET=11.0
TARGETS="${TARGETS:-aarch64-apple-darwin x86_64-apple-darwin}"
FLAGS=""
for t in $TARGETS; do
    rustup target add "$t" >/dev/null
    FLAGS="$FLAGS --target $t"
done
# shellcheck disable=SC2086
cargo build --locked --release $FLAGS

mkdir -p dist
ZIPS=""
for t in $TARGETS; do
    case "$t" in
        aarch64-apple-darwin) name=apple-silicon arch=arm64 ;;
        x86_64-apple-darwin) name=intel arch=x86_64 ;;
        *) echo "Unknown target: $t" >&2; exit 1 ;;
    esac
    APP="target/$name/Speedf.app"
    ZIP="Speedf-mac-$name.zip"
    rm -rf "$APP" "dist/$ZIP"
    mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Frameworks" "$APP/Contents/Resources/licenses"
    cp "target/$t/release/speedf" "$APP/Contents/MacOS/speedf"
    # The vendored PDFium is universal; keep only this architecture.
    lipo vendor/pdfium-mac/lib/libpdfium.dylib -thin "$arch" -output "$APP/Contents/Frameworks/libpdfium.dylib"
    cp macos/Info.plist "$APP/Contents/Info.plist"
    cp vendor/pdfium-mac/licenses/* assets/Phosphor-LICENSE-MIT.txt "$APP/Contents/Resources/licenses/"

    # Ad-hoc signature: enough for install.sh, but a zip downloaded with a browser
    # is blocked by Gatekeeper until it has a Developer ID signature and notarisation.
    codesign --force --sign - "$APP/Contents/Frameworks/libpdfium.dylib"
    codesign --force --sign - "$APP"
    ditto -c -k --norsrc --keepParent "$APP" "dist/$ZIP"
    ZIPS="$ZIPS $ZIP"
    echo "Built $APP and dist/$ZIP"
done
# shellcheck disable=SC2086
(cd dist && shasum -a 256 $ZIPS > SHA256SUMS)
