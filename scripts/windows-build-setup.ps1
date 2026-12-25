<#
.SYNOPSIS
    Idempotent setup verification script for a KS-Suite Windows build computer (Spec 23 §3).

.DESCRIPTION
    Checks every required tool, version, environment variable, symlink capability,
    free disk space, and power plan/AC status on Windows. Reports OK vs MISSING clearly.
    Never modifies Windows Defender or weakens system protection. Safe to re-run without harm.

.PARAMETER SetUserEnv
    Optional. When supplied, writes missing user-level ANDROID_HOME or WIX variables
    only when the standard installed directory already exists.

.PARAMETER MinFreeGB
    Minimum free disk space required on the system drive in GB (default: 20).

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\windows-build-setup.ps1
#>
[CmdletBinding()]
param(
    [switch]$SetUserEnv,
    [int]$MinFreeGB = 20
)

$ErrorActionPreference = "Stop"
$results = New-Object System.Collections.Generic.List[object]

function Add-Check {
    param(
        [string]$Name,
        [bool]$Ok,
        [string]$Detail,
        [string]$Fix = ""
    )
    $status = if ($Ok) { "OK" } else { "MISSING" }
    $results.Add([pscustomobject]@{
        Check  = $Name
        Status = $status
        Detail = $Detail
        Fix    = $Fix
    })
}

function Get-CommandFirstLine {
    param(
        [string]$Exe,
        [string[]]$CmdArgs = @("--version")
    )
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $out = & $Exe @CmdArgs 2>&1
        if ($LASTEXITCODE -ne 0 -and -not $out) { return $null }
        return ($out | Select-Object -First 1 | Out-String).Trim()
    } catch {
        return $null
    } finally {
        $ErrorActionPreference = $prevEap
    }
}

# 1. Git
$gitCmd = Get-Command git -ErrorAction SilentlyContinue
if ($gitCmd) {
    $gitVer = Get-CommandFirstLine -Exe $gitCmd.Source -CmdArgs @("--version")
    $gitDetail = if ($null -ne $gitVer) { $gitVer } else { $gitCmd.Source }
    Add-Check "Git" ($null -ne $gitVer) $gitDetail
} else {
    Add-Check "Git" $false "git not found on PATH" "Install Git for Windows (64-bit)"
}

# 2. Git Bash (full path, per Spec 23 §2 — do not rely on system PATH)
$gitBashPath = "C:\Program Files\Git\bin\bash.exe"
if (Test-Path -LiteralPath $gitBashPath) {
    $bashVer = Get-CommandFirstLine -Exe $gitBashPath -CmdArgs @("--version")
    Add-Check "Git Bash" $true "$gitBashPath ($bashVer)"
} else {
    Add-Check "Git Bash" $false "Not found at $gitBashPath" "Install Git for Windows to C:\Program Files\Git"
}

# 3. Node.js
$nodeCmd = Get-Command node -ErrorAction SilentlyContinue
if ($nodeCmd) {
    $nodeVer = Get-CommandFirstLine -Exe $nodeCmd.Source -CmdArgs @("--version")
    $nodeDetail = if ($null -ne $nodeVer) { $nodeVer } else { $nodeCmd.Source }
    Add-Check "Node.js" ($null -ne $nodeVer) $nodeDetail
} else {
    Add-Check "Node.js" $false "node not found on PATH" "Install Node.js >= 23.6"
}

# 4. Rust / Cargo (also check %USERPROFILE%\.cargo\bin when SSH shell omits it from PATH)
$cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
$rustcCmd = Get-Command rustc -ErrorAction SilentlyContinue
$cargoCmd = Get-Command cargo -ErrorAction SilentlyContinue
$rustcExe = if ($rustcCmd) { $rustcCmd.Source } elseif (Test-Path -LiteralPath (Join-Path $cargoBin "rustc.exe")) { Join-Path $cargoBin "rustc.exe" } else { $null }
$cargoExe = if ($cargoCmd) { $cargoCmd.Source } elseif (Test-Path -LiteralPath (Join-Path $cargoBin "cargo.exe")) { Join-Path $cargoBin "cargo.exe" } else { $null }
if ($rustcExe -and $cargoExe) {
    $rustcVer = Get-CommandFirstLine -Exe $rustcExe -CmdArgs @("--version")
    $cargoVer = Get-CommandFirstLine -Exe $cargoExe -CmdArgs @("--version")
    $pathNote = if ($rustcCmd -and $cargoCmd) { "" } else { " [in $cargoBin; prepend to PATH in build script]" }
    Add-Check "Rust / Cargo" ($null -ne $rustcVer -and $null -ne $cargoVer) "$rustcVer; $cargoVer$pathNote"
} else {
    Add-Check "Rust / Cargo" $false "rustc or cargo not found on PATH or $cargoBin" "Install rustup with stable x86_64-pc-windows-msvc toolchain"
}

