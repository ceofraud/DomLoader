#!/usr/bin/env bash
#
# Build a production-ready macOS or Linux release of DomLoader and package it.
#
# Creates <build dir>/dist/DomLoader-<version>-<os>-<arch>/ (and a matching
# archive), in build/ in the checkout (see tools/build-env.sh):
#   macOS: DomLoader.app (tools/build-macos-app.sh), ad-hoc signed so Gatekeeper doesn't flag it as damaged on
#          the machine that built it (redistribution needs a Developer ID
#          signature + notarization, not attempted here) + README.md
#   Linux: DomLoader binary + README.md, also as a .deb and an AppImage
#          (tools/package-linux.sh)
#   each with LICENSE, LICENSE-7zip.txt, 7zip-src.tar.xz (7-Zip's source)
#   and THIRD-PARTY-LICENSES.txt
#
# Both compile inside the Containerfile builder image (podman preferred,
# docker fallback), so the host needs neither Rust nor the GUI toolkit's dev
# headers; macOS cross-compiles against a copy of the host's SDK and bundles,
# signs and archives with the host's own tools.
#
# Pipeline: (--clean) -> test gate -> release build -> binary/arch check
# -> assemble package -> (macOS: ad-hoc codesign) -> archive, mirroring
# run.sh. The test gate runs in the container on Linux, also on a Mac (the
# image can build macOS binaries but not run them). Mirrors deploy.ps1, the
# Windows equivalent.
#
# Usage:
#   ./deploy.sh
#   ./deploy.sh --skip-tests   # fast build-only package
#
# Flags:
#   --skip-build   Skip the build; package whatever release binaries are already built
#                  (deploy_all.sh builds every target in one cargo run, then packages
#                  macOS with this).
#   --clean        Start from an empty target dir instead of building incrementally (ignored with --skip-build).
#   --skip-tests   Skip the pre-build test gate (cargo test, live-network tests excluded).
#   --skip-zip     Assemble the folder/.app but do not create the archive.
#   --no-sign      Skip ad-hoc codesigning of the .app bundles (macOS only).
#   --keep-version Leave version.json at the version just built instead of
#                  moving it to the next patch (deploy_all.sh passes this and
#                  advances once for all its targets).

set -euo pipefail

SKIP_BUILD=0
SKIP_TESTS=0
SKIP_ZIP=0
NO_SIGN=0
CLEAN=0
KEEP_VERSION=0

for arg in "$@"; do
    case "$arg" in
        --skip-build) SKIP_BUILD=1 ;;
        --skip-tests) SKIP_TESTS=1 ;;
        --skip-zip) SKIP_ZIP=1 ;;
        --no-sign) NO_SIGN=1 ;;
        --clean) CLEAN=1 ;;
        --keep-version) KEEP_VERSION=1 ;;
        *)
            echo "Unknown argument: $arg" >&2
            echo "Usage: $0 [--skip-build] [--skip-tests] [--skip-zip] [--no-sign] [--clean] [--keep-version]" >&2
            exit 1
            ;;
    esac
done

PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
echo "Project root : $PROJECT_ROOT"
# shellcheck source=tools/build-env.sh
. "$PROJECT_ROOT/tools/build-env.sh"
echo "Build dir    : $DOMLOADER_BUILD_DIR"
trap sweep_checkout_build_dirs EXIT

HOST_OS="$(uname -s)"
PACKAGE="domloader"

# Single source of truth for the shipped version: also read by run.sh and
# copied into Cargo.toml, so CARGO_PKG_VERSION in the binary matches and the packaged archive name and the binary's own
# reported version always match.
prepare_version
echo "Version      : $VERSION"

UNAME_ARCH="$(uname -m)"
case "$UNAME_ARCH" in
    arm64|aarch64) ARCH_LABEL="arm64" ;;
    x86_64) ARCH_LABEL="x64" ;;
    *) ARCH_LABEL="$UNAME_ARCH" ;;
esac

if [ "$HOST_OS" = "Darwin" ]; then
    OS_LABEL="macos"
else
    OS_LABEL="linux"
fi

