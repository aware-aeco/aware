# M0(a) guest side: runs INSIDE Windows Sandbox (no network) from geometry-offline.wsb's LogonCommand.
# Installs the two mapped CPython 3.12 builds per-user, runs Guest, then Validate, and writes the log next to the report.
$ErrorActionPreference = 'Stop'
$repo = 'C:\aware'; $ev = 'C:\g872'; $inst = 'C:\installers'
$log = "$ev\out\guest.log"
Start-Transcript -Path $log -Force | Out-Null
try {
    function Step($m) { "$(Get-Date -Format HH:mm:ss) $m" | Add-Content "$ev\out\steps.txt" }
    Step 'guest started'
    # The gate binds the checkout with `git rev-parse HEAD`; the host's Git for Windows is mapped read-only at C:\git.
    # The mapped clone belongs to the host user, so trust it for this process only (no global config is written).
    $env:PATH = "C:\git\cmd;$env:PATH"
    $env:GIT_CONFIG_COUNT = '1'; $env:GIT_CONFIG_KEY_0 = 'safe.directory'; $env:GIT_CONFIG_VALUE_0 = '*'
    Step 'checking git HEAD'
    Push-Location $repo; $head = (git rev-parse HEAD); Pop-Location
    if ($LASTEXITCODE -ne 0 -or $head -ne 'd11fe472d9e93b4bd5b6c79611b6eb5f9e2f0e09') { throw "C:\aware is not the candidate checkout (HEAD '$head')." }
    Step "HEAD ok: $head"
    $main = Get-ChildItem "$inst\python-3.12.10-amd64.exe"; $alt = Get-ChildItem "$inst\python-3.12.9-amd64.exe"
    function Install-Python($exe, $dir, $name) {
        # Bounded and logged: a silent installer that waits on anything is reported, not left hanging.
        $p = Start-Process $exe -ArgumentList '/quiet', 'InstallAllUsers=0', 'Include_launcher=0', 'Shortcuts=0', 'AssociateFiles=0', 'Include_test=0', 'Include_doc=0', 'Include_dev=0', 'Include_tcltk=0', 'Include_debug=0', 'Include_symbols=0', "TargetDir=$dir", '/log', "$ev\out\$name.log" -PassThru
        if (-not $p.WaitForExit(900000)) { throw "$name installer did not finish in 15 minutes (see out\$name*.log)." }
        if ($p.ExitCode -ne 0 -or -not (Test-Path "$dir\python.exe")) { throw "$name installer exit $($p.ExitCode)." }
    }
    # Windows keeps one 3.12 patch per user (a second install exits 1638), so install the older build first, keep a
    # copy of its directory as the replacement Python, then let 3.12.10 upgrade over it. A CPython directory runs from a copy.
    # The upgrade keeps the earlier install's directory (its TargetDir is ignored), so both go to C:\py312.
    Install-Python $alt.FullName 'C:\py312' 'py-3.12.9'
    Copy-Item 'C:\py312' 'C:\py312alt' -Recurse
    Step 'installed 3.12.9 and copied it'
    Install-Python $main.FullName 'C:\py312' 'py-3.12.10'
    Step 'installed 3.12.10'
    $v = (& 'C:\py312alt\python.exe' -I --version)
    if ($v -ne 'Python 3.12.9') { throw "copied replacement Python reports '$v'." }
    $v = (& 'C:\py312\python.exe' -I --version)
    if ($v -ne 'Python 3.12.10') { throw "upgraded base Python reports '$v'." }
    # aware.exe links the Visual C++ runtime dynamically (imports VCRUNTIME140.dll), which a clean Windows image lacks:
    # without it the CLI exits 0xC0000135 before printing anything. That is a separate AWARE finding; when the
    # Microsoft redistributable is staged, install it so the rest of the gate can run, and say so in the steps log.
    if (Test-Path "$inst\vc_redist.x64.exe") {
        $p = Start-Process "$inst\vc_redist.x64.exe" -ArgumentList '/install', '/quiet', '/norestart', '/log', "$ev\out\vcredist.log" -PassThru
        if (-not $p.WaitForExit(900000) -or $p.ExitCode -notin 0, 3010) { throw "VC++ runtime install failed ($($p.ExitCode))." }
        Step 'installed VC++ runtime 14.50 (aware.exe needs VCRUNTIME140.dll)'
    }
    $gate = @{ FloLessPython = 'C:\py312\python.exe'; Commit = 'd11fe472d9e93b4bd5b6c79611b6eb5f9e2f0e09'; RunId = 46984789267; RunAttempt = 1; EvidenceRoot = $ev }
    # Python writes its reason to stderr, which the transcript does not keep; copy every stream into out\gate-output.txt.
    $out = "$ev\out\gate-output.txt"
    & "$repo\spikes\m0\run-geometry-offline.ps1" -Mode Guest @gate -ReplacementPython 'C:\py312alt\python.exe' *>&1 | Tee-Object -FilePath $out -Append
    Step 'guest mode done'
    & "$repo\spikes\m0\run-geometry-offline.ps1" -Mode Validate @gate *>&1 | Tee-Object -FilePath $out -Append
    'GATE PASS' | Set-Content "$ev\out\result.txt"
} catch {
    Step "failed: $($_.Exception.Message)"
    "GATE FAIL: $($_.Exception.Message)" | Set-Content "$ev\out\result.txt"
} finally { Stop-Transcript | Out-Null }