# 5. CMake
$cmakeCmd = Get-Command cmake -ErrorAction SilentlyContinue
if ($cmakeCmd) {
    $cmakeVer = Get-CommandFirstLine -Exe $cmakeCmd.Source -CmdArgs @("--version")
    $cmakeDetail = if ($null -ne $cmakeVer) { $cmakeVer } else { $cmakeCmd.Source }
    Add-Check "CMake" ($null -ne $cmakeVer) $cmakeDetail
} else {
    Add-Check "CMake" $false "cmake not found on PATH" "Install CMake"
}

# 6. Visual Studio Build Tools 2022 (MSVC x64)
$vsWhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
if (Test-Path -LiteralPath $vsWhere) {
    $vsInfo = & $vsWhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
    $vsVer = & $vsWhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationVersion 2>$null
    if ($vsInfo) {
        $is2022 = "$vsVer" -match '^17\.'
        Add-Check "VS Build Tools 2022" $true "$vsInfo (v$vsVer)$(if (-not $is2022) { ' [note: non-2022 version]' })"
    } else {
        Add-Check "VS Build Tools 2022" $false "MSVC x64 tools component not found" "Install VS Build Tools 2022 with Desktop development with C++"
    }
} else {
    Add-Check "VS Build Tools 2022" $false "vswhere.exe not found" "Install Visual Studio Build Tools 2022"
}

