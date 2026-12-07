<#
.SYNOPSIS
    Build a production-ready Windows x64 release of DomLoader and package it.

.DESCRIPTION
    Cross-compiles in the Rust builder image declared in Containerfile (the
    same image run.ps1 uses), so neither Rust nor MinGW needs to be installed
    on the host. Creates dist\DomLoader-<version>-windows-x64\ (and a matching
    .zip) in the build dir (build\ in the checkout,
    override with DOMLOADER_BUILD_DIR), containing DomLoader.exe (symbols kept, so
    a panic backtrace names functions),
    the runtime DLLs it actually imports (extracted from the builder image's MinGW cross
    toolchain, so the app runs on machines without Rust), README.md and the licenses.

    Pipeline: (-Clean) -> test gate -> cargo build --release --locked (in container) ->
    PE/arch check -> dependency scan -> package -> zip. The exe's import
    table is parsed directly (no external tools), so only the DLLs it truly
    needs are bundled.

.PARAMETER SkipBuild
    Skip the cargo build; package whatever release exe is already built.

.PARAMETER Clean
    Start from an empty target dir instead of building incrementally
    (ignored with -SkipBuild).

.PARAMETER SkipTests
    Skip the pre-build test gate (cargo test, live-network tests excluded).

.PARAMETER SkipZip
    Assemble the folder but do not create the .zip archive.

.PARAMETER KeepVersion
    Leave version.json at the version just built instead of moving it to
    the next patch.

.EXAMPLE
    .\deploy.ps1
    .\deploy.ps1 -SkipTests   # fast build-only package
#>
param(
    [switch]$SkipBuild,
    [switch]$Clean,
    [switch]$SkipTests,
    [switch]$SkipZip,
    [switch]$KeepVersion
)

$ErrorActionPreference = 'Stop'

$ProjectRoot = $PSScriptRoot
if (-not $ProjectRoot) { $ProjectRoot = (Get-Location).Path }

Write-Host "Project root : $ProjectRoot" -ForegroundColor Cyan

. (Join-Path $ProjectRoot 'tools\build-env.ps1')
# Also at the end; up front catches what a failed earlier run left behind.
Remove-CheckoutBuildDirs

# Single source of truth for the shipped version: also read by run.ps1 and
# copied into Cargo.toml, so the packaged archive name and the binary's own
# reported version always match.
$Version = Initialize-Version
Write-Host "Version      : $Version" -ForegroundColor Cyan

$AppName    = "DomLoader-$Version-windows-x64"
$DistDir    = Join-Path $DistRoot $AppName
$ZipPath    = Join-Path $DistRoot "$AppName.zip"

# --target places cross-compiled output under a triple-named subdirectory.
# Cargo builds into a container volume; the exe is copied out to here.
$ReleaseExeRel = 'x86_64-pc-windows-gnu/release/DomLoader.exe'
$ReleaseExe = Join-Path $ContainerTargetDir $ReleaseExeRel
# The console launcher (crates/launcher), shipped as DomLoader.com: cmd and
# PowerShell run it for a bare `DomLoader`, and wait for it.
$LauncherExeRel = 'x86_64-pc-windows-gnu/release/domloader-launcher.exe'
$LauncherExe = Join-Path $ContainerTargetDir $LauncherExeRel

# Releases build incrementally: cargo's fingerprints already rebuild
# whatever changed, and the package copies only the exe checked below.
# -Clean starts from an empty target dir anyway.
if (-not $SkipBuild -and $Clean) {
    Write-Host ""
    Clear-BuilderTarget
}

# Runs natively in the Linux builder container since these tests exercise
# the app's logic, not Windows-specific behavior. The live-network tests are
# #[ignore]d, so plain `cargo test` leaves them out. (No `-- <test args>`
# here: PowerShell swallows a bare `--` passed to a function, so cargo would
# get the test arguments as its own.)
if (-not $SkipTests) {
    Write-Host "`nRunning test gate (cargo test --workspace)..."
    Invoke-BuilderContainer cargo test --workspace

    Write-Host "Test gate passed." -ForegroundColor Green
}

if (-not $SkipBuild) {
    Write-Host "`nBuilding release (cargo build -p domloader -p domloader-launcher --release --locked --target x86_64-pc-windows-gnu)..."
    Invoke-BuilderContainer cargo build -p domloader -p domloader-launcher --release --locked --target x86_64-pc-windows-gnu
    Copy-BuilderOutput $ReleaseExeRel
    Copy-BuilderOutput $LauncherExeRel
    Write-Host "Build finished." -ForegroundColor Green
} else {
    Write-Host "`nSkipping build (using existing $ReleaseExe)."
}

