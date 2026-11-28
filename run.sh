#!/usr/bin/env bash
#
# Compiles the app in the Rust builder image declared in Containerfile
# (Podman preferred, Docker fallback) and launches it, so the host needs no
# Rust install. On macOS the binary is cross-compiled against a copy of the
# host's SDK and wrapped in DomLoader.app (tools/build-macos-app.sh); on Linux
# it runs as built. Build output goes to build/ in the checkout (see
# tools/build-env.sh).
#
# Usage:
#   ./run.sh
#   ./run.sh --release
#   ./run.sh --no-clean   # incremental build: keep the previous build output

set -euo pipefail

# the Linux build; macOS builds the app bundle via tools/build-macos-app.sh
PACKAGE="domloader"
EXE_NAME="DomLoader"
RELEASE=0
NO_CLEAN=0

for arg in "$@"; do
    case "$arg" in
        --release) RELEASE=1 ;;
        --no-clean) NO_CLEAN=1 ;;
        *)
            echo "Unknown argument: $arg" >&2
            echo "Usage: $0 [--release] [--no-clean]" >&2
            exit 1
            ;;
    esac
done

PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
echo "Project root : $PROJECT_ROOT"
# shellcheck source=tools/build-env.sh
. "$PROJECT_ROOT/tools/build-env.sh"
echo "Build dir    : $DOMLOADER_BUILD_DIR"
# Up front rather than on exit: the script ends by exec'ing the app.
sweep_checkout_build_dirs

# Single source of truth for the shipped version: also read by deploy.sh and
# copied into the Cargo files (the CTCP VERSION reply reads it from there),
# but only a deploy advances it.
prepare_version
echo "Version      : $VERSION"

HOST_OS="$(uname -s)"

BUILD_ARGS=(build -p "$PACKAGE")
if [ "$RELEASE" -eq 1 ]; then
    BUILD_ARGS+=(--release)
fi

# Every build runs in the builder image; only the macOS bundling and the
# launch itself use the host.
require_container

if [ "$HOST_OS" = "Darwin" ]; then
    TRIPLE="$(macos_triple)"
    if [ "$NO_CLEAN" -eq 0 ]; then
        echo "Cleaning $CONTAINER_TARGET_DIR/$TRIPLE"
        container_run cargo clean --target "$TRIPLE"
        echo "Cleaning $DOMLOADER_BUILD_DIR/macos-app"
        rm -rf "$DOMLOADER_BUILD_DIR/macos-app"
    fi
    APP_ARGS=()
    [ "$RELEASE" -eq 0 ] || APP_ARGS=(--release)
    echo "Building the app..."
    bash "$PROJECT_ROOT/tools/build-macos-app.sh" ${APP_ARGS[@]+"${APP_ARGS[@]}"}
    EXE_DIR="$DOMLOADER_BUILD_DIR/macos-app/DomLoader.app/Contents/MacOS"
else
    [ "$NO_CLEAN" -eq 1 ] || clean_container

    echo "Building $PACKAGE in $IMAGE..."
    container_run cargo "${BUILD_ARGS[@]}"
    if [ "$RELEASE" -eq 1 ]; then
        EXE_DIR="$CONTAINER_TARGET_DIR/release"
    else
        EXE_DIR="$CONTAINER_TARGET_DIR/debug"
    fi
fi

EXE="$EXE_DIR/$EXE_NAME"

if [ ! -x "$EXE" ]; then
    echo "Error: built binary not found at $EXE" >&2
    exit 1
fi

echo "Launching $EXE"
exec "$EXE"
