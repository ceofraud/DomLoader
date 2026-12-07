#!/usr/bin/env bash
#
# Build production-ready DomLoader releases for every supported desktop
# platform in one pass: macOS (this host's own arch), Linux arm64, Linux
# x64, and Windows x64. Creates <build dir>/dist/DomLoader-<version>-<os>-<arch>/
# (and a matching archive) for each target, overwriting anything already
# there; each Linux target also gets a .deb and an AppImage
# (tools/package-linux.sh). The build dir is build/ in the checkout (see
# tools/build-env.sh).
#
# Every target compiles inside the shared Containerfile image (podman
# preferred, docker fallback), so no host needs a Rust install. macOS
# cross-compiles against a copy of the host's SDK, so it needs a Mac host;
# its DomLoader.app is then packaged by deploy.sh --skip-build, which bundles,
# ad-hoc signs and archives with the host's own tools (iconutil, codesign).
# linux-arm64/linux-x64 cross-compile with the crossbuild-essential-<arch>
# toolchain Containerfile installs (real cross-compilation, not QEMU
# emulation); windows-x64 cross-compiles with mingw-w64, same as deploy.ps1,
# but reads the exe's PE import table with objdump here and bundles anything
# not on a fixed list of well-known Windows system DLLs — deploy.ps1 checks a
# live Windows System32 instead, unavailable when cross-packaging, so this
# list is a conservative stand-in (bundling extra is harmless; skipping a
# needed one breaks the app).
#
# All targets build in one cargo invocation, so their crates compile side by
# side instead of one target after another.
#
# Builds are incremental (pass --clean to start from empty target dirs). The
# test gate runs once, in the container (natively for its Linux arch), as
# deploy.ps1 does: it exercises the same source whatever the target.
#
# Usage:
#   ./deploy_all.sh
#   ./deploy_all.sh --skip-tests
#   ./deploy_all.sh --only=linux-x64,windows-x64
#
# Flags:
#   --skip-tests   Skip the test gate.
#   --no-sign      Forwarded to deploy.sh: skip ad-hoc codesigning of the macOS .app.
#   --clean        Start from empty target dirs instead of building incrementally.
#   --keep-version Leave version.json at the version just built instead of moving it to the next patch.
#   --only=LIST    Comma-separated subset of: macos,linux-arm64,linux-x64,windows-x64 (default: all four).

set -euo pipefail

SKIP_TESTS=0
NO_SIGN=0
CLEAN=0
KEEP_VERSION=0
ONLY="macos,linux-arm64,linux-x64,windows-x64"

for arg in "$@"; do
    case "$arg" in
        --skip-tests) SKIP_TESTS=1 ;;
        --no-sign) NO_SIGN=1 ;;
        --clean) CLEAN=1 ;;
        --keep-version) KEEP_VERSION=1 ;;
        --only=*) ONLY="${arg#--only=}" ;;
        *)
            echo "Unknown argument: $arg" >&2
            echo "Usage: $0 [--skip-tests] [--no-sign] [--clean] [--keep-version] [--only=macos,linux-arm64,linux-x64,windows-x64]" >&2
            exit 1
            ;;
    esac
done

want() {
    case ",$ONLY," in
        *",$1,"*) return 0 ;;
        *) return 1 ;;
    esac
}

PROJECT_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
echo "Project root : $PROJECT_ROOT"
# shellcheck source=tools/build-env.sh
. "$PROJECT_ROOT/tools/build-env.sh"
echo "Build dir    : $DOMLOADER_BUILD_DIR"

# The container build, stopped if this script fails or is interrupted
# before it finishes.
CONTAINER_PID=""
on_exit() {
    # the engine forwards the signal to the container (see container_run)
    if [ -n "$CONTAINER_PID" ] && kill -0 "$CONTAINER_PID" 2>/dev/null; then
        echo "Stopping the container build..." >&2
        kill "$CONTAINER_PID" 2>/dev/null || true
        wait "$CONTAINER_PID" 2>/dev/null || true
    fi
    sweep_checkout_build_dirs
}
trap on_exit EXIT
trap 'exit 130' INT TERM

prepare_version
echo "Version      : $VERSION"
echo "Targets      : $ONLY"

