#Requires -RunAsAdministrator
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [switch]$ConfirmLockdown,
    [string]$InstallDir = "C:\Program Files\Blocker",
    [string]$StateDir = "C:\ProgramData\Blocker",
    [string]$GeckoXpiPath = ""
)

$ErrorActionPreference = "Stop"

if (-not $ConfirmLockdown) {
    throw "Refusing to apply lockdown hardening without -ConfirmLockdown."
}

if (-not (Test-Path $InstallDir)) {
    throw "Install directory '$InstallDir' does not exist. Run install-dev.ps1 first."
}
New-Item -ItemType Directory -Force -Path $StateDir | Out-Null

# 1. Back up current service SDDLs and registry ACLs before modification
$Timestamp = Get-Date -Format "yyyyMMdd-HHmmss"
$BackupLog = Join-Path $StateDir "sddl-backup-$Timestamp.log"
$BackupLines = @("=== Deadbolt Service SDDL & Registry ACL Backup ($Timestamp) ===")
foreach ($svc in @("BlockerSvc", "BlockerWatchdog")) {
    $sd = (& sc.exe sdshow $svc) -join "`n"
    $BackupLines += "[$svc]"
    $BackupLines += $sd
}

function Lock-RegistryKeyAcl {
    param(
        [string]$RegPath,
        [bool]$AllowUsersRead = $false
    )
    if (-not (Test-Path $RegPath)) { return }
    $acl = Get-Acl -Path $RegPath
    $script:BackupLines += "[REG:$RegPath]"
    $script:BackupLines += $acl.Sddl

    $newAcl = New-Object System.Security.AccessControl.RegistrySecurity
    $newAcl.SetAccessRuleProtection($true, $false)

    $sysSid = New-Object System.Security.Principal.SecurityIdentifier("SY")
    $baSid  = New-Object System.Security.Principal.SecurityIdentifier("BA")
    $newAcl.SetOwner($sysSid)

    $sysRule = New-Object System.Security.AccessControl.RegistryAccessRule(
        $sysSid,
        [System.Security.AccessControl.RegistryRights]::FullControl,
        [System.Security.AccessControl.InheritanceFlags]::ContainerInherit,
        [System.Security.AccessControl.PropagationFlags]::None,
        [System.Security.AccessControl.AccessControlType]::Allow
    )
    $baRule = New-Object System.Security.AccessControl.RegistryAccessRule(
        $baSid,
        [System.Security.AccessControl.RegistryRights]::ReadKey,
        [System.Security.AccessControl.InheritanceFlags]::ContainerInherit,
        [System.Security.AccessControl.PropagationFlags]::None,
        [System.Security.AccessControl.AccessControlType]::Allow
    )
    $newAcl.AddAccessRule($sysRule)
    $newAcl.AddAccessRule($baRule)
    if ($AllowUsersRead) {
        $auSid = New-Object System.Security.Principal.SecurityIdentifier("AU")
        $auRule = New-Object System.Security.AccessControl.RegistryAccessRule(
            $auSid,
            [System.Security.AccessControl.RegistryRights]::ReadKey,
            [System.Security.AccessControl.InheritanceFlags]::ContainerInherit,
            [System.Security.AccessControl.PropagationFlags]::None,
            [System.Security.AccessControl.AccessControlType]::Allow
        )
        $newAcl.AddAccessRule($auRule)
    }
    Set-Acl -Path $RegPath -AclObject $newAcl
}

# 2. Refresh expected binary SHA-256 hashes in HKLM\SOFTWARE\Deadbolt\Integrity
$IntegrityKey = "HKLM:\SOFTWARE\Deadbolt\Integrity"
New-Item -Path $IntegrityKey -Force | Out-Null
foreach ($pair in @(
    @{ Name = "SvcSha256"; File = "blocker-svc.exe" },
    @{ Name = "WatchdogSha256"; File = "blocker-watchdog.exe" },
    @{ Name = "NmhSha256"; File = "blocker-nmh.exe" }
)) {
    $full = Join-Path $InstallDir $pair.File
    if (-not (Test-Path $full)) {
        throw "Missing binary for integrity registration: $full"
    }
    $hash = (Get-FileHash $full -Algorithm SHA256).Hash.ToLowerInvariant()
    Set-ItemProperty -Path $IntegrityKey -Name $pair.Name -Value $hash -Type String
}

