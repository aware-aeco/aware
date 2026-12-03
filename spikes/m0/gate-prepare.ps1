# M0(a) host side, run ONCE online on the host before the sandbox (#872 offline gate, #913).
# It downloads (about 52 MB of CI artifacts + the locked wheels + two python.org installers), so the person running it
# approves those downloads by running it. Nothing here installs anything on the host.
#   pwsh -File spikes\m0\gate-prepare.ps1
[CmdletBinding()]
param(
    [string]$Root = 'C:\g872',
    [long]$RunId = 46984789267,            # Geometry M1 on main after aware#916 (gate drive-root fix), success
    [int]$RunAttempt = 1,
    [string]$Commit = 'd11fe472d9e93b4bd5b6c79611b6eb5f9e2f0e09',
    [string]$HostPython = 'py',            # a CPython 3.12 on the host, used only for Prepare
    [string]$MainVersion = '3.12.10',      # the FloLess-managed line (owner rule D-E)
    [string]$AltVersion = '3.12.9',        # a DIFFERENT 3.12 patch build for the stale-Python fallback check
    [string]$Checkout = 'C:\g872-repo-d11fe47b'      # self-contained clone at $Commit; the gate binds it with `git rev-parse HEAD`
)
$ErrorActionPreference = 'Stop'
$wt = Split-Path (Split-Path $PSScriptRoot)
New-Item -ItemType Directory -Force -Path "$Root\normal", "$Root\windows", "$Root\installers", "$Root\out" | Out-Null

# 1. The CI evidence this gate certifies (gh must be signed in to aware-aeco).
if (-not (Test-Path "$Root\normal\aware.exe")) { gh run download $RunId --repo aware-aeco/aware --name "geometry-m1-normal-$RunAttempt" --dir "$Root\normal" }
if (-not (Test-Path "$Root\windows\report.json")) { gh run download $RunId --repo aware-aeco/aware --name "geometry-m1-evidence-$RunAttempt" --dir "$Root\windows" }
if (-not (Test-Path "$Root\windows\report.json")) { throw "The evidence artifact has no report.json; check its layout under $Root\windows." }

# 2. The two CPython installers the guest installs offline (official python.org builds).
foreach ($v in $MainVersion, $AltVersion) {
    $f = "$Root\installers\python-$v-amd64.exe"
    if (-not (Test-Path $f)) { Invoke-WebRequest "https://www.python.org/ftp/python/$v/python-$v-amd64.exe" -OutFile $f }
}

# 2b. Portable PowerShell 7 for the guest: the gate script needs .NET (Core) APIs and the sandbox ships only 5.1.
$pwshZip = "$Root\installers\pwsh.zip"
if (-not (Test-Path $pwshZip)) { Invoke-WebRequest 'https://github.com/PowerShell/PowerShell/releases/download/v7.5.4/PowerShell-7.5.4-win-x64.zip' -OutFile $pwshZip }

# 2c. The candidate checkout. The spike worktree is NOT at $Commit, so the gate runs from a separate shallow clone
#     detached at $Commit (its own .git, so it still works when mapped into the sandbox). The spike scripts are copied in
#     untracked; every tracked file stays exactly the candidate's.
if (-not (Test-Path "$Checkout\.git")) {
    git init -q $Checkout
    git -C $Checkout fetch -q --depth 1 "file:///$((Split-Path (git -C $wt rev-parse --git-common-dir)) -replace '\\','/')" $Commit
    git -C $Checkout -c advice.detachedHead=false checkout -q FETCH_HEAD
}
if ((git -C $Checkout rev-parse HEAD) -ne $Commit -or (git -C $Checkout status --porcelain --untracked-files=no)) { throw "$Checkout is not a clean checkout of $Commit." }
New-Item -ItemType Directory -Force -Path "$Checkout\spikes\m0" | Out-Null
Copy-Item "$wt\spikes\m0\run-geometry-offline.ps1", "$wt\spikes\m0\gate-guest.ps1" "$Checkout\spikes\m0\" -Force

# 3. Prepare (online): checks artifact identity and downloads the locked OCP/VTK wheels into the evidence root.
$py = (& $HostPython -3.12 -c "import sys; print(sys.executable)").Trim()
& "$Checkout\spikes\m0\run-geometry-offline.ps1" -Mode Prepare -FloLessPython $py -Commit $Commit -RunId $RunId -RunAttempt $RunAttempt -EvidenceRoot $Root

Write-Host "Prepared $Root. Next: open spikes\m0\geometry-offline.wsb (Windows Sandbox, no network)."