mkdir -p "$DIST_ROOT"

BUILT=()
SKIPPED=()
FAILED=()
BUILD_MACOS=0
if want macos; then
    if [ "$(uname -s)" = "Darwin" ]; then
        BUILD_MACOS=1
    else
        echo
        echo "=== macOS: skipped (this host is $(uname -s), not Darwin) ==="
        SKIPPED+=("macos (needs a Mac host for its SDK)")
    fi
fi

CONTAINER_TARGETS=()
[ "$BUILD_MACOS" -eq 0 ] || CONTAINER_TARGETS+=(macos)
for t in linux-arm64 linux-x64 windows-x64; do
    if want "$t"; then CONTAINER_TARGETS+=("$t"); fi
done
NEED_CONTAINER=0
[ "${#CONTAINER_TARGETS[@]}" -eq 0 ] || NEED_CONTAINER=1

if [ "$NEED_CONTAINER" -eq 1 ]; then
    if ! find_container_engine; then
        echo
        echo "Warning: neither podman nor docker is available (set CONTAINER_ENGINE to override)." >&2
        echo "Skipping ${CONTAINER_TARGETS[*]}." >&2
        for t in "${CONTAINER_TARGETS[@]}"; do
            SKIPPED+=("$t (no container engine)")
        done
        NEED_CONTAINER=0
    elif ! ensure_container_engine_running; then
        echo "Skipping ${CONTAINER_TARGETS[*]}." >&2
        for t in "${CONTAINER_TARGETS[@]}"; do
            SKIPPED+=("$t (container engine not running)")
        done
        NEED_CONTAINER=0
    fi
    [ "$NEED_CONTAINER" -eq 1 ] || BUILD_MACOS=0
fi

if [ "$NEED_CONTAINER" -eq 1 ]; then
    echo
    prepare_container

    SCRIPT="set -euo pipefail"$'\n'

    if [ "$CLEAN" -eq 1 ]; then
        SCRIPT="$SCRIPT
echo '=== clean: cargo clean ==='
cargo clean
"
    fi

    if [ "$SKIP_TESTS" -eq 0 ]; then
        SCRIPT="$SCRIPT
echo '=== test gate: cargo test --workspace ==='
cargo test --workspace
"
    fi

    TRIPLES=""
    [ "$BUILD_MACOS" -eq 0 ] || TRIPLES="$TRIPLES $(macos_triple)"
    want linux-arm64 && TRIPLES="$TRIPLES aarch64-unknown-linux-gnu"
    want linux-x64 && TRIPLES="$TRIPLES x86_64-unknown-linux-gnu"
    want windows-x64 && TRIPLES="$TRIPLES x86_64-pc-windows-gnu"
    TARGET_FLAGS=""
    for triple in $TRIPLES; do
        TARGET_FLAGS="$TARGET_FLAGS --target $triple"
    done
    # One cargo run for every target: they share the jobserver, so one
    # target's slow crates (and final link) overlap another's. rustup target
    # add is idempotent and guards against the workspace's pinned
    # rust-toolchain.toml resolving to a toolchain that doesn't have the
    # cross targets attached yet (the image's default toolchain does).
    SCRIPT="$SCRIPT
