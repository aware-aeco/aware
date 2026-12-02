# M0(a) guest side: runs INSIDE Windows Sandbox (no network) from geometry-offline.wsb's LogonCommand.
# Installs the two mapped CPython 3.12 builds per-user, runs Guest, then Validate, and writes the log next to the report.
$ErrorActionPreference = 'Stop'
$repo = 'C:\aware'; $ev = 'C:\g872'; $inst = 'C:\installers'
$log = "$ev\out\guest.log"
Start-Transcript -Path $log -Force | Out-Null
try {
    # The gate binds the checkout with `git rev-parse HEAD`; the host's Git for Windows is mapped read-only at C:\git.
    # The mapped clone belongs to the host user, so trust it for this process only (no global config is written).
    $env:PATH = "C:\git\cmd;$env:PATH"
    $env:GIT_CONFIG_COUNT = '1'; $env:GIT_CONFIG_KEY_0 = 'safe.directory'; $env:GIT_CONFIG_VALUE_0 = '*'
    Push-Location $repo; $head = (git rev-parse HEAD); Pop-Location
    if ($LASTEXITCODE -ne 0 -or $head -ne '3f4af96bdcd0d1a2398524e3bd293e70ad85bb30') { throw "C:\aware is not the candidate checkout (HEAD '$head')." }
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
