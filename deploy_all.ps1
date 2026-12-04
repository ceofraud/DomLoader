<#
.SYNOPSIS
    Build production-ready DomLoader releases for Windows x64, Linux x64 and
    Linux arm64 in one pass; the Windows twin of deploy_all.sh.

.DESCRIPTION
    Everything compiles in the Rust builder image declared in Containerfile
    (Podman preferred, Docker fallback), so neither Rust nor MinGW needs to
    be installed on the host. All targets build in one cargo invocation, so
    their crates compile side by side instead of one target after another:
    windows-x64 cross-compiles with mingw-w64, linux-x64/linux-arm64 with the
    crossbuild-essential-<arch> toolchains (real cross-compilation, not QEMU
    emulation).

    Creates dist\DomLoader-<version>-<os>-<arch>\ (and a matching archive)
    for each target in the build dir
    (build\ in the checkout, override with DOMLOADER_BUILD_DIR),
    overwriting anything already there:
      windows-x64  packaged by deploy.ps1 -SkipBuild (PE check, DLL bundling, .zip)
      linux-*      DomLoader + README.md + the licenses as .tar.gz, packed inside
                   the container so the binary keeps its executable bit, and
                   as a .deb and an AppImage (tools/package-linux.sh)

    macOS can't be built here: the builder links Mac binaries against the
    host Mac's own SDK. Run deploy.sh or deploy_all.sh on a Mac for it.

    The test gate (cargo test, live-network tests excluded) runs once, in
    the container, before the release build.

.PARAMETER SkipTests
    Skip the test gate.

.PARAMETER Clean
    Start from an empty target dir instead of building incrementally.

.PARAMETER KeepVersion
    Leave version.json at the version just built instead of moving it to
    the next patch.

.PARAMETER Only
    Comma-separated subset of: windows-x64,linux-x64,linux-arm64 (default: all three).

.EXAMPLE
    .\deploy_all.ps1
    .\deploy_all.ps1 -SkipTests
    .\deploy_all.ps1 -Only linux-x64,windows-x64
#>
param(
    [switch]$SkipTests,
    [switch]$Clean,
    [switch]$KeepVersion,
    [string[]]$Only = @('windows-x64', 'linux-x64', 'linux-arm64')
)

$ErrorActionPreference = 'Stop'

$ProjectRoot = $PSScriptRoot
if (-not $ProjectRoot) { $ProjectRoot = (Get-Location).Path }

Write-Host "Project root : $ProjectRoot" -ForegroundColor Cyan

. (Join-Path $ProjectRoot 'tools\build-env.ps1')
Remove-CheckoutBuildDirs

$Version = Initialize-Version
Write-Host "Version      : $Version" -ForegroundColor Cyan

# -Only a,b arrives as an array, -Only "a,b" as one string: accept both
$Targets = @($Only | ForEach-Object { $_ -split ',' } | ForEach-Object { $_.Trim() } | Where-Object { $_ })
$Known = @{
    'windows-x64' = 'x86_64-pc-windows-gnu'
    'linux-x64'   = 'x86_64-unknown-linux-gnu'
    'linux-arm64' = 'aarch64-unknown-linux-gnu'
}
$Skipped = @()
$Wanted = @()
foreach ($t in $Targets) {
    if ($t -eq 'macos') {
        $Skipped += 'macos (needs a Mac host for its SDK)'
    } elseif ($Known.ContainsKey($t)) {
        if ($Wanted -notcontains $t) { $Wanted += $t }
    } else {
        throw "Unknown target '$t'. Expected a subset of: windows-x64,linux-x64,linux-arm64"
    }
}
if ($Wanted.Count -eq 0) { throw 'No target to build.' }
Write-Host "Targets      : $($Wanted -join ',')" -ForegroundColor Cyan

New-Item -ItemType Directory -Path $DistRoot -Force | Out-Null

# One container run for test gate and build. No quotes in the script:
# Windows PowerShell 5.1 mangles embedded quotes in native-command
# arguments. rustup target add is idempotent and guards against the pinned
# rust-toolchain.toml resolving to a toolchain without the cross targets.
$Triples = @($Wanted | ForEach-Object { $Known[$_] })
$Steps = @('set -eu')
if ($Clean) { $Steps += 'echo === clean: cargo clean ===', 'cargo clean' }
if (-not $SkipTests) { $Steps += 'echo === test gate: cargo test --workspace ===', 'cargo test --workspace' }
$Steps += "echo === build: $($Triples -join ' ') ==="
$Steps += "rustup target add $($Triples -join ' ')"
$Steps += "cargo build -p domloader --release --locked $(($Triples | ForEach-Object { "--target $_" }) -join ' ')"

Write-Host "`n=== Running container build ===" -ForegroundColor Cyan
Invoke-BuilderContainer bash -c ($Steps -join '; ')

$Built = @()

foreach ($t in @('linux-arm64', 'linux-x64')) {
    if ($Wanted -notcontains $t) { continue }
    $triple = $Known[$t]
    $app = "DomLoader-$Version-$t"
    Write-Host "`n=== Packaging $t ===" -ForegroundColor Cyan
    # Assembled and packed in the container: the cargo target dir lives in
    # its volume, and a tarball made on NTFS would lose the exec bit.
    Invoke-BuilderContainer sh -c (@(
        'set -eu',
        "rm -rf /build/dist/$app /build/dist/$app.tar.gz",
        "mkdir -p /build/dist/$app",
        "cp /cache/target/$triple/release/DomLoader /build/dist/$app/DomLoader",
        "chmod +x /build/dist/$app/DomLoader",
        "file -b /build/dist/$app/DomLoader | grep -q ELF",
        "cp /workspace/README.md /workspace/LICENSE /workspace/THIRD-PARTY-LICENSES.txt /build/dist/$app/",
        "cp /workspace/vendor/7zip/7zip-src.tar.xz /build/dist/$app/",
        "cp /workspace/vendor/7zip/License.txt /build/dist/$app/LICENSE-7zip.txt",
        "tar -czf /build/dist/$app.tar.gz -C /build/dist $app",
        # the .deb and the AppImage (dpkg-deb, mksquashfs)
        "bash /workspace/tools/package-linux.sh $($t -replace '^linux-', '') /cache/target/$triple/release/DomLoader $Version /build/dist"
    ) -join '; ')
    Write-Host "Packaged: $(Join-Path $DistRoot "$app.tar.gz"), .deb and .AppImage" -ForegroundColor Green
    $Built += $t
}

if ($Wanted -contains 'windows-x64') {
    Write-Host "`n=== Packaging windows-x64 ===" -ForegroundColor Cyan
    Copy-BuilderOutput 'x86_64-pc-windows-gnu/release/DomLoader.exe'
    # every target ships the same number; this script advances it once
    & (Join-Path $ProjectRoot 'deploy.ps1') -SkipBuild -SkipTests -KeepVersion
    $Built += 'windows-x64'
}

if (-not $KeepVersion) {
    Write-Host ''
    Step-Version $Version
}

Remove-CheckoutBuildDirs

Write-Host "`n=== deploy_all complete ===" -ForegroundColor Cyan
Write-Host "Built  : $($Built -join ' ')"
if ($Skipped.Count -gt 0) { Write-Host "Skipped: $($Skipped -join ', ')" -ForegroundColor Yellow }
Write-Host "Output : $DistRoot"
