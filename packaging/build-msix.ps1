# Builds the Microsoft Store package: target\store\*.msix.
# The Store signs it, so no certificate is needed. Run from anywhere.
# Crash reports and usage data need MECRES_SENTRY_DSN, MECRES_POSTHOG_KEY and
# MECRES_POSTHOG_HOST set; without them the build stops unless -NoTelemetry.
param(
    [Parameter(Mandatory)][string]$IdentityName,          # e.g. 12345Mecres.ResourceMonitor
    [Parameter(Mandatory)][string]$Publisher,             # e.g. CN=1A2B3C4D-...
    [Parameter(Mandatory)][string]$PublisherDisplayName,
    [string]$DisplayName = 'Mecres Resource Monitor',
    [Parameter(Mandatory)][ValidatePattern('^\d{4}\.\d{1,2}\.\d{1,2}$')][string]$Version,
    [switch]$NoTelemetry
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
if (-not $NoTelemetry -and -not ($env:MECRES_SENTRY_DSN -and $env:MECRES_POSTHOG_KEY)) {
    throw 'MECRES_SENTRY_DSN and MECRES_POSTHOG_KEY are not set. Set them, or pass -NoTelemetry.'
}

$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
$env:MRM_VERSION = $Version
Push-Location $root
try {
    & "$root\scripts\build-release.ps1"
} finally {
    Pop-Location
    Remove-Item Env:MRM_VERSION
}

$layout = Join-Path $root 'target\store\layout'
if (Test-Path $layout) { Remove-Item $layout -Recurse -Force }
New-Item -ItemType Directory -Force "$layout\Assets" | Out-Null
Copy-Item "$root\target\release\Mecres.Resource.Monitor.exe" $layout
Copy-Item "$root\LICENSE" $layout

Add-Type -AssemblyName System.Drawing
$icon = [System.Drawing.Image]::FromFile("$root\branding\signature-rings\png\icon-rounded\signature-rings-icon-1024.png")
function Save-Logo($name, $size) {
    $bmp = [System.Drawing.Bitmap]::new($size, $size)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.InterpolationMode = 'HighQualityBicubic'
    $g.PixelOffsetMode = 'HighQuality'
    $g.DrawImage($icon, 0, 0, $size, $size)
    $g.Dispose()
    $bmp.Save("$layout\Assets\$name", [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
}
Save-Logo 'StoreLogo.png' 50
Save-Logo 'Square150x150Logo.png' 150
Save-Logo 'Square44x44Logo.png' 44
$icon.Dispose()

$esc = { param($s) [System.Security.SecurityElement]::Escape($s) }
$xml = Get-Content "$PSScriptRoot\AppxManifest.xml" -Raw
# The Store wants four parts with the last one 0.
$values = @{ IdentityName = $IdentityName; Publisher = $Publisher; PublisherDisplayName = $PublisherDisplayName
    DisplayName = $DisplayName; Version = "$Version.0" }
foreach ($k in $values.Keys) { $xml = $xml.Replace("{$k}", (& $esc $values[$k])) }
[IO.File]::WriteAllText("$layout\AppxManifest.xml", $xml)

$makeappx = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makeappx.exe" |
    Sort-Object FullName | Select-Object -Last 1
if (-not $makeappx) { throw 'makeappx.exe not found: install the Windows SDK.' }
$out = Join-Path $root "target\store\Mecres.Resource.Monitor_$Version.0_x64.msix"
& $makeappx.FullName pack /o /d $layout /p $out
if ($LASTEXITCODE) { throw 'makeappx failed' }
"Built $out"
