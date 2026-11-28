<#
.SYNOPSIS
    Build and run the DomLoader app.

.DESCRIPTION
    Compiles in the Rust builder image declared in Containerfile (Podman
    preferred, Docker fallback; Rust/MinGW not required on the host), then
    launches the resulting Windows binary. Pass -Release for the optimised
    build instead of debug. Builds are incremental (cargo's target dir is
    kept in a container volume between runs); pass -Clean to start from an
    empty target dir. The built exe is copied outside the checkout, under %LOCALAPPDATA%\domloader-build (override with
    DOMLOADER_BUILD_DIR).

.EXAMPLE
    .\run.ps1
    .\run.ps1 -Release
    .\run.ps1 -Clean
#>
param(
    [switch]$Release,
    [switch]$Clean,
    # Still accepted from old command lines; incremental is now the default.
    [switch]$NoClean
)

$Package = 'domloader'
$ExeName = 'DomLoader.exe'

$ErrorActionPreference = 'Stop'

$ProjectRoot = $PSScriptRoot
if (-not $ProjectRoot) { $ProjectRoot = (Get-Location).Path }

Write-Host "Project root : $ProjectRoot" -ForegroundColor Cyan

. (Join-Path $ProjectRoot 'tools\build-env.ps1')

# Single source of truth for the shipped version: also read by deploy.ps1 and
# copied into the Cargo files (the CTCP VERSION reply reads it from there),
# but only a deploy advances it.
$Version = Initialize-Version
Write-Host "Version      : $Version" -ForegroundColor Cyan

# Up front rather than afterwards: the script ends by running the app.
Remove-CheckoutBuildDirs

if ($Clean) { Clear-BuilderTarget }

$CargoArgs = @('build', '-p', $Package, '--target', 'x86_64-pc-windows-gnu')
if ($Release) { $CargoArgs += '--release' }
Write-Host "Building $Package in $ContainerImage..." -ForegroundColor Cyan
Invoke-BuilderContainer cargo @CargoArgs

$targetDir = if ($Release) { 'release' } else { 'debug' }
$exeRel = "x86_64-pc-windows-gnu/$targetDir/$ExeName"
Copy-BuilderOutput $exeRel
$exe = Join-Path $ContainerTargetDir $exeRel
if (-not (Test-Path $exe)) {
    throw "Built binary not found at $exe"
}

Write-Host "Launching $exe" -ForegroundColor Green
& $exe
