#!/usr/bin/env bash
#
# Packages a Linux release binary as a .deb and as an AppImage, next to the
# .tar.gz the deploy scripts already make:
#
#   <out>/domloader_<version>_<amd64|arm64>.deb
#   <out>/DomLoader-<version>-<x86_64|aarch64>.AppImage
#
# Runs inside the Containerfile builder image (dpkg-deb, mksquashfs,
# readelf), with the checkout at /workspace: deploy.sh, deploy_all.sh and
# deploy_all.ps1 call it through the container. Neither package needs a
# tool on the host.
#
# The AppImage is put together by hand rather than with appimagetool, so
# that both arches can be made on either one: the AppImage type 2 runtime
# for the target arch (a static ELF from github.com/AppImage/type2-runtime,
# pinned below and cached in <build dir>/appimage-runtime) followed by a
# squashfs of the AppDir. The runtime needs FUSE on the machine it runs on,
# as every AppImage does; without it, `--appimage-extract-and-run` works.
#
# Both carry the same files as the .tar.gz: the binary, the desktop entry
# and icons from assets/linux/, README, LICENSE, LICENSE-7zip.txt,
# 7zip-src.tar.xz and THIRD-PARTY-LICENSES.txt.
#
# Usage: tools/package-linux.sh <x64|arm64> <binary> <version> <out dir>

set -euo pipefail

if [ "$#" -ne 4 ]; then
    echo "Usage: $0 <x64|arm64> <binary> <version> <out dir>" >&2
    exit 1
fi
ARCH="$1"
BIN="$2"
VERSION="$3"
OUT="$4"

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LINUX_ASSETS="$ROOT/assets/linux"
CACHE="${APPIMAGE_RUNTIME_CACHE:-/build/appimage-runtime}"

# Pinned AppImage runtime: to move to a newer release, set the tag and the
# sums of its runtime-x86_64 and runtime-aarch64.
RUNTIME_TAG="20251108"
case "$ARCH" in
    x64)
        DEB_ARCH="amd64"
        APPIMAGE_ARCH="x86_64"
        RUNTIME_SUM="2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"
        ;;
    arm64)
        DEB_ARCH="arm64"
        APPIMAGE_ARCH="aarch64"
        RUNTIME_SUM="00cbdfcf917cc6c0ff6d3347d59e0ca1f7f45a6df1a428a0d6d8a78664d87444"
        ;;
    *)
        echo "Unknown arch '$ARCH': expected x64 or arm64" >&2
        exit 1
        ;;
esac

[ -f "$BIN" ] || { echo "Error: $BIN not found" >&2; exit 1; }
mkdir -p "$OUT"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# The files that go with the binary, under <prefix>/: the program, its
# desktop entry and icons, and its documentation and licenses.
install_tree() {
    local prefix="$1"
    install -Dm755 "$BIN" "$prefix/bin/domloader"
    install -Dm644 "$LINUX_ASSETS/domloader.desktop" "$prefix/share/applications/domloader.desktop"
    local size
    for size in 48 128 256 512; do
        install -Dm644 "$LINUX_ASSETS/domloader-$size.png" \
            "$prefix/share/icons/hicolor/${size}x${size}/apps/domloader.png"
    done
    local doc="$prefix/share/doc/domloader"
    install -Dm644 "$ROOT/README.md" "$doc/README.md"
    install -Dm644 "$ROOT/LICENSE" "$doc/LICENSE"
    install -Dm644 "$ROOT/vendor/7zip/License.txt" "$doc/LICENSE-7zip.txt"
    install -Dm644 "$ROOT/vendor/7zip/7zip-src.tar.xz" "$doc/7zip-src.tar.xz"
    install -Dm644 "$ROOT/THIRD-PARTY-LICENSES.txt" "$doc/THIRD-PARTY-LICENSES.txt"
}

# ---------------------------------------------------------------- .deb

DEB_ROOT="$WORK/deb"
install_tree "$DEB_ROOT/usr"
# Debian's place for the license summary; the full texts sit beside it
cat >"$DEB_ROOT/usr/share/doc/domloader/copyright" <<'EOF'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: DomLoader
Source: https://github.com/ceofraud/DomLoader

Files: *
Copyright: DomLoader contributors
License: GPL-3.0-or-later
 On Debian systems, the full text of the GNU General Public License
 version 3 can be found in /usr/share/common-licenses/GPL-3, and in
 /usr/share/doc/domloader/LICENSE.