# 3. Configure 1000 ms auto-restart recovery and hardened DACLs via sc.exe (including O:SYG:SY owner)
# Strips WP (pause/continue), DC (stop), SD (delete), WD (write DACL), WO (write owner) from BA while keeping SY full control.
$HardenedServiceSddl = "O:SYG:SYD:(A;;CCDCLCSWRPWPDTLOCRSDRCWDWO;;;SY)(A;;CCLCSWLOCRRC;;;BA)(A;;CCLCSWLOCRRC;;;IU)"
foreach ($svc in @("BlockerSvc", "BlockerWatchdog")) {
    & sc.exe failure $svc reset= 0 actions= restart/1000/restart/1000/restart/1000 | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "sc.exe failure $svc failed" }

    & sc.exe failureflag $svc 1 | Out-Null
    & sc.exe sdset $svc $HardenedServiceSddl | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "sc.exe sdset $svc failed" }

    foreach ($sb in @("Minimal", "Network")) {
        $sbKey = "HKLM:\SYSTEM\CurrentControlSet\Control\SafeBoot\$sb\$svc"
        New-Item -Path $sbKey -Force | Out-Null
        Set-ItemProperty -Path $sbKey -Name "(Default)" -Value "Service" -Type String
    }
}

# 4. Lock C:\Program Files\Blocker\ (Users/Administrators:RX, SYSTEM:F) so Medium-IL browsers can spawn blocker-nmh.exe
& icacls $InstallDir /setowner "NT AUTHORITY\SYSTEM" | Out-Null
& icacls $InstallDir /inheritance:r /grant:r "SYSTEM:(OI)(CI)F" "Administrators:(OI)(CI)RX" "Users:(OI)(CI)RX" | Out-Null
if ($LASTEXITCODE -ne 0) { throw "icacls failed for $InstallDir" }

# 5. Hide Date & Time, Installed Apps, and Recovery pages in Windows Settings
$ExplorerPolicies = "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer"
New-Item -Path $ExplorerPolicies -Force | Out-Null
Set-ItemProperty -Path $ExplorerPolicies -Name "SettingsPageVisibility" -Value "hide:dateandtime;appsfeatures;recovery" -Type String

# 6. Apply Chromium enterprise policy keys across detected vendors
$ChromiumPolicyPaths = @(
    @{ Key = "HKLM:\SOFTWARE\Policies\Google\Chrome"; IsBrave = $false; Detect = @("C:\Program Files\Google\Chrome\Application\chrome.exe", "C:\Program Files (x86)\Google\Chrome\Application\chrome.exe") },
    @{ Key = "HKLM:\SOFTWARE\Policies\Microsoft\Edge"; IsBrave = $false; Detect = @("C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe", "C:\Program Files\Microsoft\Edge\Application\msedge.exe") },
    @{ Key = "HKLM:\SOFTWARE\Policies\BraveSoftware\Brave"; IsBrave = $true; Detect = @("C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe", "$env:LOCALAPPDATA\BraveSoftware\Brave-Browser\Application\brave.exe") },
    @{ Key = "HKLM:\SOFTWARE\Policies\Vivaldi"; IsBrave = $false; Detect = @("C:\Program Files\Vivaldi\Application\vivaldi.exe", "$env:LOCALAPPDATA\Vivaldi\Application\vivaldi.exe") },
    @{ Key = "HKLM:\SOFTWARE\Policies\Opera Software\Opera Stable"; IsBrave = $false; Detect = @("C:\Program Files\Opera\opera.exe", "$env:LOCALAPPDATA\Programs\Opera\opera.exe") }
)

foreach ($vendor in $ChromiumPolicyPaths) {
    $installed = $false
    foreach ($p in $vendor.Detect) {
        if (Test-Path $p) { $installed = $true; break }
    }
    if ($installed -or (Test-Path $vendor.Key)) {
        New-Item -Path $vendor.Key -Force | Out-Null
        Set-ItemProperty -Path $vendor.Key -Name "IncognitoModeAvailability" -Value 1 -Type DWord
        Set-ItemProperty -Path $vendor.Key -Name "BrowserGuestModeEnabled" -Value 0 -Type DWord
        Set-ItemProperty -Path $vendor.Key -Name "BrowserAddPersonEnabled" -Value 0 -Type DWord
        Set-ItemProperty -Path $vendor.Key -Name "DeveloperToolsAvailability" -Value 2 -Type DWord
        if ($vendor.IsBrave) {
            Set-ItemProperty -Path $vendor.Key -Name "TorDisabled" -Value 1 -Type DWord
        }
        Write-Host "Applied Chromium policy lockdown at $($vendor.Key)"
    }
}

# 7. Generate read-only distribution\policies.json for detected Gecko installs (Firefox, Zen, LibreWolf, Floorp)
$GeckoInstallDirs = @(
    "C:\Program Files\Mozilla Firefox",
    "C:\Program Files (x86)\Mozilla Firefox",
    "C:\Program Files\Zen Browser",
    "$env:LOCALAPPDATA\Programs\Zen Browser",
    "C:\Program Files\LibreWolf",
    "C:\Program Files\Ablaze Floorp"
)

