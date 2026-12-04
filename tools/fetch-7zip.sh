#!/usr/bin/env bash
#
# Refresh the 7-Zip console binaries in vendor/7zip/ that the app embeds to
# unpack downloaded archives (crates/app/build.rs picks the one for the
# target being built; src/extract/sevenzip.rs writes it out at run time).
#
# Downloads the official release archives from github.com/ip7z/7zip,
# checks them against the SHA-256 sums pinned below and copies out:
#   macos-arm64/7zz, macos-x64/7zz   from 7z<ver>-mac.tar.xz, -mac-x64.tar.xz
#   linux-arm64/7zz, linux-x64/7zz   the static 7zzs, so no libstdc++ is needed
#   windows-x64/7z.exe + 7z.dll      from the x64 installer (itself a 7z archive)
#   7zip-src.tar.xz                   7z<ver>-src.tar.xz, the source of them all,
#                                     which the LGPL has every package ship with them
#
# To move to a new 7-Zip release: set VERSION, run with --print-sums to see
# the new archives' sums, paste them below, run again.
#
# Needs curl, tar with xz, and a host that can run one of the binaries just
# fetched (macOS or Linux) to open the Windows installer.

set -euo pipefail

VERSION="26.06"
V="${VERSION//./}"
BASE="https://github.com/ip7z/7zip/releases/download/$VERSION"

sum_for() {
    case "$1" in
        "7z$V-mac.tar.xz") echo b6f17920b4240940461dac8ef4009891881ac44d2a5ead625ede2ec8472185dd ;;
        "7z$V-mac-x64.tar.xz") echo 3af68b124052da7fc2a246c96b0bea6a68bfee389baa788f4cead1a133445586 ;;
        "7z$V-linux-arm64.tar.xz") echo edcc408aacce77da5223728f2eceb5e9f6dc713b8a9df934ad21e2a7f7560627 ;;
        "7z$V-linux-x64.tar.xz") echo 2b539cf067b2ad48e1baa5093dbaa8818b73542d1222a0ffde9dc5f2922ea62e ;;
        "7z$V-x64.exe") echo 9b697f65ecc2d9b0152f5ee96d72dde522a7827690349d9307935dacf40f42ec ;;
        "7z$V-src.tar.xz") echo a4e374c8f864f51df48c2cfd0e1413ec3b2ea030deae852d6a655402ebb61ac4 ;;
        *) return 1 ;;
    esac
}

PRINT_SUMS=0
[ "${1:-}" = "--print-sums" ] && PRINT_SUMS=1

PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEST="$PROJECT_ROOT/vendor/7zip"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

sha256() {
    if command -v sha256sum >/dev/null; then
        sha256sum "$1" | cut -d' ' -f1
    else
        shasum -a 256 "$1" | cut -d' ' -f1
    fi
}

FILES=("7z$V-mac.tar.xz" "7z$V-mac-x64.tar.xz" "7z$V-linux-arm64.tar.xz" "7z$V-linux-x64.tar.xz" "7z$V-x64.exe" "7z$V-src.tar.xz")
for f in "${FILES[@]}"; do
    echo "Fetching $f"
    curl -fsSL -o "$WORK/$f" "$BASE/$f"
    got="$(sha256 "$WORK/$f")"
    if [ "$PRINT_SUMS" -eq 1 ]; then
        echo "  $got"
        continue
    fi
    want="$(sum_for "$f")"
    if [ "$got" != "$want" ]; then
        echo "Checksum mismatch for $f: got $got, want $want" >&2
        exit 1
    fi
done
[ "$PRINT_SUMS" -eq 0 ] || exit 0

unpack() { mkdir -p "$WORK/$2" && tar -xJf "$WORK/$1" -C "$WORK/$2"; }
unpack "7z$V-mac.tar.xz" mac
unpack "7z$V-mac-x64.tar.xz" mac-x64
unpack "7z$V-linux-arm64.tar.xz" linux-arm64
unpack "7z$V-linux-x64.tar.xz" linux-x64

# the Windows installer is a 7z archive: opened with this host's own build
case "$(uname -s)-$(uname -m)" in
    Darwin-arm64) HOST7Z="$WORK/mac/7zz" ;;
    Darwin-*) HOST7Z="$WORK/mac-x64/7zz" ;;
    Linux-aarch64 | Linux-arm64) HOST7Z="$WORK/linux-arm64/7zzs" ;;
    Linux-*) HOST7Z="$WORK/linux-x64/7zzs" ;;
    *) echo "Run this on macOS or Linux" >&2; exit 1 ;;
esac
mkdir -p "$WORK/win"
"$HOST7Z" x -y -bso0 -bsp0 -o"$WORK/win" "$WORK/7z$V-x64.exe" 7z.exe 7z.dll

rm -rf "$DEST/macos-arm64" "$DEST/macos-x64" "$DEST/linux-arm64" "$DEST/linux-x64" "$DEST/windows-x64"
mkdir -p "$DEST/macos-arm64" "$DEST/macos-x64" "$DEST/linux-arm64" "$DEST/linux-x64" "$DEST/windows-x64"
cp "$WORK/mac/7zz" "$DEST/macos-arm64/7zz"
cp "$WORK/mac-x64/7zz" "$DEST/macos-x64/7zz"
cp "$WORK/linux-arm64/7zzs" "$DEST/linux-arm64/7zz"
cp "$WORK/linux-x64/7zzs" "$DEST/linux-x64/7zz"
cp "$WORK/win/7z.exe" "$WORK/win/7z.dll" "$DEST/windows-x64/"
cp "$WORK/linux-x64/License.txt" "$DEST/License.txt"
cp "$WORK/7z$V-src.tar.xz" "$DEST/7zip-src.tar.xz"
chmod 755 "$DEST"/*/7zz
echo "$VERSION" > "$DEST/VERSION"
echo "7-Zip $VERSION is in $DEST"
