param(
    [Parameter(Mandatory = $true)][string]$RunId,
    [Parameter(Mandatory = $true)][string]$StatusFile,
    [Parameter(Mandatory = $true)][string]$MsiPath,
    [Parameter(Mandatory = $true)][string]$OutJson,
    [Parameter(Mandatory = $true)][string]$DataDir,
    [int]$Runs = 10,
    [int]$DurationSec = 30
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
$logs = New-Object System.Collections.Generic.List[string]
$installedProductCode = $null
$verdict = "FAIL"

function Write-StatusAtomic([string]$Result) {
    $lines = New-Object System.Collections.Generic.List[string]
    foreach ($l in $logs) { $lines.Add($l) }
    $lines.Add(('{"runId":"' + $RunId + '","result":"' + $Result + '"}'))
    $tmp = "$StatusFile.tmp"
    $parent = Split-Path -Parent $StatusFile
    if ($parent -and -not (Test-Path $parent)) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
    [IO.File]::WriteAllLines($tmp, $lines.ToArray(), (New-Object Text.UTF8Encoding($true)))
    Move-Item -Path $tmp -Destination $StatusFile -Force
}

function Get-OwnerHashes {
    $map = @{}
    foreach ($f in @("settings.toml", "conversations.db")) {
        $p = Join-Path $env:LOCALAPPDATA "com.ks.code\$f"
        if (Test-Path $p) {
            $map[$f] = (Get-FileHash -Algorithm SHA256 $p).Hash
        } else {
            $map[$f] = "absent"
        }
    }
    return $map
}

function Find-DevUninstall {
    $roots = @(
        "HKCU:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*",
        "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*",
        "HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*"
    )
    Get-ItemProperty $roots -ErrorAction SilentlyContinue |
        Where-Object { $_.DisplayName -eq "Karya Code DEV" } |
        Select-Object -First 1
}

try {
    # Quiet check: refuse active build processes.
    $busyNames = @("cargo", "rustc", "msbuild", "candle", "light", "cl", "link", "ninja", "cmake")
    $busy = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { $busyNames -contains $_.ProcessName.ToLower() })
    if ($busy.Count -gt 0) {
        throw "Sumit-PC is busy with build processes: $(($busy | ForEach-Object { $_.ProcessName }) -join ', ')"
    }

    Add-Type -AssemblyName System.Windows.Forms
    $pwr = [System.Windows.Forms.SystemInformation]::PowerStatus
    $pct = [math]::Floor($pwr.BatteryLifePercent * 100)
    $onAc = ($pwr.PowerLineStatus.ToString() -eq "Online")
    if (-not $onAc -and $pct -lt 50) {
        throw "Sumit-PC on battery at $pct% (< 50%)"
    }
    $logs.Add("power=$($pwr.PowerLineStatus) pct=$pct")

    $preHashes = Get-OwnerHashes
    $logs.Add("pre_settings=$($preHashes['settings.toml']) pre_db=$($preHashes['conversations.db'])")

    if (-not (Test-Path $MsiPath)) { throw "Missing MSI: $MsiPath" }
    $downloadBytes = (Get-Item $MsiPath).Length

    # Install DEV MSI side-by-side (quietly, per-user).
    $instProc = Start-Process -FilePath "msiexec.exe" -ArgumentList @("/i", "`"$MsiPath`"", "/qn", "/norestart") -Wait -PassThru
    if ($instProc.ExitCode -ne 0) { throw "DEV MSI install failed exit=$($instProc.ExitCode)" }

    $entry = Find-DevUninstall
    if (-not $entry) { throw "Karya Code DEV uninstall entry not found after install" }
    $installedProductCode = $entry.PSChildName
    $installDir = $entry.InstallLocation
    if (-not $installDir -or -not (Test-Path $installDir)) {
        $candidates = @(
            "$env:LOCALAPPDATA\Programs\Karya Code DEV",
            "$env:LOCALAPPDATA\Karya Code DEV"
        )
        $installDir = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    }
    if (-not $installDir) { throw "Could not locate Karya Code DEV install dir" }
    $exePath = Join-Path $installDir "ks-code.exe"
    if (-not (Test-Path $exePath)) { throw "Missing installed executable: $exePath" }

    $installedBytes = (Get-ChildItem -Path $installDir -Recurse -File -ErrorAction SilentlyContinue | Measure-Object -Property Length -Sum).Sum
    $logs.Add("download_bytes=$downloadBytes installed_bytes=$installedBytes install_dir=$installDir")

    New-Item -ItemType Directory -Force -Path $DataDir | Out-Null
    $runRows = New-Object System.Collections.Generic.List[object]

    for ($i = 0; $i -lt $Runs; $i++) {
        Start-Sleep -Milliseconds 1500
        $env:KS_CODE_DATA_DIR = $DataDir
        $sw = [System.Diagnostics.Stopwatch]::StartNew()
        $p = Start-Process -FilePath $exePath -PassThru
        $winMs = $null
        while ($sw.Elapsed.TotalSeconds -lt 40) {
            $p.Refresh()
            if ($p.HasExited) { throw "ks-code.exe exited early on run $i (exit=$($p.ExitCode))" }
            if ($p.MainWindowHandle -ne [IntPtr]::Zero) {
                $winMs = [math]::Round($sw.Elapsed.TotalMilliseconds, 1)
                break
            }
            Start-Sleep -Milliseconds 5
        }
        if ($null -eq $winMs) {
            Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
            throw "timeout waiting for Karya Code DEV window on run $i"
        }

        $samples = New-Object System.Collections.Generic.List[object]
        $peakMemMb = 0.0
        $readyMs = $null
        $lowSinceSec = $null
        $prevT = $null
        $prevCpu = $null

        while ($sw.Elapsed.TotalSeconds -lt $DurationSec) {
            Start-Sleep -Milliseconds 500
            $p.Refresh()
            if ($p.HasExited) { throw "ks-code.exe exited during run $i (exit=$($p.ExitCode))" }
            $tNow = $sw.Elapsed.TotalSeconds
            $memMb = [math]::Round($p.WorkingSet64 / 1MB, 2)
            $cpuSec = $p.TotalProcessorTime.TotalSeconds
            if ($memMb -gt $peakMemMb) { $peakMemMb = $memMb }
            $samples.Add([pscustomobject]@{ t = $tNow; mem = $memMb; cpu = $cpuSec })

            if ($null -ne $prevT -and $null -ne $prevCpu) {
                $dt = [math]::Max($tNow - $prevT, 0.001)
                $cpuPct = 100.0 * ($cpuSec - $prevCpu) / $dt
                if ($cpuPct -lt 10.0) {
                    if ($null -eq $lowSinceSec) { $lowSinceSec = $tNow }
                    elseif ($null -eq $readyMs -and ($tNow - $lowSinceSec) -ge 2.0) {
                        $readyMs = [math]::Round($lowSinceSec * 1000.0, 1)
                    }
                } else {
                    $lowSinceSec = $null
                }
            }
            $prevT = $tNow
            $prevCpu = $cpuSec
        }

        $s15 = $samples | Sort-Object { [math]::Abs($_.t - 15.0) } | Select-Object -First 1
        $sEnd = $samples[$samples.Count - 1]
        $dtIdle = [math]::Max($sEnd.t - $s15.t, 0.001)
        $idleCpu = [math]::Round([math]::Max(0.0, 100.0 * ($sEnd.cpu - $s15.cpu) / $dtIdle), 2)
        $mem30 = [math]::Round($sEnd.mem, 2)

        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        $p.WaitForExit(5000) | Out-Null

        $row = [pscustomobject]@{
            run = $i
            start_to_window_ms = $winMs
            start_to_ready_ms = $readyMs
            memory_30s_mb = $mem30
            memory_peak_mb = [math]::Round($peakMemMb, 2)
            idle_cpu_pct = $idleCpu
        }
        $runRows.Add($row)
        $logs.Add("run=$i win=$winMs ready=$readyMs mem30=$mem30 peak=$peakMemMb idle=$idleCpu")
    }

    function MedianOf($vals) {
        $arr = @($vals | Where-Object { $null -ne $_ } | Sort-Object)
        if ($arr.Count -eq 0) { return $null }
        $mid = [int][math]::Floor($arr.Count / 2)
        if ($arr.Count % 2 -eq 1) { return [math]::Round([double]$arr[$mid], 2) }
        return [math]::Round((([double]$arr[$mid - 1]) + ([double]$arr[$mid])) / 2.0, 2)
    }

    $summary = [pscustomobject]@{
        count = $runRows.Count
        medians = [pscustomobject]@{
            start_to_window_ms = MedianOf ($runRows | ForEach-Object { $_.start_to_window_ms })
            start_to_ready_ms = MedianOf ($runRows | ForEach-Object { $_.start_to_ready_ms })
            memory_30s_mb = MedianOf ($runRows | ForEach-Object { $_.memory_30s_mb })
            memory_peak_mb = MedianOf ($runRows | ForEach-Object { $_.memory_peak_mb })
            idle_cpu_pct = MedianOf ($runRows | ForEach-Object { $_.idle_cpu_pct })
        }
    }

    $postHashes = Get-OwnerHashes
    if ($postHashes["settings.toml"] -ne $preHashes["settings.toml"] -or $postHashes["conversations.db"] -ne $preHashes["conversations.db"]) {
        throw "Owner com.ks.code data changed during benchmark!"
    }
    $logs.Add("owner_data_unchanged=True")

    $payload = [pscustomobject]@{
        platform = "windows-x64"
        version = "1.5.0"
        power = $pwr.PowerLineStatus.ToString()
        battery_pct = $pct
        download_bytes = [int64]$downloadBytes
        installed_bytes = [int64]$installedBytes
        runs = $runRows
        summary = $summary
    }
    $outParent = Split-Path -Parent $OutJson
    if ($outParent -and -not (Test-Path $outParent)) { New-Item -ItemType Directory -Force -Path $outParent | Out-Null }
    $jsonText = $payload | ConvertTo-Json -Depth 6
    [IO.File]::WriteAllText($OutJson, $jsonText, (New-Object Text.UTF8Encoding($false)))
    $verdict = "PASS"
} catch {
    $logs.Add("ERROR: $($_.Exception.Message)")
    $verdict = "FAIL"
} finally {
    if ($installedProductCode) {
        Start-Process -FilePath "msiexec.exe" -ArgumentList @("/x", $installedProductCode, "/qn", "/norestart") -Wait | Out-Null
        $logs.Add("uninstalled=$installedProductCode")
    }
    Write-StatusAtomic $verdict
}
