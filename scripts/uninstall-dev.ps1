#Requires -RunAsAdministrator
[CmdletBinding()]
param(
    [string]$InstallDir = "C:\Program Files\Blocker",
    [switch]$RemoveFiles
)

$ErrorActionPreference = "Continue"

foreach ($svc in @("BlockerWatchdog", "BlockerSvc")) {
    & sc.exe stop $svc 2>$null | Out-Null
    for ($i = 0; $i -lt 30; $i++) {
        $q = (& sc.exe query $svc 2>$null) -join "`n"
        if ($LASTEXITCODE -ne 0 -or $q -match "STATE\s*:\s*1\s+STOPPED") { break }
        Start-Sleep -Milliseconds 250
    }
    & sc.exe delete $svc 2>$null | Out-Null
}

$RegKeys = @(
    "HKLM:\SOFTWARE\Google\Chrome\NativeMessagingHosts\com.blocker.host",
    "HKLM:\SOFTWARE\Microsoft\Edge\NativeMessagingHosts\com.blocker.host",
    "HKLM:\SOFTWARE\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.blocker.host",
    "HKLM:\SOFTWARE\Chromium\NativeMessagingHosts\com.blocker.host",
    "HKLM:\SOFTWARE\Mozilla\NativeMessagingHosts\com.blocker.host",
    "HKLM:\SOFTWARE\Deadbolt"
)

foreach ($key in $RegKeys) {
    if (Test-Path $key) {
        Remove-Item -Path $key -Recurse -Force
    }
}

if ($RemoveFiles -and (Test-Path $InstallDir)) {
    Remove-Item -Path $InstallDir -Recurse -Force
}

Write-Host "Deadbolt dev services and registry entries removed."
