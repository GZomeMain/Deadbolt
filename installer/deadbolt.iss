; Deadbolt Inno Setup Installer Script
; Packages release Rust binaries, Native Messaging manifests, signed Gecko XPI, and Windows services.
; Zen policies.json, extension/build.mjs, and manifests/nmh-mozilla.json use Extension ID "deadbolt@deadbolt.invalid".

#define MyAppName "Deadbolt"
#ifndef MyAppVersion
  #define MyAppVersion "0.2.0"
#endif
#define MyAppExeName "blocker-ui.exe"
#define GeckoPolicyExtId "deadbolt@deadbolt.invalid"

[Setup]
AppId={{8D6B4A7E-5D9F-4C2B-9A21-6E0D7C5F1B90}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
DefaultDirName={autopf}\Blocker
DefaultGroupName={#MyAppName}
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\dist
OutputBaseFilename=Deadbolt-Setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Dirs]
Name: "{commonappdata}\Blocker"; Permissions: admins-readexec system-full
Name: "{app}\chrome-ext"; Permissions: users-readexec

[Files]
Source: "..\target\release\blocker-svc.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\blocker-watchdog.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\blocker-nmh.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\blocker-ctl.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\blocker-ui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\manifests\nmh-chromium.json"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\manifests\nmh-mozilla.json"; DestDir: "{app}"; Flags: ignoreversion; AfterInstall: ConfigureInstalledArtifacts
Source: "..\extension\dist\signed\deadbolt.xpi"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "..\extension\dist\chromium-mv3\*"; DestDir: "{app}\chrome-ext"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\extension\dist\*"; DestDir: "{app}\extension"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist
Source: "..\scripts\*"; DestDir: "{app}\scripts"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Registry]
Root: HKLM; Subkey: "SOFTWARE\Google\Chrome\NativeMessagingHosts\com.blocker.host"; ValueType: string; ValueName: ""; ValueData: "{app}\nmh-chromium.json"; Flags: uninsdeletekey
Root: HKLM; Subkey: "SOFTWARE\Microsoft\Edge\NativeMessagingHosts\com.blocker.host"; ValueType: string; ValueName: ""; ValueData: "{app}\nmh-chromium.json"; Flags: uninsdeletekey
Root: HKLM; Subkey: "SOFTWARE\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.blocker.host"; ValueType: string; ValueName: ""; ValueData: "{app}\nmh-chromium.json"; Flags: uninsdeletekey
Root: HKLM; Subkey: "SOFTWARE\Chromium\NativeMessagingHosts\com.blocker.host"; ValueType: string; ValueName: ""; ValueData: "{app}\nmh-chromium.json"; Flags: uninsdeletekey
Root: HKLM; Subkey: "SOFTWARE\Vivaldi\NativeMessagingHosts\com.blocker.host"; ValueType: string; ValueName: ""; ValueData: "{app}\nmh-chromium.json"; Flags: uninsdeletekey
Root: HKLM; Subkey: "SOFTWARE\Mozilla\NativeMessagingHosts\com.blocker.host"; ValueType: string; ValueData: "{app}\nmh-mozilla.json"; Flags: uninsdeletekey
Root: HKLM; Subkey: "SOFTWARE\Deadbolt\Integrity"; Flags: uninsdeletekey

[Run]
Filename: "sc.exe"; Parameters: "create BlockerSvc binPath= ""\""{app}\blocker-svc.exe\"""" start= auto DisplayName= ""Deadbolt Blocker Service"" obj= ""LocalSystem"""; Flags: runhidden waituntilterminated
Filename: "sc.exe"; Parameters: "config BlockerSvc binPath= ""\""{app}\blocker-svc.exe\"""" start= auto DisplayName= ""Deadbolt Blocker Service"" obj= ""LocalSystem"""; Flags: runhidden waituntilterminated
Filename: "sc.exe"; Parameters: "create BlockerWatchdog binPath= ""\""{app}\blocker-watchdog.exe\"""" start= auto DisplayName= ""Deadbolt Watchdog Service"" obj= ""LocalSystem"""; Flags: runhidden waituntilterminated
Filename: "sc.exe"; Parameters: "config BlockerWatchdog binPath= ""\""{app}\blocker-watchdog.exe\"""" start= auto DisplayName= ""Deadbolt Watchdog Service"" obj= ""LocalSystem"""; Flags: runhidden waituntilterminated
Filename: "sc.exe"; Parameters: "start BlockerSvc"; Flags: runhidden waituntilterminated
Filename: "sc.exe"; Parameters: "start BlockerWatchdog"; Flags: runhidden waituntilterminated
Filename: "{app}\{#MyAppExeName}"; Description: "Launch Deadbolt"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "sc.exe"; Parameters: "stop BlockerWatchdog"; Flags: runhidden waituntilterminated; RunOnceId: "StopWatchdog"
Filename: "sc.exe"; Parameters: "stop BlockerSvc"; Flags: runhidden waituntilterminated; RunOnceId: "StopSvc"
Filename: "taskkill.exe"; Parameters: "/F /IM blocker-watchdog.exe"; Flags: runhidden waituntilterminated; RunOnceId: "KillWatchdog"
Filename: "taskkill.exe"; Parameters: "/F /IM blocker-svc.exe"; Flags: runhidden waituntilterminated; RunOnceId: "KillSvc"
Filename: "taskkill.exe"; Parameters: "/F /IM blocker-nmh.exe"; Flags: runhidden waituntilterminated; RunOnceId: "KillNmh"
Filename: "taskkill.exe"; Parameters: "/F /IM blocker-ui.exe"; Flags: runhidden waituntilterminated; RunOnceId: "KillUi"
Filename: "sc.exe"; Parameters: "delete BlockerWatchdog"; Flags: runhidden waituntilterminated; RunOnceId: "DelWatchdog"
Filename: "sc.exe"; Parameters: "delete BlockerSvc"; Flags: runhidden waituntilterminated; RunOnceId: "DelSvc"