# 7. WiX 3.14 + WIX env var
$defaultWix = "C:\Program Files (x86)\WiX Toolset v3.14"
$wixPath = $env:WIX
if (-not $wixPath -and (Test-Path -LiteralPath $defaultWix)) {
    if ($SetUserEnv) {
        [Environment]::SetEnvironmentVariable("WIX", "$defaultWix\", "User")
        $env:WIX = "$defaultWix\"
        $wixPath = $env:WIX
    } else {
        $wixPath = $null
    }
}
$wixCheckDir = if ($wixPath) { $wixPath.TrimEnd('\') } elseif (Test-Path -LiteralPath $defaultWix) { $defaultWix } else { "" }
$candlePath = if ($wixCheckDir) { Join-Path $wixCheckDir "bin\candle.exe" } else { "" }
$lightPath = if ($wixCheckDir) { Join-Path $wixCheckDir "bin\light.exe" } else { "" }
if ($wixCheckDir -and (Test-Path -LiteralPath $candlePath) -and (Test-Path -LiteralPath $lightPath)) {
    $wixVer = (Get-Item -LiteralPath $candlePath).VersionInfo.ProductVersion
    $envNote = if ($env:WIX) { "WIX=$($env:WIX)" } else { "WIX env var NOT set (found at $defaultWix)" }
    Add-Check "WiX 3.14" ([bool]$env:WIX) "$wixVer; $envNote" $(if (-not $env:WIX) { "Set user env WIX=$defaultWix\ (or re-run with -SetUserEnv)" } else { "" })
} else {
    Add-Check "WiX 3.14" $false "candle.exe / light.exe not found (WIX=$($env:WIX))" "Install WiX Toolset v3.14 and set WIX env var"
}

# 8. MSYS2
$msysBash = "C:\msys64\usr\bin\bash.exe"
if (Test-Path -LiteralPath $msysBash) {
    $msysVer = Get-CommandFirstLine -Exe $msysBash -CmdArgs @("--version")
    Add-Check "MSYS2" $true "$msysBash ($msysVer)"
} else {
    Add-Check "MSYS2" $false "Not found at $msysBash" "Install MSYS2 to C:\msys64"
}

# 9. Android SDK / ANDROID_HOME
$defaultSdk = "C:\Android\Sdk"
if (-not $env:ANDROID_HOME -and (Test-Path -LiteralPath $defaultSdk) -and $SetUserEnv) {
    [Environment]::SetEnvironmentVariable("ANDROID_HOME", $defaultSdk, "User")
    $env:ANDROID_HOME = $defaultSdk
}
$sdkPath = if ($env:ANDROID_HOME) { $env:ANDROID_HOME } else { "" }
if ($sdkPath -and (Test-Path -LiteralPath $sdkPath)) {
    $hasBuildTools = Test-Path -LiteralPath (Join-Path $sdkPath "build-tools")
    $hasPlatformTools = Test-Path -LiteralPath (Join-Path $sdkPath "platform-tools")
    Add-Check "Android SDK" ($hasBuildTools -and $hasPlatformTools) "ANDROID_HOME=$sdkPath (build-tools=$hasBuildTools, platform-tools=$hasPlatformTools)" $(if (-not ($hasBuildTools -and $hasPlatformTools)) { "Install Android SDK build-tools and platform-tools under $sdkPath" } else { "" })
} elseif (Test-Path -LiteralPath $defaultSdk) {
    Add-Check "Android SDK" $false "SDK exists at $defaultSdk but ANDROID_HOME is not set" "Set user env ANDROID_HOME=$defaultSdk (or re-run with -SetUserEnv)"
} else {
    Add-Check "Android SDK" $false "ANDROID_HOME not set and $defaultSdk not found" "Install Android SDK at $defaultSdk and set ANDROID_HOME=$defaultSdk"
}

# 10. Eclipse Temurin JDK 17 + JAVA_HOME
$javaHome = $env:JAVA_HOME
$javaCmd = Get-Command java -ErrorAction SilentlyContinue
$javaExe = if ($javaHome) { Join-Path $javaHome "bin\java.exe" } elseif ($javaCmd) { $javaCmd.Source } else { $null }
if ($javaExe -and (Test-Path -LiteralPath $javaExe)) {
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $javaVerOut = ((& $javaExe -version 2>&1) | ForEach-Object { "$_" } | Out-String).Trim()
    } finally {
        $ErrorActionPreference = $prevEap
    }
    $javaFirst = ($javaVerOut -split "`r?`n" | Select-Object -First 1).Trim()
    $is17 = $javaVerOut -match '"17\.'
    $isTemurin = $javaVerOut -match 'Temurin|Eclipse'
    $homeOk = -not [string]::IsNullOrWhiteSpace($javaHome) -and (Test-Path -LiteralPath $javaHome)
    $javaHomeLabel = if ($javaHome) { $javaHome } else { "<unset>" }
    $temurinNote = if (-not $isTemurin) { " [note: not labeled Temurin]" } else { "" }
    $javaFix = if (-not $is17 -or -not $homeOk) { "Install Eclipse Temurin JDK 17 and set JAVA_HOME" } else { "" }
    Add-Check "JDK 17 (Temurin)" ($is17 -and $homeOk) "$javaFirst; JAVA_HOME=$javaHomeLabel$temurinNote" $javaFix
} else {
    Add-Check "JDK 17 (Temurin)" $false "java.exe not found (JAVA_HOME=$($env:JAVA_HOME))" "Install Eclipse Temurin JDK 17 from Adoptium and set JAVA_HOME"
}

# 11. Developer Mode / symlink creation without elevation (catches Win32 error 1314)
$symRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("ks-symlink-check-" + [guid]::NewGuid().ToString("N"))
$symTarget = Join-Path $symRoot "target"
$symLink = Join-Path $symRoot "link"
try {
    New-Item -ItemType Directory -Path $symTarget -Force | Out-Null
    New-Item -ItemType SymbolicLink -Path $symLink -Target $symTarget -ErrorAction Stop | Out-Null
    $devModeReg = (Get-ItemProperty -Path "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock" -Name "AllowDevelopmentWithoutDevLicense" -ErrorAction SilentlyContinue).AllowDevelopmentWithoutDevLicense
    Add-Check "Developer Mode / symlinks" $true "SymbolicLink created without elevation (AllowDevelopmentWithoutDevLicense=$devModeReg)"
} catch {
    Add-Check "Developer Mode / symlinks" $false "Symlink failed: $($_.Exception.Message)" "Enable Windows Developer Mode (Settings -> System -> For developers)"
} finally {
    if (Test-Path -LiteralPath $symRoot) { Remove-Item -LiteralPath $symRoot -Recurse -Force -ErrorAction SilentlyContinue }
}

# 12. Free disk space >= MinFreeGB on system drive
$sysDrive = if ($env:SystemDrive) { $env:SystemDrive.TrimEnd(':') } else { "C" }
$drive = Get-PSDrive -Name $sysDrive -ErrorAction SilentlyContinue
if ($drive) {
    $freeGB = [math]::Round($drive.Free / 1GB, 2)
    Add-Check "Free disk ($($sysDrive):)" ($freeGB -ge $MinFreeGB) "$freeGB GB free (minimum $MinFreeGB GB)" $(if ($freeGB -lt $MinFreeGB) { "Free at least $MinFreeGB GB on $($sysDrive):" } else { "" })
} else {
    Add-Check "Free disk ($($sysDrive):)" $false "Could not query drive $($sysDrive):"
}

# 13. Power plan & battery rule (2026-12-25 06:32): AC -> OK; battery >= 50% -> OK with notice; < 50% or unreadable -> stop
$activeScheme = ""
$prevEap = $ErrorActionPreference
$ErrorActionPreference = "Continue"
try {
    $activeScheme = (& powercfg /getactivescheme 2>&1 | Out-String).Trim()
} catch {
    $activeScheme = "unavailable"
} finally {
    $ErrorActionPreference = $prevEap
}
$powerStatus = "Unknown"
$batteryPct = $null
try {
    Add-Type -AssemblyName System.Windows.Forms -ErrorAction Stop
    $ps = [System.Windows.Forms.SystemInformation]::PowerStatus
    $powerStatus = $ps.PowerLineStatus.ToString()
    if ($null -ne $ps.BatteryLifePercent -and $ps.BatteryLifePercent -ge 0 -and $ps.BatteryLifePercent -le 1) {
        $batteryPct = [int][math]::Floor($ps.BatteryLifePercent * 100)
    }
} catch {
    $bat = Get-CimInstance -ClassName Win32_Battery -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -eq $bat) { $powerStatus = "Online (no battery)" }
    elseif ($bat.BatteryStatus -eq 2) { $powerStatus = "Online" }
    else {
        $powerStatus = "Offline"
        if ($null -ne $bat.EstimatedChargeRemaining) { $batteryPct = [int]$bat.EstimatedChargeRemaining }
    }
}
if ($powerStatus -like "Online*") {
    $powerOk = $true
    $powerDetail = "PowerLineStatus=$powerStatus; $activeScheme"
    $powerFix = ""
} elseif ($null -ne $batteryPct -and $batteryPct -ge 50) {
    $powerOk = $true
    Write-Host "Battery power: $batteryPct% (>= 50%), continuing."
    $powerDetail = "PowerLineStatus=$powerStatus ($batteryPct% >= 50%); $activeScheme"
    $powerFix = ""
} elseif ($null -ne $batteryPct) {
    $powerOk = $false
    $powerDetail = "PowerLineStatus=$powerStatus ($batteryPct% < 50%); $activeScheme"
    $powerFix = "Connect AC charger (battery must be >= 50%)"
} else {
    $powerOk = $false
    $powerDetail = "PowerLineStatus=$powerStatus (battery percentage unreadable); $activeScheme"
    $powerFix = "Connect AC charger (battery percentage could not be read)"
}
Add-Check "Power / AC status" $powerOk $powerDetail $powerFix

Write-Host ""
Write-Host "KS-Suite Windows Build Machine Check (Spec 23)"
Write-Host "================================================"
$results | Format-Table -Property Check, Status, Detail -AutoSize | Out-String | Write-Host

$missing = @($results | Where-Object { $_.Status -ne "OK" })
if ($missing.Count -gt 0) {
    Write-Host "Action needed ($($missing.Count) item(s)):"
    foreach ($m in $missing) {
        $hint = if ($m.Fix) { " -> $($m.Fix)" } else { "" }
        Write-Host "  [MISSING] $($m.Check): $($m.Detail)$hint"
    }
    exit 1
}

Write-Host "All $($results.Count) checks passed (OK)."
exit 0
