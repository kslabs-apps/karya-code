param(
    [Parameter(Mandatory = $true)][string]$RunId,
    [Parameter(Mandatory = $true)][string]$StatusFile,
    [Parameter(Mandatory = $true)][string]$RepoDir,
    [Parameter(Mandatory = $true)][string]$DataDir
)

$ErrorActionPreference = 'Stop'
$lines = New-Object System.Collections.Generic.List[string]
$verdict = 'FAIL'

function Write-Status([string]$result) {
    $dir = Split-Path -Parent $StatusFile
    if ($dir -and -not (Test-Path $dir)) {
        New-Item -ItemType Directory -Force -Path $dir | Out-Null
    }
    $lines.Add(('{"runId":"' + $RunId + '","result":"' + $result + '"}'))
    $tmp = "$StatusFile.tmp"
    $enc = New-Object System.Text.UTF8Encoding($true)
    [System.IO.File]::WriteAllLines($tmp, $lines.ToArray(), $enc)
    Move-Item -Force -Path $tmp -Destination $StatusFile
}

try {
    $env:PATH = "C:\Program Files\nodejs;C:\Program Files\Git\cmd;$env:PATH"
    New-Item -ItemType Directory -Force -Path $DataDir | Out-Null
    $exe = Join-Path 'C:\ks-windows-test\build\karya-target' 'debug\ks-code.exe'
    if (-not (Test-Path $exe)) {
        $exe = Join-Path $RepoDir 'target\debug\ks-code.exe'
    }
    if (-not (Test-Path $exe)) {
        $lines.Add("ERROR: missing $exe")
        Write-Status 'FAIL'
        exit 0
    }
    Set-Location $RepoDir
    $env:KS_CODE_DATA_DIR = $DataDir
    $env:KS_CODE_SELFTEST_SHOW = '1'
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $out = & node 'node_modules\ks-utility\typescript\tools\run-selftest.mjs' $exe '--app' 'ks-code' '--required' 'selftest-required.json' '--timeout' '40' 2>&1
        $rc = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prev
    }
    foreach ($l in $out) {
        $lines.Add([string]$l)
    }
    $lines.Add("selftest_exit=$rc")
    $stray = Get-Process -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $exe }
    foreach ($p in $stray) {
        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        $lines.Add("stopped_stray_pid=$($p.Id)")
    }
    if ($rc -eq 0) {
        $verdict = 'PASS'
    }
} catch {
    $lines.Add("EXCEPTION: $($_.Exception.Message)")
    $verdict = 'FAIL'
}

Write-Status $verdict
exit 0