if (-not (Test-Path $ReleaseExe)) {
    throw "Built binary not found at $ReleaseExe. Run without -SkipBuild."
}
if (-not (Test-Path $LauncherExe)) {
    throw "Built launcher not found at $LauncherExe. Run without -SkipBuild."
}

function Get-PeInfo {
    param([string]$Path)
    $bytes = [System.IO.File]::ReadAllBytes($Path)
    if ($bytes.Length -lt 0x40 -or $bytes[0] -ne 0x4D -or $bytes[1] -ne 0x5A) {
        throw "Not a PE executable: $Path"
    }
    $peOff = [BitConverter]::ToInt32($bytes, 0x3C)
    if ($bytes[$peOff] -ne 0x50 -or $bytes[$peOff + 1] -ne 0x45) {
        throw "Bad PE signature in $Path"
    }
    $machine   = [BitConverter]::ToUInt16($bytes, $peOff + 4)
    $numSect   = [BitConverter]::ToUInt16($bytes, $peOff + 6)
    $optSize   = [BitConverter]::ToUInt16($bytes, $peOff + 20)
    $optOff    = $peOff + 24
    $magic     = [BitConverter]::ToUInt16($bytes, $optOff)
    $is64      = ($magic -eq 0x20B)
    # Import table is DataDirectory[1]: PE32+ at optOff+0x78, PE32 at optOff+0x68
    $ddOff     = if ($is64) { $optOff + 0x78 } else { $optOff + 0x68 }
    $importRva = [BitConverter]::ToUInt32($bytes, $ddOff)
    $importSz  = [BitConverter]::ToUInt32($bytes, $ddOff + 4)
    if ($importRva -eq 0 -or $importSz -eq 0) { return [pscustomobject]@{ Machine = $machine; Imports = @() } }

    $sections = @()
    $secOff = $optOff + $optSize
    for ($i = 0; $i -lt $numSect; $i++) {
        $s = $secOff + ($i * 40)
        $sections += [pscustomobject]@{
            VirtualAddress    = [BitConverter]::ToUInt32($bytes, $s + 12)
            VirtualSize       = [BitConverter]::ToUInt32($bytes, $s + 8)
            SizeOfRawData     = [BitConverter]::ToUInt32($bytes, $s + 16)
            PointerToRawData  = [BitConverter]::ToUInt32($bytes, $s + 20)
        }
    }

    $rvaToOff = {
        param($rva)
        foreach ($sec in $sections) {
            $size = [Math]::Max($sec.VirtualSize, $sec.SizeOfRawData)
            if ($rva -ge $sec.VirtualAddress -and $rva -lt ($sec.VirtualAddress + $size)) {
                return ($sec.PointerToRawData + ($rva - $sec.VirtualAddress))
            }
        }
        return -1
    }

    $names = @()
    $entry = $rvaToOff.InvokeReturnAsIs($importRva)
    while ($entry -ge 0 -and ($entry + 20) -le $bytes.Length) {
        $nameRva     = [BitConverter]::ToUInt32($bytes, $entry + 12)
        $firstThunk  = [BitConverter]::ToUInt32($bytes, $entry + 16)
        if ($nameRva -eq 0 -and $firstThunk -eq 0) { break }
        $nameOff = $rvaToOff.InvokeReturnAsIs($nameRva)
        if ($nameOff -ge 0) {
            $sb = New-Object System.Text.StringBuilder
            while ($nameOff -lt $bytes.Length -and $bytes[$nameOff] -ne 0) {
                [void]$sb.Append([char]$bytes[$nameOff]); $nameOff++
            }
            $names += $sb.ToString()
        }
        $entry += 20
    }
    $names = $names | Sort-Object -Unique
    return [pscustomobject]@{ Machine = $machine; Imports = $names }
}

$pe = Get-PeInfo -Path $ReleaseExe
if ($pe.Machine -ne 0x8664) {
    throw "Expected an x64 (AMD64) PE binary, got machine 0x{0:X4}. Wrong target?" -f $pe.Machine
}
Write-Host "Binary OK: x64 PE, $([math]::Round((Get-Item $ReleaseExe).Length / 1MB, 1)) MB." -ForegroundColor Green

# DLLs are extracted from the builder image's MinGW cross toolchain (no
# local Rust/MinGW needed).
$imports = @($pe.Imports) + @((Get-PeInfo -Path $LauncherExe).Imports) | Sort-Object -Unique
$neededDlls = @()
foreach ($dll in $imports) {
    $isApiSet = $dll -like 'api-ms-*' -or $dll -like 'ext-ms-*'
    $isSystem = Test-Path (Join-Path "$env:WINDIR\System32" $dll)
    if ($isApiSet -or $isSystem) { continue }   # provided by Windows itself
    $neededDlls += $dll
}