$DefaultXpiPath = Join-Path $InstallDir "deadbolt.xpi"
$DefaultXpiUrl = "file:///" + ($DefaultXpiPath -replace "\\", "/")
$GeckoPolicyObj = @{
    policies = @{
        DisablePrivateBrowsing = $true
        DisableSafeMode = $true
        DisableProfileImport = $true
        DisableDeveloperTools = $true
        ExtensionSettings = @{
            "deadbolt@deadbolt.invalid" = @{
                installation_mode = "force_installed"
                install_url = if ([string]::IsNullOrWhiteSpace($GeckoXpiPath)) { $DefaultXpiUrl } else { $GeckoXpiPath }
            }
        }
    }
}

$GeckoPolicyJson = $GeckoPolicyObj | ConvertTo-Json -Depth 6
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)
foreach ($dir in $GeckoInstallDirs) {
    if (Test-Path $dir) {
        $distDir = Join-Path $dir "distribution"
        New-Item -ItemType Directory -Force -Path $distDir | Out-Null
        $policyFile = Join-Path $distDir "policies.json"
        if (Test-Path $policyFile) {
            Set-ItemProperty -Path $policyFile -Name IsReadOnly -Value $false
        }
        [System.IO.File]::WriteAllText($policyFile, $GeckoPolicyJson, $Utf8NoBom)
        Set-ItemProperty -Path $policyFile -Name IsReadOnly -Value $true
        Write-Host "Wrote read-only Gecko policy file at $policyFile"
    }
}

# 8. Backup ACLs before locking $StateDir, then lock registry and state directory ACLs
$AdminLockedRegistryPaths = @(
    "HKLM:\SOFTWARE\Deadbolt\Integrity",
    "HKLM:\SOFTWARE\Deadbolt",
    "HKLM:\SYSTEM\CurrentControlSet\Control\SafeBoot\Minimal\BlockerSvc",
    "HKLM:\SYSTEM\CurrentControlSet\Control\SafeBoot\Minimal\BlockerWatchdog",
    "HKLM:\SYSTEM\CurrentControlSet\Control\SafeBoot\Network\BlockerSvc",
    "HKLM:\SYSTEM\CurrentControlSet\Control\SafeBoot\Network\BlockerWatchdog"
)
$BrowserReadableRegistryPaths = @(
    "HKLM:\SOFTWARE\Google\Chrome\NativeMessagingHosts\com.blocker.host",
    "HKLM:\SOFTWARE\Microsoft\Edge\NativeMessagingHosts\com.blocker.host",
    "HKLM:\SOFTWARE\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.blocker.host",
    "HKLM:\SOFTWARE\Chromium\NativeMessagingHosts\com.blocker.host",
    "HKLM:\SOFTWARE\Vivaldi\NativeMessagingHosts\com.blocker.host",
    "HKLM:\SOFTWARE\Mozilla\NativeMessagingHosts\com.blocker.host",
    "HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer",
    "HKLM:\SOFTWARE\Policies\Google\Chrome",
    "HKLM:\SOFTWARE\Policies\Microsoft\Edge",
    "HKLM:\SOFTWARE\Policies\BraveSoftware\Brave",
    "HKLM:\SOFTWARE\Policies\Vivaldi",
    "HKLM:\SOFTWARE\Policies\Opera Software\Opera Stable"
)

foreach ($regKey in ($AdminLockedRegistryPaths + $BrowserReadableRegistryPaths)) {
    if (Test-Path $regKey) {
        $curAcl = Get-Acl -Path $regKey
        $BackupLines += "[REG:$regKey]"
        $BackupLines += $curAcl.Sddl
    }
}
Set-Content -Path $BackupLog -Value $BackupLines -Encoding UTF8
Write-Host "Saved existing service SDDLs and registry ACLs to $BackupLog"

foreach ($regKey in $AdminLockedRegistryPaths) {
    Lock-RegistryKeyAcl -RegPath $regKey -AllowUsersRead $false
}
foreach ($regKey in $BrowserReadableRegistryPaths) {
    Lock-RegistryKeyAcl -RegPath $regKey -AllowUsersRead $true
}

# Lock C:\ProgramData\Blocker\ after writing $BackupLog; keep state.key.dpapi SYSTEM-only
& icacls $StateDir /setowner "NT AUTHORITY\SYSTEM" | Out-Null
& icacls $StateDir /inheritance:r /grant:r "SYSTEM:(OI)(CI)F" "Administrators:(OI)(CI)R" | Out-Null
if ($LASTEXITCODE -ne 0) { throw "icacls failed for $StateDir" }
$StateKeyFile = Join-Path $StateDir "state.key.dpapi"
if (Test-Path $StateKeyFile) {
    & icacls $StateKeyFile /setowner "NT AUTHORITY\SYSTEM" | Out-Null
    & icacls $StateKeyFile /inheritance:r /grant:r "SYSTEM:F" | Out-Null
}

Write-Host "Deadbolt lockdown hardening complete."
