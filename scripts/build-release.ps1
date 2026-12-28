# Builds the release exe and gives it its public name, mecres.resource.monitor.exe.
# Cargo doesn't allow dots in a program's name, so it builds
# MecresResourceMonitor.exe and this script renames it. Every release, check
# and Store package uses this script, so they all ship the same name.
#   powershell -ExecutionPolicy Bypass -File scripts\build-release.ps1
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
Push-Location $root
try {
    cargo build --release --locked
    if ($LASTEXITCODE) { throw 'cargo build failed' }
} finally {
    Pop-Location
}
$out = Join-Path $target 'release\mecres.resource.monitor.exe'
# Copied, not moved: cargo then knows it has nothing to build again.
Copy-Item (Join-Path $target 'release\MecresResourceMonitor.exe') $out -Force
"Built $out"