echo '=== build:$TRIPLES ==='
rustup target add$TRIPLES
cargo build -p domloader -p domloader-launcher --release --locked$TARGET_FLAGS
"

    echo
    echo "=== Running container build ==="
    # waited on in the background, so a signal runs the trap straight away
    # instead of once the build is over
    container_run bash -c "$SCRIPT" &
    CONTAINER_PID=$!
    wait "$CONTAINER_PID"
    CONTAINER_PID=""

    package_linux() {
        local arch="$1" triple="$2"
        local app="DomLoader-$VERSION-linux-$arch"
        local dir="$DIST_ROOT/$app"
        local exe="$CONTAINER_TARGET_DIR/$triple/release/DomLoader"

        [ -f "$exe" ] || { echo "Error: $exe not found" >&2; exit 1; }

        rm -rf "$dir"
        mkdir -p "$dir"
        cp "$exe" "$dir/DomLoader"
        chmod +x "$dir/DomLoader"
        [ -f "$PROJECT_ROOT/README.md" ] && cp "$PROJECT_ROOT/README.md" "$dir/README.md"
        cp "$PROJECT_ROOT/LICENSE" "$dir/LICENSE"
        cp "$PROJECT_ROOT/vendor/7zip/License.txt" "$dir/LICENSE-7zip.txt"
        cp "$PROJECT_ROOT/vendor/7zip/7zip-src.tar.xz" "$dir/7zip-src.tar.xz"
        cp "$PROJECT_ROOT/THIRD-PARTY-LICENSES.txt" "$dir/THIRD-PARTY-LICENSES.txt"

        rm -f "$DIST_ROOT/$app.tar.gz"
        # macOS's tar would add AppleDouble ._ files and its xattrs
        # (com.apple.provenance), which GNU tar warns about and unpacks
        # as junk files next to the app
        (cd "$DIST_ROOT" && COPYFILE_DISABLE=1 tar --no-xattrs -czf "$app.tar.gz" "$app")
        echo "Packaged: $DIST_ROOT/$app.tar.gz"

        # the .deb and the AppImage, made in the container (dpkg-deb, mksquashfs)
        container_run bash /workspace/tools/package-linux.sh "$arch" \
            "/build/container-target/$triple/release/DomLoader" "$VERSION" /build/dist
    }

    if want linux-arm64; then
        package_linux arm64 aarch64-unknown-linux-gnu
        BUILT+=("linux-arm64")
    fi
    if want linux-x64; then
        package_linux x64 x86_64-unknown-linux-gnu
        BUILT+=("linux-x64")
    fi

    if want windows-x64; then
        APP="DomLoader-$VERSION-windows-x64"
        DIR="$DIST_ROOT/$APP"
        EXE="$CONTAINER_TARGET_DIR/x86_64-pc-windows-gnu/release/DomLoader.exe"

        [ -f "$EXE" ] || { echo "Error: $EXE not found" >&2; exit 1; }

        rm -rf "$DIR"
        mkdir -p "$DIR"
        cp "$EXE" "$DIR/DomLoader.exe"
        # the console launcher (crates/launcher): cmd and PowerShell run
        # DomLoader.com for a bare `DomLoader`, and wait for it
        LAUNCHER="$CONTAINER_TARGET_DIR/x86_64-pc-windows-gnu/release/domloader-launcher.exe"
        [ -f "$LAUNCHER" ] || { echo "Error: $LAUNCHER not found" >&2; exit 1; }
        cp "$LAUNCHER" "$DIR/DomLoader.com"

        echo
        # Deliberately not stripped: Cargo already dropped the debug info,
        # and a panic backtrace needs the symbol table.
        echo "=== Scanning windows-x64 imports ==="

        # Never bundle these even though they show up in the import table.
        SYSTEM_DLL_RE='^(KERNEL32|KERNELBASE|USER32|GDI32|GDI32FULL|WIN32U|ADVAPI32|SHELL32|SHLWAPI|SHCORE|OLE32|OLEAUT32|COMBASE|COMCTL32|COMDLG32|RPCRT4|SECHOST|WS2_32|WINMM|IMM32|MSVCRT|MSVCP_WIN|UCRTBASE|NTDLL|SETUPAPI|VERSION|DWMAPI|UXTHEME|CRYPT32|SECUR32|BCRYPT|BCRYPTPRIMITIVES|NCRYPT|OPENGL32|GLU32|GDIPLUS|POWRPROF|USERENV|NETAPI32|IPHLPAPI|WININET|WINHTTP|WTSAPI32|PSAPI|DBGHELP|CFGMGR32|HID|DXGI|D3D9|D3D11|D3D12|DWRITE|UIAUTOMATIONCORE|OLEACC)\.DLL$'

        IMPORTS="$(container_run x86_64-w64-mingw32-objdump -p "/build/dist/$APP/DomLoader.exe" "/build/dist/$APP/DomLoader.com" \
            | grep -oiE 'DLL Name: [^[:space:]]+' | sort -uf || true)"

        NEEDED=()
        while IFS= read -r line; do
            [ -n "$line" ] || continue
            dll="${line#*: }"
            upper="$(printf '%s' "$dll" | tr '[:lower:]' '[:upper:]')"
            case "$upper" in
                API-MS-*.DLL|EXT-MS-*.DLL) continue ;;
            esac
            if [[ "$upper" =~ $SYSTEM_DLL_RE ]]; then continue; fi
            NEEDED+=("$dll")
        done <<< "$IMPORTS"

        if [ "${#NEEDED[@]}" -gt 0 ]; then
            CACHE="$CONTAINER_TARGET_DIR/_dll-cache"
            FETCH="mkdir -p /build/container-target/_dll-cache"
            for dll in "${NEEDED[@]}"; do
                FETCH="$FETCH; cp \"\$(x86_64-w64-mingw32-gcc -print-file-name=$dll)\" /build/container-target/_dll-cache/ 2>/dev/null || true"
            done
            container_run bash -c "$FETCH"

            for dll in "${NEEDED[@]}"; do
                if [ -f "$CACHE/$dll" ]; then
                    cp "$CACHE/$dll" "$DIR/$dll"
                    echo "Bundling DLL: $dll"
                else
                    echo "Warning: imported DLL '$dll' was not found in the MinGW toolchain. If it is not a system DLL, the app will not start on clean machines." >&2
                fi
            done
            rm -rf "$CACHE"
        fi

        [ -f "$PROJECT_ROOT/README.md" ] && cp "$PROJECT_ROOT/README.md" "$DIR/README.md"
        cp "$PROJECT_ROOT/LICENSE" "$DIR/LICENSE"
        cp "$PROJECT_ROOT/vendor/7zip/License.txt" "$DIR/LICENSE-7zip.txt"
        cp "$PROJECT_ROOT/vendor/7zip/7zip-src.tar.xz" "$DIR/7zip-src.tar.xz"
        cp "$PROJECT_ROOT/THIRD-PARTY-LICENSES.txt" "$DIR/THIRD-PARTY-LICENSES.txt"

        rm -f "$DIST_ROOT/$APP.zip" "$DIST_ROOT/$APP.tar.gz"
        if command -v zip >/dev/null 2>&1; then
            (cd "$DIST_ROOT" && zip -rq "$APP.zip" "$APP")
            echo "Packaged: $DIST_ROOT/$APP.zip"
        else
            (cd "$DIST_ROOT" && COPYFILE_DISABLE=1 tar --no-xattrs -czf "$APP.tar.gz" "$APP")
            echo "Warning: 'zip' not found on this host; packaged as .tar.gz instead." >&2
            echo "Packaged: $DIST_ROOT/$APP.tar.gz"
        fi
        BUILT+=("windows-x64")
    fi