Files: usr/bin/domloader
Copyright: 1999-2026 Igor Pavlov (the 7-Zip built into the program)
License: LGPL-2.1-or-later with unRAR restriction, BSD-2-Clause, BSD-3-Clause
 See /usr/share/doc/domloader/LICENSE-7zip.txt; the source of this 7-Zip
 is /usr/share/doc/domloader/7zip-src.tar.xz. The Rust libraries compiled
 into the program, and their licenses, are listed in
 /usr/share/doc/domloader/THIRD-PARTY-LICENSES.txt.
EOF

# The newest glibc symbol version the binary asks for is the oldest libc6
# it runs with. The windowing, input and graphics libraries (wgpu draws
# through EGL or Vulkan) are loaded at run time rather than linked, so they
# don't show up here: they are listed by hand (any desktop has them, but a
# minimal install may not).
GLIBC_MIN="$(readelf -V --wide "$BIN" | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -uV | tail -1)"
[ -n "$GLIBC_MIN" ] || { echo "Error: no glibc version found in $BIN" >&2; exit 1; }
SIZE_KB="$(du -sk "$DEB_ROOT/usr" | cut -f1)"

mkdir -p "$DEB_ROOT/DEBIAN"
cat >"$DEB_ROOT/DEBIAN/control" <<EOF
Package: domloader
Version: $VERSION
Architecture: $DEB_ARCH
Maintainer: ceofraud <ceofraud@users.noreply.github.com>
Installed-Size: $SIZE_KB
Depends: libc6 (>= $GLIBC_MIN), libgcc-s1, libxkbcommon0, libegl1 | libvulkan1, libwayland-client0 | libx11-6
Recommends: libegl-mesa0 | mesa-vulkan-drivers, libxkbcommon-x11-0, libwayland-cursor0, libwayland-egl1, libxcursor1, libxi6, libxrandr2, xdg-desktop-portal
Section: net
Priority: optional
Homepage: https://github.com/ceofraud/DomLoader
Description: XDCC downloader: search packs and download them over IRC/DCC
 DomLoader searches several XDCC search engines at once, picks the bot
 most likely to send a file and downloads it over IRC/DCC, with no IRC
 client to set up. It joins the channels a network requires, waits out
 bot queues, resumes interrupted downloads and unpacks finished archives
 with the 7-Zip built into it.
EOF

DEB="$OUT/domloader_${VERSION}_${DEB_ARCH}.deb"
rm -f "$DEB"
dpkg-deb --root-owner-group -Zxz --build "$DEB_ROOT" "$DEB" >/dev/null
echo "Packaged: $DEB (libc6 >= $GLIBC_MIN)"

# ------------------------------------------------------------ AppImage

RUNTIME="$CACHE/runtime-$APPIMAGE_ARCH-$RUNTIME_TAG"
if [ ! -f "$RUNTIME" ] || [ "$(sha256sum "$RUNTIME" | cut -d' ' -f1)" != "$RUNTIME_SUM" ]; then
    mkdir -p "$CACHE"
    echo "Fetching the AppImage runtime $RUNTIME_TAG for $APPIMAGE_ARCH"
    curl -fsSL -o "$RUNTIME.part" \
        "https://github.com/AppImage/type2-runtime/releases/download/$RUNTIME_TAG/runtime-$APPIMAGE_ARCH"
    got="$(sha256sum "$RUNTIME.part" | cut -d' ' -f1)"
    if [ "$got" != "$RUNTIME_SUM" ]; then
        rm -f "$RUNTIME.part"
        echo "Checksum mismatch for runtime-$APPIMAGE_ARCH: got $got, want $RUNTIME_SUM" >&2
        exit 1
    fi
    mv "$RUNTIME.part" "$RUNTIME"
fi

APPDIR="$WORK/DomLoader.AppDir"
install_tree "$APPDIR/usr"
# what the runtime and desktop integration tools look for at the top
cp "$LINUX_ASSETS/domloader.desktop" "$APPDIR/domloader.desktop"
cp "$LINUX_ASSETS/domloader-256.png" "$APPDIR/domloader.png"
cp "$LINUX_ASSETS/domloader-256.png" "$APPDIR/.DirIcon"
cat >"$APPDIR/AppRun" <<'EOF'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/domloader" "$@"
EOF
chmod 755 "$APPDIR/AppRun"

APPIMAGE="$OUT/DomLoader-$VERSION-$APPIMAGE_ARCH.AppImage"
rm -f "$APPIMAGE"
# no xattrs: a bind mount from a podman VM tags every file with SELinux ones
mksquashfs "$APPDIR" "$WORK/app.squashfs" -root-owned -no-xattrs -noappend -comp zstd -quiet >/dev/null
cat "$RUNTIME" "$WORK/app.squashfs" >"$APPIMAGE"
chmod 755 "$APPIMAGE"
echo "Packaged: $APPIMAGE"
