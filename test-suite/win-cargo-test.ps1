param(
    [Parameter(Mandatory = $true)][string]$RunId,
    [Parameter(Mandatory = $true)][string]$StatusFile,
    [Parameter(Mandatory = $true)][string]$RepoDir
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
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

function Run-Step([string]$label, [string[]]$cmdArgs) {
    $lines.Add("=== $label ===")
    $cmd = $cmdArgs[0]
    $rest = $cmdArgs[1..($cmdArgs.Length - 1)]
    $out = & $cmd @rest 2>&1
    $rc = $LASTEXITCODE
    foreach ($l in $out) {
        $lines.Add([string]$l)
    }
    $lines.Add("$label exit=$rc")
    if ($rc -ne 0) {
        throw "$label failed with exit $rc"
    }
}

try {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;C:\Program Files\nodejs;C:\Program Files\Git\bin;C:\Program Files\Git\cmd;$env:PATH"
    $env:CARGO_TARGET_DIR = "C:\ks-windows-test\build\karya-target"
    Set-Location $RepoDir
    Run-Step "cargo-test-prod" @("cargo", "test", "--locked", "--workspace", "--quiet")
    Run-Step "cargo-build-browser-dev" @("cargo", "build", "--locked", "-p", "ks-code-browser", "--features", "dev", "--quiet")
    Run-Step "cargo-test-dev" @("cargo", "test", "--locked", "--workspace", "--quiet", "--features", "ks-selftest")
    $verdict = 'PASS'
} catch {
    $lines.Add("EXCEPTION: $($_.Exception.Message)")
    $verdict = 'FAIL'
}

Write-Status $verdict
exit 0
