# Rebuilds crates/core/data/windows-processes.txt: the exe names that are part
# of Windows. Run it before a release on an up-to-date Windows 11 PC, and look
# at the diff before committing. Names are only added, never dropped, so names
# from other Windows versions and editions stay.
#
# A name gets in only if its file is in one of Windows' own folders and carries
# the "Windows System Component" signature (key usage 1.3.6.1.4.1.311.10.3.6).
# Drivers' programs (DriverStore) and other vendors' files never qualify.
# Read-only: it changes nothing on the PC except that one text file.
param([string]$Out = (Join-Path $PSScriptRoot '..\crates\core\data\windows-processes.txt'))
$ErrorActionPreference = 'Stop'
$win = $env:SystemRoot
$files = @(
    Get-ChildItem "$win\*.exe" -File
    Get-ChildItem "$win\System32", "$win\SysWOW64" -Filter *.exe -File -ErrorAction SilentlyContinue
    'System32\wbem', 'System32\oobe', 'System32\Speech_OneCore\common', 'SysWOW64\wbem', 'SystemApps', 'ImmersiveControlPanel', 'servicing', 'UUS' |
        ForEach-Object { Join-Path $win $_ } | Where-Object { Test-Path $_ } |
        ForEach-Object { Get-ChildItem $_ -Filter *.exe -File -Recurse -ErrorAction SilentlyContinue }
    "$env:ProgramData\Microsoft\Windows Defender\Platform", "$env:ProgramFiles\Windows Defender" | Where-Object { Test-Path $_ } |
        ForEach-Object { Get-ChildItem $_ -Filter *.exe -File -Recurse -ErrorAction SilentlyContinue }
)
$names = [System.Collections.Generic.SortedSet[string]]::new([StringComparer]::Ordinal)
if (Test-Path $Out) { Get-Content $Out | Where-Object { $_ -and $_ -notlike '#*' } | ForEach-Object { [void]$names.Add($_.Trim()) } }
$before = $names.Count
foreach ($g in ($files | Group-Object { $_.Name.ToLowerInvariant() })) {
    if ($names.Contains($g.Name)) { continue }
    foreach ($f in $g.Group) {
        $s = Get-AuthenticodeSignature -LiteralPath $f.FullName
        if ($s.Status -eq 'Valid' -and $s.SignerCertificate.EnhancedKeyUsageList.ObjectId -contains '1.3.6.1.4.1.311.10.3.6') {
            [void]$names.Add($g.Name); break
        }
    }
}
$head = '# Exe names that are part of Windows. Made by scripts/update-windows-process-list.ps1.',
        '# A name alone never makes a process part of Windows: see crates/core/src/origin.rs.'
New-Item -ItemType Directory -Force (Split-Path $Out) | Out-Null
[IO.File]::WriteAllText($Out, (($head + $names) -join "`n") + "`n")
"$($names.Count) names ($($names.Count - $before) new)"
