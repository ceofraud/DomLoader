# Shared build settings for run.ps1 and deploy.ps1; the PowerShell twin of
# tools/build-env.sh (see there for why builds live outside the checkout).
#
#   $DomLoaderBuildDir\container-target  binaries copied out of the builder
#   $DomLoaderBuildDir\dist              packaged releases
#
# Cargo's own target dir is NOT on the Windows side: it lives in a named
# volume ($TargetVolume) on the container VM's native filesystem. Writing
# tens of thousands of small build files across the WSL-to-Windows bridge
# (and past Defender's real-time scan) made builds several times slower.
# Copy-BuilderOutput brings the few files the scripts need back out.
#
# DOMLOADER_BUILD_DIR defaults to %LOCALAPPDATA%\domloader-build. Dot-source this
# after setting $ProjectRoot.

$DomLoaderBuildDir = $env:DOMLOADER_BUILD_DIR
if (-not $DomLoaderBuildDir) {
    $DomLoaderBuildDir = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'domloader-build'
}
$ContainerTargetDir = Join-Path $DomLoaderBuildDir 'container-target'
$DistRoot = Join-Path $DomLoaderBuildDir 'dist'
# A bind mount's source has to exist before the container starts.
New-Item -ItemType Directory -Path $ContainerTargetDir -Force | Out-Null
$DomLoaderBuildDir = (Resolve-Path $DomLoaderBuildDir).Path