[Code]
procedure RewriteManifestPath(const ManifestPath, NmhExePath: string);
var
  RawContent: AnsiString;
  Content, EscapedPath: string;
begin
  if LoadStringFromFile(ManifestPath, RawContent) then
  begin
    Content := String(RawContent);
    EscapedPath := NmhExePath;
    StringChangeEx(EscapedPath, '\', '\\', True);
    StringChangeEx(Content, 'C:\\Program Files\\Blocker\\blocker-nmh.exe', EscapedPath, True);
    SaveStringToFile(ManifestPath, AnsiString(Content), False);
  end;
end;

function BuildFileUrl(const FilePath: string): string;
var
  S: string;
begin
  S := FilePath;
  StringChangeEx(S, '\', '/', True);
  StringChangeEx(S, '%', '%25', True);
  StringChangeEx(S, ' ', '%20', True);
  Result := 'file:///' + S;
end;

procedure DeployZenPoliciesForDir(const ZenDir, InstallUrl: string);
var
  DistDir, PolicyFile, JsonText: string;
  ResultCode: Integer;
begin
  if not DirExists(ZenDir) then
    Exit;

  DistDir := AddBackslash(ZenDir) + 'distribution';
  if ForceDirectories(DistDir) then
  begin
    PolicyFile := AddBackslash(DistDir) + 'policies.json';
    if FileExists(PolicyFile) then
      Exec('attrib.exe', '-R "' + PolicyFile + '"', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);

    JsonText :=
      '{' + #13#10 +
      '  "policies": {' + #13#10 +
      '    "ExtensionSettings": {' + #13#10 +
      '      "{#GeckoPolicyExtId}": {' + #13#10 +
      '        "installation_mode": "force_installed",' + #13#10 +
      '        "install_url": "' + InstallUrl + '"' + #13#10 +
      '      }' + #13#10 +
      '    }' + #13#10 +
      '  }' + #13#10 +
      '}' + #13#10;
    SaveStringToFile(PolicyFile, AnsiString(JsonText), False);
  end;
end;

procedure DeployZenPolicies(const AppDir: string);
var
  InstallUrl: string;
begin
  InstallUrl := BuildFileUrl(AddBackslash(AppDir) + 'deadbolt.xpi');
  DeployZenPoliciesForDir(ExpandConstant('{autopf}\Zen Browser'), InstallUrl);
  DeployZenPoliciesForDir(ExpandConstant('{localappdata}\Zen Browser'), InstallUrl);
  DeployZenPoliciesForDir(ExpandConstant('{localappdata}\Programs\Zen Browser'), InstallUrl);
end;

procedure RemoveZenPoliciesForDir(const ZenDir: string);
var
  PolicyFile: string;
  ResultCode: Integer;
begin
  PolicyFile := AddBackslash(ZenDir) + 'distribution\policies.json';
  if FileExists(PolicyFile) then
  begin
    Exec('attrib.exe', '-R "' + PolicyFile + '"', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    DeleteFile(PolicyFile);
  end;
end;

procedure RemoveZenPolicies;
begin
  RemoveZenPoliciesForDir(ExpandConstant('{autopf}\Zen Browser'));
  RemoveZenPoliciesForDir(ExpandConstant('{localappdata}\Zen Browser'));
  RemoveZenPoliciesForDir(ExpandConstant('{localappdata}\Programs\Zen Browser'));
end;

procedure ConfigureInstalledArtifacts;
var
  AppDir, NmhPath, SvcHash, WdHash, NmhHash: string;
begin
  AppDir := ExpandConstant('{app}');
  NmhPath := AddBackslash(AppDir) + 'blocker-nmh.exe';

  RewriteManifestPath(AddBackslash(AppDir) + 'nmh-chromium.json', NmhPath);
  RewriteManifestPath(AddBackslash(AppDir) + 'nmh-mozilla.json', NmhPath);

  SvcHash := Lowercase(GetSHA256OfFile(AddBackslash(AppDir) + 'blocker-svc.exe'));
  WdHash  := Lowercase(GetSHA256OfFile(AddBackslash(AppDir) + 'blocker-watchdog.exe'));
  NmhHash := Lowercase(GetSHA256OfFile(NmhPath));

  RegWriteStringValue(HKEY_LOCAL_MACHINE, 'SOFTWARE\Deadbolt\Integrity', 'SvcSha256', SvcHash);
  RegWriteStringValue(HKEY_LOCAL_MACHINE, 'SOFTWARE\Deadbolt\Integrity', 'WatchdogSha256', WdHash);
  RegWriteStringValue(HKEY_LOCAL_MACHINE, 'SOFTWARE\Deadbolt\Integrity', 'NmhSha256', NmhHash);

  DeployZenPolicies(AppDir);
end;

procedure StopExistingServicesForUpgrade;
var
  ResultCode: Integer;
begin
  Exec('sc.exe', 'stop BlockerWatchdog', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec('sc.exe', 'stop BlockerSvc', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Sleep(800);
  Exec('taskkill.exe', '/F /IM blocker-watchdog.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec('taskkill.exe', '/F /IM blocker-svc.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec('taskkill.exe', '/F /IM blocker-nmh.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec('taskkill.exe', '/F /IM blocker-ui.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Exec('taskkill.exe', '/F /IM blocker-ctl.exe', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Sleep(300);
end;

function IsDeadboltLockActiveFromDir(const AppDir: string): Boolean;
var
  CtlPath, OutDir, OutFile, StateFile: string;
  ResultCode: Integer;
  RawContent: AnsiString;
  StatusJson: string;
begin
  Result := False;
  StateFile := ExpandConstant('{commonappdata}\Blocker\state.json');
  CtlPath := AddBackslash(AppDir) + 'blocker-ctl.exe';
  if not FileExists(CtlPath) then
  begin
    // Fail closed if state.json exists on disk but blocker-ctl.exe is unavailable
    if FileExists(StateFile) then
      Result := True;
    Exit;
  end;

  OutDir := AddBackslash(AppDir);
  OutFile := OutDir + 'deadbolt-lock-status.json';
  if FileExists(OutFile) then
    DeleteFile(OutFile);

  if Exec('cmd.exe', '/C ""' + CtlPath + '" status --json > "' + OutFile + '" 2>NUL"', '', SW_HIDE, ewWaitUntilTerminated, ResultCode) then
  begin
    if (ResultCode = 0) and FileExists(OutFile) and LoadStringFromFile(OutFile, RawContent) then
    begin
      StatusJson := Lowercase(String(RawContent));
      if (Pos('"locked": true', StatusJson) > 0) or (Pos('"locked":true', StatusJson) > 0) then
        Result := True;
    end
    else if FileExists(StateFile) then
    begin
      Result := True;
    end;
  end
  else if FileExists(StateFile) then
  begin
    Result := True;
  end;

  if FileExists(OutFile) then
    DeleteFile(OutFile);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ExistingAppDir: string;
begin
  Result := '';
  ExistingAppDir := ExpandConstant('{autopf}\Blocker');
  if IsDeadboltLockActiveFromDir(ExistingAppDir) then
  begin
    Result := 'Deadbolt cannot be upgraded or reinstalled while a lock is currently active.';
    Exit;
  end;
  // Stop running services and lingering blocker-* processes before file-lock checks and upgrades
  // while preserving C:\ProgramData\Blocker\state.json
  StopExistingServicesForUpgrade;
end;

function IsDeadboltLockActive: Boolean;
begin
  Result := IsDeadboltLockActiveFromDir(ExtractFileDir(ExpandConstant('{uninstallexe}')));
end;

function InitializeUninstall(): Boolean;
begin
  Result := True;
  if IsDeadboltLockActive then
  begin
    if not UninstallSilent then
      MsgBox(
        'Deadbolt cannot be uninstalled while a lock is currently active.' + #13#10#13#10 +
        'Wait for the active lock to expire or complete its unlock challenge before uninstalling.',
        mbError,
        MB_OK
      );
    Result := False;
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
  begin
    RemoveZenPolicies;
  end;
end;