$DllCacheDir = Join-Path $ContainerTargetDir '_dll-cache'
$toShip = @()
if ($neededDlls.Count -gt 0) {
    $fetchCmds = foreach ($dll in $neededDlls) {
        "cp `"`$(x86_64-w64-mingw32-gcc -print-file-name=$dll)`" /build/container-target/_dll-cache/ 2>/dev/null || true"
    }
    $fetchScript = "mkdir -p /build/container-target/_dll-cache; " + ($fetchCmds -join '; ')
    Invoke-BuilderContainer sh -c $fetchScript

    foreach ($dll in $neededDlls) {
        $cached = Join-Path $DllCacheDir $dll
        if (Test-Path $cached) {
            $toShip += [pscustomobject]@{ Name = $dll; Source = $cached }
            Write-Host "Bundling DLL: $dll" -ForegroundColor DarkGray
        } else {
            Write-Warning "Imported DLL '$dll' was not found in the builder image's MinGW toolchain. If it is not a system DLL, the app will not start on clean machines."
        }
    }
}

Get-Process -Name DomLoader -ErrorAction SilentlyContinue |
    Where-Object { $_.Path -and $_.Path.StartsWith($DistDir, [System.StringComparison]::OrdinalIgnoreCase) } |
    ForEach-Object { Write-Host "Stopping running DomLoader (pid $($_.Id)) to release file locks..."; Stop-Process -Id $_.Id -Force }

if (Test-Path $DistDir) { Remove-Item $DistDir -Recurse -Force }
New-Item -ItemType Directory -Path $DistDir -Force | Out-Null

$DistExe = Join-Path $DistDir 'DomLoader.exe'
Copy-Item $ReleaseExe $DistExe
Copy-Item $LauncherExe (Join-Path $DistDir 'DomLoader.com')
# Deliberately not stripped: Cargo already dropped the debug info, and a
# panic backtrace needs the symbol table that is left.
Write-Host "Packaged exe: $([math]::Round((Get-Item $DistExe).Length / 1MB, 1)) MB, symbols kept for panic backtraces." -ForegroundColor DarkGray

foreach ($dll in $toShip) {
    Copy-Item $dll.Source (Join-Path $DistDir $dll.Name)
}
$readme = Join-Path $ProjectRoot 'README.md'
if (Test-Path $readme) { Copy-Item $readme (Join-Path $DistDir 'README.md') }
# GPL-3.0: the license travels with every binary distribution
Copy-Item (Join-Path $ProjectRoot 'LICENSE') (Join-Path $DistDir 'LICENSE')
# and 7-Zip's (LGPL + unRAR restriction), which the exe embeds, with its
# source as the LGPL asks
Copy-Item (Join-Path $ProjectRoot 'vendor/7zip/License.txt') (Join-Path $DistDir 'LICENSE-7zip.txt')
Copy-Item (Join-Path $ProjectRoot 'vendor/7zip/7zip-src.tar.xz') (Join-Path $DistDir '7zip-src.tar.xz')
# and the licenses of the Rust crates compiled in (tools/third-party-licenses.sh)
Copy-Item (Join-Path $ProjectRoot 'THIRD-PARTY-LICENSES.txt') (Join-Path $DistDir 'THIRD-PARTY-LICENSES.txt')

if (Test-Path $DllCacheDir) { Remove-Item $DllCacheDir -Recurse -Force }

if (-not $SkipZip) {
    if (Test-Path $ZipPath) { Remove-Item $ZipPath -Force }
    Write-Host "`nCreating $ZipPath ..."
    Compress-Archive -Path $DistDir -DestinationPath $ZipPath -CompressionLevel Optimal
} else {
    Write-Host "`nSkipping zip (-SkipZip)."
}

# a build ships each number once; a repackaging (-SkipBuild) ships the same one
if (-not $SkipBuild -and -not $KeepVersion) {
    Write-Host ''
    Step-Version $Version
}

Remove-CheckoutBuildDirs

Write-Host "`n=== Deploy complete ===" -ForegroundColor Cyan
if (Test-Path $DistDir) {
    Get-ChildItem $DistDir | ForEach-Object {
        $mb = [math]::Round($_.Length / 1MB, 2)
        Write-Host ("  {0,-28} {1,8} MB" -f $_.Name, $mb)
    }
    Write-Host "Folder : $DistDir"
}
if (Test-Path $ZipPath) {
    $zipMb = [math]::Round((Get-Item $ZipPath).Length / 1MB, 2)
    Write-Host "Archive: $ZipPath ($zipMb MB)"
}
Write-Host "`nThe zip can be copied to any x64 Windows machine; no Rust install required." -ForegroundColor Green
