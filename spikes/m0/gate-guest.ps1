# M0(a) guest side: runs INSIDE Windows Sandbox (no network) from geometry-offline.wsb's LogonCommand.
# Installs the two mapped CPython 3.12 builds per-user, runs Guest, then Validate, and writes the log next to the report.
$ErrorActionPreference = 'Stop'
$repo = 'C:\aware'; $ev = 'C:\g872'; $inst = 'C:\installers'
$log = "$ev\out\guest.log"
Start-Transcript -Path $log -Force | Out-Null
try {
    $main = Get-ChildItem "$inst\python-3.12.10-amd64.exe"; $alt = Get-ChildItem "$inst\python-3.12.9-amd64.exe"
    Start-Process $main.FullName -ArgumentList '/quiet', 'InstallAllUsers=0', 'Include_launcher=0', 'TargetDir=C:\py312' -Wait
    Start-Process $alt.FullName -ArgumentList '/quiet', 'InstallAllUsers=0', 'Include_launcher=0', 'TargetDir=C:\py312alt' -Wait
    $gate = @{ FloLessPython = 'C:\py312\python.exe'; Commit = '3f4af96bdcd0d1a2398524e3bd293e70ad85bb30'; RunId = 46663895363; RunAttempt = 1; EvidenceRoot = $ev }
    & "$repo\spikes\m0\run-geometry-offline.ps1" -Mode Guest @gate -ReplacementPython 'C:\py312alt\python.exe'
    & "$repo\spikes\m0\run-geometry-offline.ps1" -Mode Validate @gate
    'GATE PASS' | Set-Content "$ev\out\result.txt"
} catch {
    "GATE FAIL: $($_.Exception.Message)" | Set-Content "$ev\out\result.txt"
} finally { Stop-Transcript | Out-Null }
