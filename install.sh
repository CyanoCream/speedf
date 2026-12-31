#!/bin/bash
# Installs Speedf on a Mac:
#   curl -fsSL https://raw.githubusercontent.com/CyanoCream/speedf/main/install.sh | bash
# Takes the latest GitHub release, in the build for this Mac's chip.
# SPEEDF_DIR=/some/folder installs elsewhere; SPEEDF_NO_OPEN=1 does not open the app.
set -euo pipefail

BASE=https://github.com/CyanoCream/speedf/releases/latest/download

fail() { echo "Gagal: $1" >&2; exit 1; }

tmp='' new=''
cleanup() {
    if [ -n "$new" ]; then rm -rf "$new"; fi
    if [ -n "$tmp" ]; then rm -rf "$tmp"; fi
}

# All in one function, so a download cut off halfway runs nothing.
main() {
    [ "$(uname -s)" = Darwin ] || fail "perintah ini hanya untuk Mac."
    local major zip sum dir app
    major=$(sw_vers -productVersion | cut -d. -f1)
    [ "$major" -ge 11 ] || fail "butuh macOS 11 atau lebih baru."
    # Asks the chip itself: uname says Intel in a Terminal that runs under Rosetta.
    if [ "$(sysctl -n hw.optional.arm64 2>/dev/null || true)" = 1 ]; then
        zip=Speedf-mac-apple-silicon.zip
    else
        zip=Speedf-mac-intel.zip
    fi
    dir=${SPEEDF_DIR:-/Applications}
    if [ ! -w "$dir" ]; then
        [ -z "${SPEEDF_DIR:-}" ] || fail "folder $dir tidak ada atau tidak bisa ditulisi."
        dir="$HOME/Applications"
        mkdir -p "$dir"
    fi
    app="$dir/Speedf.app"
    if pgrep -xq speedf; then
        fail "Speedf sedang terbuka. Tutup dulu, lalu jalankan perintah ini lagi."
    fi

    trap cleanup EXIT
    tmp=$(mktemp -d)
    echo "Mengunduh Speedf ($zip)..."
    curl -fsSL --retry 3 -o "$tmp/SHA256SUMS" "$BASE/SHA256SUMS" \
        || fail "unduhan terputus. Periksa internet, lalu coba lagi."
    curl -fL --retry 3 --progress-bar -o "$tmp/$zip" "$BASE/$zip" \
        || fail "unduhan terputus. Periksa internet, lalu coba lagi."
    sum=$(awk -v f="$zip" '$2 == f { print $1 }' "$tmp/SHA256SUMS")
    [ -n "$sum" ] && [ "$(shasum -a 256 "$tmp/$zip" | cut -d' ' -f1)" = "$sum" ] \
        || fail "berkas yang diunduh tidak cocok dengan aslinya, jadi tidak dipasang. Coba lagi."

    echo "Memasang..."
    ditto -x -k "$tmp/$zip" "$tmp/isi"
    codesign --verify --deep --strict "$tmp/isi/Speedf.app" || fail "isi aplikasi rusak, jadi tidak dipasang."
    # Copied in full first: the version already installed stays until the new one is ready.
    new="$dir/.speedf-baru.$$"
    ditto "$tmp/isi/Speedf.app" "$new"
    rm -rf "$app"
    mv "$new" "$app"

    echo "Selesai. Speedf ada di $dir."
    if [ -z "${SPEEDF_NO_OPEN:-}" ]; then open "$app"; fi
}

main