fi

if [ "$BUILD_MACOS" -eq 1 ]; then
    echo
    echo "=== Packaging macos ($(uname -m)) ==="
    # every target ships the same number; this script advances it once.
    # Through bash: the repo doesn't track exec bits.
    DEPLOY_SH_ARGS=(--skip-build --skip-tests --keep-version)
    [ "$NO_SIGN" -eq 1 ] && DEPLOY_SH_ARGS+=(--no-sign)
    if bash "$PROJECT_ROOT/deploy.sh" "${DEPLOY_SH_ARGS[@]}" 2>&1 \
        | awk '{ print "[macos] " $0; fflush() }'; then
        BUILT+=("macos")
    else
        FAILED+=("macos")
    fi
fi

# a failed target leaves the number unshipped, so it isn't advanced
if [ "${#BUILT[@]}" -gt 0 ] && [ "${#FAILED[@]}" -eq 0 ] && [ "$KEEP_VERSION" -eq 0 ]; then
    echo
    advance_version
fi

echo
echo "=== deploy_all complete ==="
echo "Built  : ${BUILT[*]:-none}"
if [ "${#SKIPPED[@]}" -gt 0 ]; then
    printf 'Skipped: %s\n' "${SKIPPED[*]}"
fi
echo "Output : $DIST_ROOT"
if [ "${#FAILED[@]}" -gt 0 ]; then
    echo "Failed : ${FAILED[*]} (see the [macos] lines above)" >&2
    exit 1
fi