APP_NAME="DomLoader-$VERSION-$OS_LABEL-$ARCH_LABEL"
DIST_DIR="$DIST_ROOT/$APP_NAME"
if [ "$HOST_OS" = "Darwin" ]; then
    RELEASE_EXE="$CONTAINER_TARGET_DIR/$(macos_triple)/release/DomLoader"
    BUILT_APP="$DOMLOADER_BUILD_DIR/macos-app/DomLoader.app"
else
    RELEASE_EXE="$CONTAINER_TARGET_DIR/release/DomLoader"
fi

if [ "$HOST_OS" = "Darwin" ]; then
    ZIP_PATH="$DIST_ROOT/$APP_NAME.zip"
else
    ZIP_PATH="$DIST_ROOT/$APP_NAME.tar.gz"
fi

if [ "$SKIP_BUILD" -eq 0 ] || [ "$SKIP_TESTS" -eq 0 ]; then
    require_container
fi

# Releases build incrementally: cargo's fingerprints already rebuild whatever changed, and the package copies only the binaries
# just checked below. --clean starts from an empty target dir anyway.
if [ "$SKIP_BUILD" -eq 0 ] && [ "$CLEAN" -eq 1 ]; then
    echo
    clean_container
    if [ "$HOST_OS" = "Darwin" ]; then
        echo "Cleaning $DOMLOADER_BUILD_DIR/macos-app"
        rm -rf "$DOMLOADER_BUILD_DIR/macos-app"
    fi
fi

if [ "$SKIP_TESTS" -eq 0 ]; then
    echo
    echo "Running test gate (cargo test --workspace)..."
    container_run cargo test --workspace
    echo "Test gate passed."
fi

if [ "$SKIP_BUILD" -eq 0 ]; then
    echo
    if [ "$HOST_OS" = "Darwin" ]; then
        echo "Building release (tools/build-macos-app.sh --release --locked)..."
        bash "$PROJECT_ROOT/tools/build-macos-app.sh" --release --locked
    else
        echo "Building release (cargo build -p $PACKAGE --release --locked)..."
        container_run cargo build -p "$PACKAGE" --release --locked
    fi
    echo "Build finished."
else
    echo
    echo "Skipping build (using existing $RELEASE_EXE)."
    if [ "$HOST_OS" = "Darwin" ]; then
        # the bundle may hold a debug run.sh build: wrap the release binary
        bash "$PROJECT_ROOT/tools/build-macos-app.sh" --release --no-build
    fi
fi

if [ ! -f "$RELEASE_EXE" ]; then
    echo "Error: built binary not found at $RELEASE_EXE. Run without --skip-build." >&2
    exit 1
fi

if [ "$HOST_OS" = "Darwin" ]; then
    FILE_INFO="$(file -b "$RELEASE_EXE")"
    case "$FILE_INFO" in
        *Mach-O*) ;;
        *) echo "Error: $RELEASE_EXE is not a Mach-O executable ($FILE_INFO)." >&2; exit 1 ;;
    esac
    if command -v lipo >/dev/null 2>&1; then
        BIN_ARCHS="$(lipo -archs "$RELEASE_EXE" 2>/dev/null || true)"
        case " $BIN_ARCHS " in
            *" $UNAME_ARCH "*) ;;
            *)
                echo "Error: expected a $UNAME_ARCH binary, lipo reports archs: $BIN_ARCHS" >&2
                exit 1
                ;;
        esac
    fi
else
    FILE_INFO="$(file -b "$RELEASE_EXE")"
    case "$FILE_INFO" in
        *ELF*) ;;
        *) echo "Error: $RELEASE_EXE is not an ELF executable ($FILE_INFO)." >&2; exit 1 ;;
    esac
fi
SIZE_MB="$(du -m "$RELEASE_EXE" | cut -f1)"
echo "Binary OK: $RELEASE_EXE (${SIZE_MB} MB)."

if command -v pgrep >/dev/null 2>&1; then
    for pid in $(pgrep -f "$DIST_DIR/" 2>/dev/null || true); do
        echo "Stopping running DomLoader (pid $pid) to release file locks..."
        kill "$pid" 2>/dev/null || true
    done
fi

rm -rf "$DIST_DIR"

