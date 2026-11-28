#!/usr/bin/env bash
# Builds the app (crates/app) for macOS and wraps it in a .app bundle. The
# binary is cross-compiled in the Containerfile builder image (podman
# preferred, docker fallback) against a copy of this Mac's SDK, so no Rust
# install is needed on the host; bundling, the icon and signing use the
# host's own tools (sips, iconutil, codesign).
#
#   tools/build-macos-app.sh             debug build
#   tools/build-macos-app.sh --release   optimised build
#   tools/build-macos-app.sh --locked    fail instead of updating Cargo.lock (deploy.sh)
#   tools/build-macos-app.sh --no-build  only re-bundle the binary already built
#
# Output goes to $DOMLOADER_BUILD_DIR/macos-app/DomLoader.app (see tools/build-env.sh),
# never into the checkout. Callers that already ran prepare_container (and
# so set ENGINE and IMAGE) don't rebuild the image.
set -euo pipefail

PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=build-env.sh
source "$PROJECT_ROOT/tools/build-env.sh"

PROFILE=debug
BUILD=1
CARGO_FLAGS=()
for arg in "$@"; do
    case "$arg" in
        --release)
            PROFILE=release
            CARGO_FLAGS+=(--release)
            ;;
        --locked) CARGO_FLAGS+=(--locked) ;;
        --no-build) BUILD=0 ;;
        *)
            echo "Usage: $0 [--release] [--locked] [--no-build]" >&2
            exit 1
            ;;
    esac
done

prepare_version

TRIPLE="$(macos_triple)"
if [ "$BUILD" -eq 1 ]; then
    if [ -z "${ENGINE:-}" ] || [ -z "${IMAGE:-}" ] || [ -z "${MACOS_SDK_DIR:-}" ]; then
        require_container
    fi
    echo "Building domloader for $TRIPLE in $IMAGE..."
    container_run cargo build -p domloader --target "$TRIPLE" ${CARGO_FLAGS[@]+"${CARGO_FLAGS[@]}"}
fi

BIN="$CONTAINER_TARGET_DIR/$TRIPLE/$PROFILE/DomLoader"
if [ ! -f "$BIN" ]; then
    echo "Error: built binary not found at $BIN" >&2
    exit 1
fi
APP="$DOMLOADER_BUILD_DIR/macos-app/DomLoader.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/DomLoader"
chmod +x "$APP/Contents/MacOS/DomLoader"

# fonts and icon are compiled into the binary, so the bundle needs only the .icns
cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>DomLoader</string>
    <key>CFBundleDisplayName</key><string>DomLoader</string>
    <key>CFBundleIdentifier</key><string>com.domloader.app</string>
    <key>CFBundleExecutable</key><string>DomLoader</string>
    <key>CFBundleIconFile</key><string>icon</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$VERSION</string>
    <key>CFBundleVersion</key><string>$VERSION</string>
    <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# The standard About panel shows Credits.html under the version; its links open
# in the browser.
cat > "$APP/Contents/Resources/Credits.html" <<'HTML'
<html><body style="font-family: -apple-system; font-size: 11px; text-align: center;">
<a href="https://github.com/ceofraud/DomLoader">github.com/ceofraud/DomLoader</a>
</body></html>
HTML

make_macos_icns "$DOMLOADER_BUILD_DIR/macos-app" "$APP/Contents/Resources/icon.icns"

# Apple Silicon only runs signed code. The linker's ad-hoc signature doesn't
# cover the bundle, so sign the whole .app ad hoc here (deploy.sh re-signs
# the packaged copy).
codesign --force --sign - "$APP" >/dev/null 2>&1

echo "Built $APP"
