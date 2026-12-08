; Deadbolt Inno Setup Installer Script
; Packages release Rust binaries, Native Messaging manifests, multi-target extensions, and services.

#define MyAppName "Deadbolt"
#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif
#define MyAppExeName "blocker-ui.exe"

[Setup]
AppId={{8D6B4A7E-5D9F-4C2B-9A21-6E0D7C5F1B90}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
DefaultDirName={commonpf64}\Blocker
DefaultGroupName={#MyAppName}
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\target\installer
OutputBaseFilename=Deadbolt-Setup-{#MyAppVersion}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Dirs]
Name: "{commonappdata}\Blocker"; Permissions: admins-read system-full

[Files]
Source: "..\target\release\blocker-svc.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\blocker-watchdog.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\blocker-nmh.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\blocker-ctl.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\blocker-ui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\manifests\nmh-chromium.json"; DestDir: "{app}\manifests"; Flags: ignoreversion
Source: "..\manifests\nmh-mozilla.json"; DestDir: "{app}\manifests"; Flags: ignoreversion
Source: "..\extension\dist\*"; DestDir: "{app}\extension"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "..\scripts\*"; DestDir: "{app}\scripts"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Registry]
Root: HKLM; Subkey: "SOFTWARE\Google\Chrome\NativeMessagingHosts\com.blocker.host"; ValueType: string; ValueData: "{app}\manifests\nmh-chromium.json"; Flags: uninsdeletekey
Root: HKLM; Subkey: "SOFTWARE\Microsoft\Edge\NativeMessagingHosts\com.blocker.host"; ValueType: string; ValueData: "{app}\manifests\nmh-chromium.json"; Flags: uninsdeletekey
Root: HKLM; Subkey: "SOFTWARE\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.blocker.host"; ValueType: string; ValueData: "{app}\manifests\nmh-chromium.json"; Flags: uninsdeletekey
Root: HKLM; Subkey: "SOFTWARE\Chromium\NativeMessagingHosts\com.blocker.host"; ValueType: string; ValueData: "{app}\manifests\nmh-chromium.json"; Flags: uninsdeletekey
Root: HKLM; Subkey: "SOFTWARE\Mozilla\NativeMessagingHosts\com.blocker.host"; ValueType: string; ValueData: "{app}\manifests\nmh-mozilla.json"; Flags: uninsdeletekey
Root: HKLM; Subkey: "SOFTWARE\Deadbolt\Integrity"; Flags: uninsdeletekey

[Run]
Filename: "sc.exe"; Parameters: "create BlockerSvc binPath= ""\""{app}\blocker-svc.exe\"""" start= auto DisplayName= ""Deadbolt Blocker Service"" obj= ""LocalSystem"""; Flags: runhidden waituntilterminated
Filename: "sc.exe"; Parameters: "create BlockerWatchdog binPath= ""\""{app}\blocker-watchdog.exe\"""" start= auto DisplayName= ""Deadbolt Watchdog Service"" obj= ""LocalSystem"""; Flags: runhidden waituntilterminated
Filename: "sc.exe"; Parameters: "start BlockerSvc"; Flags: runhidden waituntilterminated
Filename: "sc.exe"; Parameters: "start BlockerWatchdog"; Flags: runhidden waituntilterminated
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "sc.exe"; Parameters: "stop BlockerWatchdog"; Flags: runhidden waituntilterminated; RunOnceId: "StopWatchdog"
Filename: "sc.exe"; Parameters: "stop BlockerSvc"; Flags: runhidden waituntilterminated; RunOnceId: "StopSvc"
Filename: "sc.exe"; Parameters: "delete BlockerWatchdog"; Flags: runhidden waituntilterminated; RunOnceId: "DelWatchdog"
Filename: "sc.exe"; Parameters: "delete BlockerSvc"; Flags: runhidden waituntilterminated; RunOnceId: "DelSvc"

[Code]
procedure RewriteManifestPath(const ManifestPath, NmhExePath: string);
var
  Content: AnsiString;
  EscapedPath: string;
begin
  if LoadStringFromFile(ManifestPath, Content) then
  begin
    EscapedPath := NmhExePath;
    StringChangeEx(EscapedPath, '\', '\\', True);
    StringChangeEx(Content, 'C:\\Program Files\\Blocker\\blocker-nmh.exe', EscapedPath, True);
    SaveStringToFile(ManifestPath, Content, False);
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  AppDir, NmhPath, SvcHash, WdHash, NmhHash: string;
begin
  if CurStep = ssPostInstall then
  begin
    AppDir := ExpandConstant('{app}');
    NmhPath := AppDir + '\blocker-nmh.exe';

    RewriteManifestPath(AppDir + '\manifests\nmh-chromium.json', NmhPath);
    RewriteManifestPath(AppDir + '\manifests\nmh-mozilla.json', NmhPath);

    SvcHash := Lowercase(GetSHA256OfFile(AppDir + '\blocker-svc.exe'));
    WdHash  := Lowercase(GetSHA256OfFile(AppDir + '\blocker-watchdog.exe'));
    NmhHash := Lowercase(GetSHA256OfFile(NmhPath));

    RegWriteStringValue(HKEY_LOCAL_MACHINE, 'SOFTWARE\Deadbolt\Integrity', 'SvcSha256', SvcHash);
    RegWriteStringValue(HKEY_LOCAL_MACHINE, 'SOFTWARE\Deadbolt\Integrity', 'WatchdogSha256', WdHash);
    RegWriteStringValue(HKEY_LOCAL_MACHINE, 'SOFTWARE\Deadbolt\Integrity', 'NmhSha256', NmhHash);
  end;
end;