if [ "$HOST_OS" = "Darwin" ]; then
    # tools/build-macos-app.sh already assembled the bundle (Info.plist, icon); ditto keeps them intact.
    mkdir -p "$DIST_DIR"
    APP_BUNDLE="$DIST_DIR/$(basename "$BUILT_APP")"
    ditto "$BUILT_APP" "$APP_BUNDLE"

    # Ad-hoc codesign lets the app run on the machine that built it.
    if [ "$NO_SIGN" -eq 0 ] && command -v codesign >/dev/null 2>&1; then
        codesign --force --deep --sign - "$APP_BUNDLE"
        echo "Ad-hoc signed $APP_BUNDLE."
    else
        echo "Skipping codesign."
    fi
else
    mkdir -p "$DIST_DIR"
    cp "$RELEASE_EXE" "$DIST_DIR/DomLoader"
    chmod +x "$DIST_DIR/DomLoader"
fi

README="$PROJECT_ROOT/README.md"
if [ -f "$README" ]; then
    cp "$README" "$DIST_DIR/README.md"
fi
# GPL-3.0: the license travels with every binary distribution
cp "$PROJECT_ROOT/LICENSE" "$DIST_DIR/LICENSE"
# and 7-Zip's (LGPL + unRAR restriction), which the binary embeds, with
# its source as the LGPL asks
cp "$PROJECT_ROOT/vendor/7zip/License.txt" "$DIST_DIR/LICENSE-7zip.txt"
cp "$PROJECT_ROOT/vendor/7zip/7zip-src.tar.xz" "$DIST_DIR/7zip-src.tar.xz"
# and the licenses of the Rust crates compiled in (tools/third-party-licenses.sh)
if command -v cargo-about >/dev/null 2>&1; then
    "$PROJECT_ROOT/tools/third-party-licenses.sh" --check || true
fi
cp "$PROJECT_ROOT/THIRD-PARTY-LICENSES.txt" "$DIST_DIR/THIRD-PARTY-LICENSES.txt"

if [ "$SKIP_ZIP" -eq 0 ]; then
    rm -f "$ZIP_PATH"
    echo
    echo "Creating $ZIP_PATH ..."
    if [ "$HOST_OS" = "Darwin" ]; then
        # ditto (not zip) preserves the .app bundle structure and resource forks correctly.
        (cd "$DIST_ROOT" && ditto -c -k --sequesterRsrc --keepParent "$APP_NAME" "$ZIP_PATH")
    else
        (cd "$DIST_ROOT" && tar -czf "$ZIP_PATH" "$APP_NAME")
        # the .deb and the AppImage, made in the container (dpkg-deb, mksquashfs)
        require_container
        container_run bash /workspace/tools/package-linux.sh "$ARCH_LABEL" \
            /build/container-target/release/DomLoader "$VERSION" /build/dist
    fi
else
    echo
    echo "Skipping zip (--skip-zip)."
fi

# a build ships each number once; a repackaging (--skip-build) ships the same one
if [ "$SKIP_BUILD" -eq 0 ] && [ "$KEEP_VERSION" -eq 0 ]; then
    echo
    advance_version
fi

echo
echo "=== Deploy complete ==="
du -sh "$DIST_DIR"/* 2>/dev/null | while read -r size name; do
    printf "  %-40s %s\n" "$(basename "$name")" "$size"
done
echo "Folder : $DIST_DIR"
if [ -f "$ZIP_PATH" ]; then
    ZIP_SIZE="$(du -h "$ZIP_PATH" | cut -f1)"
    echo "Archive: $ZIP_PATH ($ZIP_SIZE)"
fi

if [ "$HOST_OS" = "Darwin" ]; then
    echo
    echo "Note: the app is only ad-hoc signed. Distributing it to other Macs will"
    echo "still trigger Gatekeeper's 'unidentified developer' warning unless it is"
    echo "signed with a Developer ID certificate and notarized."
else
    echo
    echo "The archive can be extracted on any $ARCH_LABEL Linux machine; no Rust"
    echo "install is required. The desktop GUI runtime libraries (libxkbcommon,"
    echo "Wayland or X11, Vulkan or OpenGL ES) must still be present, as on any"
    echo "desktop distro."
fi