# Deletes build output that still ended up in the checkout - a plain `cargo`
# run on the host, or a sync client's conflict copy of one ("target 2") - so
# the synced folder stops carrying gigabytes of it. Does nothing when the
# build dir is itself inside the checkout (CI).
function Remove-CheckoutBuildDirs {
    $root = (Resolve-Path $ProjectRoot).Path.TrimEnd('\', '/')
    if ("$DomLoaderBuildDir\".StartsWith("$root\", [StringComparison]::OrdinalIgnoreCase)) { return }
    $stray = @(Get-ChildItem -Path $root -Directory -Filter 'target*' -Force -ErrorAction SilentlyContinue)
    $stray += @(Get-Item -Path (Join-Path $root 'container-target'), (Join-Path $root 'dist') -Force -ErrorAction SilentlyContinue)
    foreach ($dir in $stray) {
        Write-Host "Removing stray build output in the checkout: $($dir.FullName)" -ForegroundColor DarkGray
        # Retried once: Explorer or a sync client can drop a desktop.ini or
        # similar into a folder while it is being emptied.
        try { Remove-Item -LiteralPath $dir.FullName -Recurse -Force }
        catch { Remove-Item -LiteralPath $dir.FullName -Recurse -Force }
    }
}

# version.json is the one place the version is set; see prepare_version in
# tools/build-env.sh for the scheme. Initialize-Version completes a bare
# major.minor with .0, copies it into Cargo.toml and Cargo.lock and returns it; Step-Version moves
# all three one patch past the version a deploy just built.
$VersionJson = Join-Path $ProjectRoot 'version.json'

function Initialize-Version {
    $v = [string](Get-Content $VersionJson -Raw | ConvertFrom-Json).version
    if ($v -match '^\d+\.\d+$') { $v = "$v.0" }
    if ($v -notmatch '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$') {
        throw "$VersionJson has version `"$v`"; expected major.minor or major.minor.patch"
    }
    Write-Version $v
    return $v
}

function Step-Version {
    param([string]$Built)
    $parts = $Built.Split('.')
    $next = '{0}.{1}.{2}' -f $parts[0], $parts[1], ([int]$parts[2] + 1)
    Write-Version $next
    Write-Host "Next build   : $next (version.json)" -ForegroundColor Cyan
}

function Write-Version {
    param([string]$Version)
    Set-TextIfChanged $VersionJson "{`n  `"version`": `"$Version`"`n}`n"

    $toml = Join-Path $ProjectRoot 'Cargo.toml'
    $lines = (Get-Content $toml -Raw) -split "`n"
    $inPackage = $false
    for ($i = 0; $i -lt $lines.Count; $i++) {
        if ($lines[$i].StartsWith('[')) { $inPackage = $lines[$i] -eq '[workspace.package]' }
        if ($inPackage -and $lines[$i].StartsWith('version = ')) { $lines[$i] = "version = `"$Version`"" }
    }
    Set-TextIfChanged $toml ($lines -join "`n")

    # the workspace's own crates are the lock entries without a source line
    $lock = Join-Path $ProjectRoot 'Cargo.lock'
    $lines = (Get-Content $lock -Raw) -split "`n"
    for ($i = 1; $i -lt $lines.Count; $i++) {
        if ($lines[$i - 1].StartsWith('name = ') -and $lines[$i].StartsWith('version = ') -and
            -not ($i + 1 -lt $lines.Count -and $lines[$i + 1].StartsWith('source = '))) {
            $lines[$i] = "version = `"$Version`""
        }
    }
    Set-TextIfChanged $lock ($lines -join "`n")
}

# Leaves an unchanged file alone, so cargo doesn't rebuild over a new mtime.
# Written as UTF-8 without a BOM and with the text's own (LF) line endings.
function Set-TextIfChanged {
    param([string]$Path, [string]$Text)
    if ((Get-Content $Path -Raw) -cne $Text) {
        [System.IO.File]::WriteAllText($Path, $Text, (New-Object System.Text.UTF8Encoding $false))
    }
}

$ContainerEngine = $env:CONTAINER_ENGINE
if (-not $ContainerEngine) {
    if (Get-Command podman -ErrorAction SilentlyContinue) {
        $ContainerEngine = 'podman'
    } elseif (Get-Command docker -ErrorAction SilentlyContinue) {
        $ContainerEngine = 'docker'
    } else {
        throw 'Neither podman nor docker is available. Install one, or set CONTAINER_ENGINE.'
    }
}
if (-not (Get-Command $ContainerEngine -ErrorAction SilentlyContinue)) {
    throw "Container engine '$ContainerEngine' was not found."
}

$ContainerImage = if ($env:DOMLOADER_RUST_IMAGE) { $env:DOMLOADER_RUST_IMAGE } else { 'domloader-rust-builder' }
$RegistryVolume = if ($env:DOMLOADER_CARGO_REGISTRY_VOLUME) { $env:DOMLOADER_CARGO_REGISTRY_VOLUME } else { 'domloader-cargo-registry' }
$GitVolume = if ($env:DOMLOADER_CARGO_GIT_VOLUME) { $env:DOMLOADER_CARGO_GIT_VOLUME } else { 'domloader-cargo-git' }
$TargetVolume = if ($env:DOMLOADER_CARGO_TARGET_VOLUME) { $env:DOMLOADER_CARGO_TARGET_VOLUME } else { 'domloader-cargo-target' }

Write-Host "Build dir    : $DomLoaderBuildDir" -ForegroundColor Cyan
Write-Host "Container engine: $ContainerEngine" -ForegroundColor DarkGray

# Podman on Windows runs containers in a WSL machine that doesn't come back
# by itself after a reboot, so every build then failed with "cannot
# connect". When podman can't reach it, start the default machine and wait.
#
# Its own scope with $ErrorActionPreference = 'Continue': the calling
# scripts set 'Stop', under which Windows PowerShell 5.1 turns a native
# command's redirected stderr ("cannot connect", exactly what's expected
# here) into a terminating error.
function Start-PodmanMachineIfNeeded {
    $ErrorActionPreference = 'Continue'
    if ((Split-Path $ContainerEngine -Leaf) -notmatch '^podman(\.exe)?$') { return }
    & $ContainerEngine info *> $null
    if ($LASTEXITCODE -eq 0) { return }

    $machines = @(& $ContainerEngine machine list --format '{{.Name}}|{{.Default}}|{{.Running}}' 2>$null |
        Where-Object { $_ })
    if ($machines.Count -eq 0) {
        throw "Podman can't reach its service, and there is no podman machine to start. Create one with 'podman machine init'."
    }
    # the default machine, else the first; the list marks the default with
    # a trailing '*'
    $default = $machines | Where-Object { $_.Split('|')[1] -eq 'true' } | Select-Object -First 1
    if (-not $default) { $default = $machines[0] }
    $fields = $default.Split('|')
    $machine = $fields[0].TrimEnd('*')

    if ($fields[2] -eq 'true') {
        # still booting, or podman points at another connection: starting
        # it again would only fail, so just give it time
        Write-Host "Podman machine '$machine' is running but not answering yet; waiting..." -ForegroundColor Yellow
    } else {
        Write-Host "Podman machine '$machine' is not running; starting it..." -ForegroundColor Yellow
        # also fails when it is already starting; the wait below decides
        & $ContainerEngine machine start $machine
    }
    for ($i = 0; $i -lt 60; $i++) {
        & $ContainerEngine info *> $null
        if ($LASTEXITCODE -eq 0) { return }
        Start-Sleep -Seconds 1
    }
    throw "Podman machine '$machine' did not become reachable. Check 'podman machine list' and 'podman system connection list'."
}
Start-PodmanMachineIfNeeded

Write-Host "Ensuring Rust builder image: $ContainerImage" -ForegroundColor DarkGray
& $ContainerEngine build --tag $ContainerImage --file (Join-Path $ProjectRoot 'Containerfile') $ProjectRoot
if ($LASTEXITCODE -ne 0) { throw "Container image build failed with exit code $LASTEXITCODE" }

# The checkout is /workspace, cargo writes to /cache/target (a subdirectory
# of the target volume, since `cargo clean` cannot remove a mount point),
# and the build dir is /build, so Copy-BuilderOutput and packaging steps
# reach /build/container-target and /build/dist.
function Invoke-BuilderContainer {
    param([Parameter(ValueFromRemainingArguments = $true)][string[]]$Args)
    & $ContainerEngine run --rm `
        --mount "type=bind,source=$ProjectRoot,target=/workspace" `
        --mount "type=bind,source=$DomLoaderBuildDir,target=/build" `
        --mount "type=volume,source=$RegistryVolume,target=/usr/local/cargo/registry" `
        --mount "type=volume,source=$GitVolume,target=/usr/local/cargo/git" `
        --mount "type=volume,source=$TargetVolume,target=/cache" `
        --env CARGO_TARGET_DIR=/cache/target `
        --workdir /workspace $ContainerImage @Args
    if ($LASTEXITCODE -ne 0) { throw "Container command failed (exit $LASTEXITCODE): $($Args -join ' ')" }
}

# Copies a file from cargo's target volume to the same relative path under
# $ContainerTargetDir, e.g. 'x86_64-pc-windows-gnu/release/DomLoader.exe'.
function Copy-BuilderOutput {
    param([Parameter(Mandatory = $true)][string]$RelativePath)
    $rel = $RelativePath.Replace('\', '/')
    $dir = $rel.Substring(0, [Math]::Max(0, $rel.LastIndexOf('/')))
    # No quotes in the script: Windows PowerShell 5.1 mangles embedded
    # quotes in native-command arguments.
    Invoke-BuilderContainer sh -c "mkdir -p /build/container-target/$dir && cp /cache/target/$rel /build/container-target/$rel"
}

# Deletes cargo's target volume contents so the next build starts from
# scratch. A plain `cargo clean` in the checkout no longer reaches it.
function Clear-BuilderTarget {
    Write-Host "Cleaning cargo target volume $TargetVolume" -ForegroundColor DarkGray
    Invoke-BuilderContainer cargo clean
}
