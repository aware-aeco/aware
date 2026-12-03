[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Prepare', 'Guest', 'Validate')][string]$Mode,
    [Parameter(Mandatory)][string]$FloLessPython,
    [Parameter(Mandatory)][ValidatePattern('\A[0-9a-f]{40}\z')][string]$Commit,
    [Parameter(Mandatory)][ValidateRange(1, [long]::MaxValue)][long]$RunId,
    [Parameter(Mandatory)][ValidateRange(1, [int]::MaxValue)][int]$RunAttempt,
    [Parameter(Mandatory)][string]$EvidenceRoot,
    [string]$ReplacementPython
)

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../..')).Path
if (![IO.Path]::IsPathFullyQualified($FloLessPython) -or
    !(Test-Path -LiteralPath $FloLessPython -PathType Leaf)) {
    throw 'Supply the absolute path to the FloLess-managed x64 CPython 3.12 python.exe.'
}
$evidence = (Resolve-Path -LiteralPath $EvidenceRoot).Path
$wheels = Join-Path $evidence 'wheels'
$report = Join-Path $evidence 'geometry-offline.json'
$common = @('--commit', $Commit, '--run-id', "$RunId", '--run-attempt', "$RunAttempt",
    '--normal', (Join-Path $evidence 'normal'), '--windows-report', (Join-Path $evidence 'windows/report.json'))

function Invoke-Python([string[]]$Arguments) {
    & $FloLessPython @Arguments
    if ($LASTEXITCODE -ne 0) { throw "Geometry offline $Mode failed (exit $LASTEXITCODE)." }
}

Push-Location $root
try {
    Invoke-Python -Arguments @('-I', '-c', 'import struct, sys; sys.exit(not (sys.platform == "win32" and sys.implementation.name == "cpython" and sys.version_info[:2] == (3, 12) and struct.calcsize("P") == 8))')
    $gate = @('-B', 'geometry-worker/offline-gate.py')
    switch ($Mode) {
        Prepare {
            Invoke-Python -Arguments ($gate + @('precheck') + $common)
            Invoke-Python -Arguments @('-I', '-m', 'pip', 'download', '--only-binary=:all:', '--no-deps',
                '--require-hashes', '-r', 'geometry-worker/win-amd64-cp312.requirements.lock', '-d', $wheels)
        }
        Guest {
            if (!$ReplacementPython -or ![IO.Path]::IsPathFullyQualified($ReplacementPython) -or
                !(Test-Path -LiteralPath $ReplacementPython -PathType Leaf)) {
                throw 'Supply a separate absolute python.exe path for a different CPython 3.12 patch build.'
            }
            Invoke-Python -Arguments ($gate + @('guest') + $common + @('--wheels', $wheels,
                '--python', $FloLessPython, '--replacement-python', $ReplacementPython, '--report', $report))
        }
        Validate {
            Invoke-Python -Arguments ($gate + @('validate') + $common + @('--report', $report))
        }
    }
} finally {
    Pop-Location
}
