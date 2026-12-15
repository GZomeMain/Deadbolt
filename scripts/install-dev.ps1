#Requires -RunAsAdministrator
[CmdletBinding()]
param(
    [ValidateSet("release", "debug")]
    [string]$Profile = "release",
    [string]$InstallDir = "C:\Program Files\Blocker",
    [string]$StateDir = "C:\ProgramData\Blocker",
    [switch]$SkipBuild
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $PSScriptRoot

if (-not $SkipBuild) {
    Push-Location $RepoRoot
    try {
        if ($Profile -eq "release") {
            cargo build --workspace --release
        } else {
            cargo build --workspace
        }
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

$BinDir = Join-Path $RepoRoot "target\$Profile"
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
New-Item -ItemType Directory -Force -Path $StateDir | Out-Null

function Stop-ServiceAndWait {
    param([string]$Name, [int]$TimeoutSeconds = 15)
    & sc.exe query $Name 2>$null | Out-Null
    if ($LASTEXITCODE -ne 0) { return }
    & sc.exe stop $Name 2>$null | Out-Null
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        $q = (& sc.exe query $Name 2>$null) -join "`n"
        if ($q -match "STATE\s*:\s*1\s+STOPPED") {
            return
        }
        Start-Sleep -Milliseconds 250
    }
    throw "Timed out waiting for service '$Name' to reach STOPPED state before updating binaries."
}

# Stop BlockerWatchdog first, then BlockerSvc, and wait for STOPPED to avoid file sharing violations
Stop-ServiceAndWait -Name "BlockerWatchdog"
Stop-ServiceAndWait -Name "BlockerSvc"

# Force-stop any lingering processes (including blocker-svc --session-agent, nmh, and ui) before copying
@("blocker-watchdog", "blocker-svc", "blocker-nmh", "blocker-ui") | ForEach-Object {
    Stop-Process -Name $_ -Force -ErrorAction SilentlyContinue
}
Start-Sleep -Milliseconds 500

$Binaries = @("blocker-svc.exe", "blocker-watchdog.exe", "blocker-nmh.exe", "blocker-ctl.exe", "blocker-ui.exe")
foreach ($bin in $Binaries) {
    $src = Join-Path $BinDir $bin
    if (-not (Test-Path $src)) {
        throw "Missing built binary: $src"
    }
    Copy-Item -Force $src (Join-Path $InstallDir $bin)
}

# Stage and rewrite NMH manifests to point to the installed blocker-nmh.exe
$InstalledNmh = Join-Path $InstallDir "blocker-nmh.exe"
$ChromiumManifestDst = Join-Path $InstallDir "nmh-chromium.json"
$MozillaManifestDst = Join-Path $InstallDir "nmh-mozilla.json"

$chromiumJson = Get-Content (Join-Path $RepoRoot "manifests\nmh-chromium.json") -Raw | ConvertFrom-Json
$chromiumJson.path = $InstalledNmh
$chromiumJson | ConvertTo-Json -Depth 5 | Set-Content -Path $ChromiumManifestDst -Encoding UTF8

$mozillaJson = Get-Content (Join-Path $RepoRoot "manifests\nmh-mozilla.json") -Raw | ConvertFrom-Json
$mozillaJson.path = $InstalledNmh
$mozillaJson.allowed_extensions = @("deadbolt@deadbolt.invalid")
$mozillaJson | ConvertTo-Json -Depth 5 | Set-Content -Path $MozillaManifestDst -Encoding UTF8

# Record expected binary SHA-256 hashes in HKLM\SOFTWARE\Deadbolt\Integrity
$IntegrityKey = "HKLM:\SOFTWARE\Deadbolt\Integrity"
New-Item -Path $IntegrityKey -Force | Out-Null
Set-ItemProperty -Path $IntegrityKey -Name "SvcSha256" -Value ((Get-FileHash (Join-Path $InstallDir "blocker-svc.exe") -Algorithm SHA256).Hash.ToLowerInvariant()) -Type String
Set-ItemProperty -Path $IntegrityKey -Name "WatchdogSha256" -Value ((Get-FileHash (Join-Path $InstallDir "blocker-watchdog.exe") -Algorithm SHA256).Hash.ToLowerInvariant()) -Type String
Set-ItemProperty -Path $IntegrityKey -Name "NmhSha256" -Value ((Get-FileHash $InstalledNmh -Algorithm SHA256).Hash.ToLowerInvariant()) -Type String

# Register Chromium Native Messaging Hosts
$ChromiumHosts = @(
    "HKLM:\SOFTWARE\Google\Chrome\NativeMessagingHosts\com.blocker.host",
    "HKLM:\SOFTWARE\Microsoft\Edge\NativeMessagingHosts\com.blocker.host",
    "HKLM:\SOFTWARE\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.blocker.host",
    "HKLM:\SOFTWARE\Chromium\NativeMessagingHosts\com.blocker.host"
)
foreach ($regPath in $ChromiumHosts) {
    New-Item -Path $regPath -Force | Out-Null
    Set-Item -Path $regPath -Value $ChromiumManifestDst
}

# Register Mozilla/Gecko Native Messaging Host
$MozillaHost = "HKLM:\SOFTWARE\Mozilla\NativeMessagingHosts\com.blocker.host"
New-Item -Path $MozillaHost -Force | Out-Null
Set-Item -Path $MozillaHost -Value $MozillaManifestDst

# Install services in non-hardened dev mode
function Install-DevService {
    param([string]$Name, [string]$BinPath, [string]$DisplayName)
    & sc.exe query $Name 2>$null | Out-Null
    if ($LASTEXITCODE -eq 0) {
        Stop-ServiceAndWait -Name $Name
        & sc.exe delete $Name | Out-Null
        Start-Sleep -Milliseconds 500
    }
    & sc.exe create $Name binPath= "`"$BinPath`"" start= auto DisplayName= "`"$DisplayName`"" obj= "LocalSystem" | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "sc.exe create $Name failed"
    }
}

Install-DevService -Name "BlockerSvc" -BinPath (Join-Path $InstallDir "blocker-svc.exe") -DisplayName "Deadbolt Blocker Service"
Install-DevService -Name "BlockerWatchdog" -BinPath (Join-Path $InstallDir "blocker-watchdog.exe") -DisplayName "Deadbolt Watchdog Service"

& sc.exe start BlockerSvc | Out-Null
& sc.exe start BlockerWatchdog | Out-Null

Write-Host "Deadbolt dev installation complete in '$InstallDir' (non-hardened mode)."
