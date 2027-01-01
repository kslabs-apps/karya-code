param(
    [Parameter(Mandatory = $true)][string]$RunId,
    [Parameter(Mandatory = $true)][string]$StatusFile,
    [Parameter(Mandatory = $true)][string]$RepoDir,
    [Parameter(Mandatory = $true)][ValidateSet('prod', 'dev')][string]$Variant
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

function Run-Step([string]$label, [string]$exe, [string[]]$cmdArgs) {
    $lines.Add("=== $label ===")
    $stepLog = "$StatusFile.$label.log"
    $prev = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    try {
        & $exe @cmdArgs *> $stepLog
        $rc = $LASTEXITCODE
    } finally {
        $sw.Stop()
        $ErrorActionPreference = $prev
    }
    $dur = [math]::Round($sw.Elapsed.TotalSeconds, 1)
    if (Test-Path $stepLog) {
        $kept = Get-Content $stepLog -ErrorAction SilentlyContinue | Where-Object {
            $_ -match 'panicked|FAILED|failures:|test result:|running \d+ tests|^---- '
        }
        foreach ($k in $kept) {
            $lines.Add([string]$k)
        }
        Remove-Item -Force $stepLog -ErrorAction SilentlyContinue
    }
    $lines.Add("$label exit=$rc dur=${dur}s")
    if ($rc -ne 0) {
        throw "$label failed with exit $rc"
    }
}

try {
    $env:PATH = "$env:USERPROFILE\.cargo\bin;C:\Program Files\nodejs;C:\Program Files\Git\bin;C:\Program Files\Git\cmd;$env:PATH"
    $env:CARGO_TARGET_DIR = "C:\ks-windows-test\build\karya-target"
    $env:TEMP = "C:\ks-windows-test\tmp"
    $env:TMP = $env:TEMP
    New-Item -ItemType Directory -Force -Path $env:TEMP | Out-Null
    Set-Location $RepoDir
    if ($Variant -eq 'prod') {
        Run-Step "cargo-test-prod" "cargo" @("test", "--locked", "--workspace", "--quiet")
        $env:KS_CHECK_CLEANUP_SPEED = "1"
        try {
            Run-Step "cleanup-speed-solo" "cargo" @("test", "--locked", "-p", "ks-code-core", "--lib", "--", "workers::tests::no_more_than_allowed_run_and_all_end_with_the_turn", "--exact")
        } finally {
            Remove-Item Env:KS_CHECK_CLEANUP_SPEED -ErrorAction SilentlyContinue
        }
    } else {
        Run-Step "cargo-build-browser-dev" "cargo" @("build", "--locked", "-p", "ks-code-browser", "--features", "dev", "--quiet")
        Run-Step "cargo-test-app-dev" "cargo" @("test", "--locked", "-p", "ks-code", "--quiet", "--features", "ks-selftest")
        Run-Step "cargo-test-browser-dev" "cargo" @("test", "--locked", "-p", "ks-code-browser", "--quiet", "--features", "dev")
        Run-Step "cargo-test-cli-dev" "cargo" @("test", "--locked", "-p", "ks-code-cli", "--quiet", "--features", "dev")
        Run-Step "cargo-test-core-codex" "cargo" @("test", "--locked", "-p", "ks-code-core", "--lib", "--features", "fake-provider,codex,gemini", "--", "provider::tests::a_build_has_the_test_provider_only_with_its_feature", "--exact")
    }
    $verdict = 'PASS'
} catch {
    $lines.Add("EXCEPTION: $($_.Exception.Message)")
    $verdict = 'FAIL'
}

Write-Status $verdict
exit 0
