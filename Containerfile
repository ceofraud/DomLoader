# Rust build environment used by run.sh, run.ps1 and deploy_all.sh.
# squashfs-tools (with dpkg-deb, already in Debian) is for the .deb and
# AppImage that tools/package-linux.sh makes.
#
# Keep the compiler, Cargo registry, and native build dependencies out of the
# host. The two Cargo cache directories are mounted as named volumes by the
# launch scripts, so downloading crates happens only on the first build.
# Fully qualified: podman refuses short names unless a search registry is
# configured, which Ubuntu does not ship.
FROM docker.io/library/rust:1-bookworm

# The workspace pins its compiler in rust-toolchain.toml. Copy it in (and set
# it as the cwd for every RUN below) *before* installing anything with
# rustup, so `rustup show` installs that exact pinned toolchain and makes it
# the active one - otherwise `rustup target add` would add targets to the
# image's default toolchain, while a real `cargo build` (with the project
# bind-mounted over /workspace) auto-installs and switches to the pinned one,
# which would then be missing every target added below.
WORKDIR /workspace
COPY rust-toolchain.toml ./

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        libxkbcommon-dev \
        libwayland-dev \
        libxcb-render0-dev \
        libxcb-shape0-dev \
        libxcb-xfixes0-dev \
        libxkbcommon-x11-dev \
        mingw-w64 \
        squashfs-tools \
    && rustup show \
    && rustup target add x86_64-pc-windows-gnu \
    && rm -rf /var/lib/apt/lists/*

# The Windows launcher cross-compiles from this Linux builder.  Keeping these
# in the image means no MinGW or Rust installation is needed on Windows.
ENV CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc \
    CXX_x86_64_pc_windows_gnu=x86_64-w64-mingw32-g++ \
    AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar \
    CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc

# deploy_all.sh also cross-compiles the *other* Linux arch from whichever
# arch this image itself runs as (arm64 on Apple Silicon hosts, amd64
# elsewhere) - e.g. producing a linux-x64 release from an arm64 builder.
# Debian's multiarch + crossbuild-essential-<arch> gives a real cross
# toolchain (not QEMU emulation) for whichever of amd64/arm64 isn't native;
# the foreign-arch GUI dev packages mirror the native list above so the same
# crates (winit, wgpu, ...) find what little they need at build time - most
# of the windowing and graphics stack (wayland, xkbcommon, Vulkan, EGL) is
# dlopen'd at runtime, not linked, so this is mainly about the arch-specific
# gcc/libc.
RUN set -eux; \
    native_arch="$(dpkg --print-architecture)"; \
    for arch in amd64 arm64; do \
        [ "$arch" = "$native_arch" ] || dpkg --add-architecture "$arch"; \
    done; \
    apt-get update; \
    if [ "$native_arch" != "amd64" ]; then \
        apt-get install -y --no-install-recommends \
            liblzma5:amd64 \
            crossbuild-essential-amd64 \
            libxkbcommon-dev:amd64 \
            libwayland-dev:amd64 \
            libxcb-render0-dev:amd64 \
            libxcb-shape0-dev:amd64 \
            libxcb-xfixes0-dev:amd64 \
            libxkbcommon-x11-dev:amd64; \
    fi; \
    if [ "$native_arch" != "arm64" ]; then \
        apt-get install -y --no-install-recommends \
            liblzma5:arm64 \
            crossbuild-essential-arm64 \
            libxkbcommon-dev:arm64 \
            libwayland-dev:arm64 \
            libxcb-render0-dev:arm64 \
            libxcb-shape0-dev:arm64 \
            libxcb-xfixes0-dev:arm64 \
            libxkbcommon-x11-dev:arm64; \
    fi; \
    rustup target add x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu; \
    { \
        [ "$native_arch" = "amd64" ] || printf '[target.x86_64-unknown-linux-gnu]\nlinker = "x86_64-linux-gnu-gcc"\n\n'; \
        [ "$native_arch" = "arm64" ] || printf '[target.aarch64-unknown-linux-gnu]\nlinker = "aarch64-linux-gnu-gcc"\n\n'; \
    } > /usr/local/cargo/config.toml; \
    rm -rf /var/lib/apt/lists/*

ENV PKG_CONFIG_ALLOW_CROSS=1

# macOS targets also build here, so a Mac needs no Rust install either: clang
# compiles the C/asm parts (ring) and lld's Mach-O linker (ld64.lld) links
# against the macOS SDK. The SDK is Apple's and is not baked into the image:
# the launch scripts copy the host's own SDK (from Xcode or the Command Line
# Tools) into the build dir and point SDKROOT at it (see tools/build-env.sh).
# tools/apple-cc wraps clang with the target triple, sysroot and linker.
COPY tools/apple-cc /usr/local/bin/apple-cc
RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends clang-22 lld-22 llvm-22; \
    rm -rf /var/lib/apt/lists/*; \
    rustup target add aarch64-apple-darwin x86_64-apple-darwin; \
    chmod +x /usr/local/bin/apple-cc; \
    for arch in arm64 x86_64; do \
        ln -s apple-cc "/usr/local/bin/$arch-apple-cc"; \
        ln -s apple-cc "/usr/local/bin/$arch-apple-linker"; \
    done; \
    printf '[target.aarch64-apple-darwin]\nlinker = "arm64-apple-linker"\n\n[target.x86_64-apple-darwin]\nlinker = "x86_64-apple-linker"\n\n' \
        >> /usr/local/cargo/config.toml

ENV CC_aarch64_apple_darwin=arm64-apple-cc \
    AR_aarch64_apple_darwin=/usr/lib/llvm-22/bin/llvm-ar \
    CC_x86_64_apple_darwin=x86_64-apple-cc \
    AR_x86_64_apple_darwin=/usr/lib/llvm-22/bin/llvm-ar
