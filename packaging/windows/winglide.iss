; WinGlide for Windows: a per-user installer (no admin prompt required) built with Inno Setup 6.
;
;   iscc /DAppVersion=0.8.0 /DOutputName=winglide-v0.8.0-windows-x64-setup packaging\windows\winglide.iss
;
; Installs winglide.exe to %LOCALAPPDATA%\winglide\bin, registers Windows sign-in autostart by default,
; and adds a Start menu shortcut. Uninstalling removes winglide.exe, shortcuts, and the startup entry
; while keeping paired laptop tokens in %LOCALAPPDATA%\winglide.

#ifndef AppVersion
  #define AppVersion "0.10.14"
#endif
#ifndef OutputName
  #define OutputName "winglide-v0.10.14-windows-x64-setup"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\target\release"
#endif

[Setup]
AppId={{8E4C7A92-3F18-4D9E-A510-7B6E2C4D89F1}
AppName=WinGlide
AppVersion={#AppVersion}
AppVerName=WinGlide {#AppVersion}
AppPublisher=Amritpal Singh
AppPublisherURL=https://github.com/boparaiamrit/winglide
AppSupportURL=https://github.com/boparaiamrit/winglide/issues
AppUpdatesURL=https://github.com/boparaiamrit/winglide/releases
VersionInfoVersion={#AppVersion}
VersionInfoDescription=WinGlide Windows x64 Setup
DefaultDirName={localappdata}\winglide\bin
DisableDirPage=yes
DisableProgramGroupPage=yes
UsePreviousTasks=no
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\..\dist
OutputBaseFilename={#OutputName}
SetupIconFile=..\..\assets\winglide.ico
UninstallDisplayIcon={app}\winglide.exe
UninstallDisplayName=WinGlide
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
CloseApplications=force
RestartApplications=no

[Messages]
WelcomeLabel2=This installs WinGlide {#AppVersion}: control up to three Windows laptops seamlessly from one keyboard, DPI-matched mouse, native folder drag-and-drop, shared microphone, shared speaker, and on-demand Windows 11 virtual webcam.%n%nWinGlide starts automatically in the system tray when you sign in to Windows. No administrator rights are needed.

[Tasks]
Name: "autostart"; Description: "Start WinGlide automatically in the system tray when Windows signs in"
Name: "firewall"; Description: "Allow WinGlide through Windows Defender Firewall (Private & Public Wi-Fi)"
Name: "desktopicon"; Description: "Add a desktop shortcut"; Flags: unchecked

[Files]
Source: "{#SourceDir}\winglide.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\winglide_vcam.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\WinGlide"; Filename: "{app}\winglide.exe"; Comment: "One keyboard, mouse, folder drag, shared mic & webcam across Windows laptops"
Name: "{autodesktop}\WinGlide"; Filename: "{app}\winglide.exe"; Comment: "One keyboard, mouse, folder drag, shared mic & webcam across Windows laptops"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "WinGlide"; ValueData: """{app}\winglide.exe"" --background"; Flags: uninsdeletevalue; Tasks: autostart
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueName: "WinGlide"; Flags: deletevalue; Tasks: not autostart

[Run]
Filename: "{app}\winglide.exe"; Description: "Launch WinGlide now"; Flags: postinstall nowait skipifsilent
Filename: "{app}\winglide.exe"; Parameters: "--background"; Flags: nowait; Check: ShouldRelaunch

[Code]
// Automatic updates run this installer with /VERYSILENT /RELAUNCH=1 so the app comes back in the tray.
function ShouldRelaunch(): Boolean;
begin
  Result := WizardSilent and (ExpandConstant('{param:RELAUNCH|0}') = '1');
end;

procedure ConfigureFirewallRule(AppExe: String);
var
  Cmd: String;
  Code: Integer;
begin
  Cmd := '/C netsh advfirewall firewall delete rule name="WinGlide" >nul 2>&1 & ' +
         'netsh advfirewall firewall delete rule name="winglide.exe" program="' + AppExe + '" >nul 2>&1 & ' +
         'netsh advfirewall firewall delete rule name="WinGlide â€” Multi-Laptop Windows Keyboard & Mouse Bridge" program="' + AppExe + '" >nul 2>&1 & ' +
         'netsh advfirewall firewall add rule name="WinGlide" dir=in action=allow profile=private,public program="' + AppExe + '" enable=yes >nul 2>&1';
  if IsAdmin then
    Exec(ExpandConstant('{cmd}'), Cmd, '', SW_HIDE, ewWaitUntilTerminated, Code)
  else if not WizardSilent then
    ShellExec('runas', ExpandConstant('{cmd}'), Cmd, '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  Exec('taskkill.exe', '/F /IM winglide.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Sleep(350);
  Result := '';
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('firewall') then
    ConfigureFirewallRule(ExpandConstant('{app}\winglide.exe'));
end;

function InitializeUninstall(): Boolean;
var
  Code: Integer;
begin
  Exec('taskkill.exe', '/F /IM winglide.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Sleep(250);
  Result := True;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Code: Integer;
begin
  if CurUninstallStep = usUninstall then
  begin
    // Remove WinGlide's elevated helpers (Admin Input Helper service, Virtual Camera COM DLL,
    // and WinGlide firewall rules) in one admin prompt so none of them outlive WinGlide.
    if (Exec(ExpandConstant('{sys}\sc.exe'), 'query WinGlideInput', '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0)) or
       FileExists('C:\ProgramData\WinGlide\winglide_vcam.dll') or
       DirExists('C:\ProgramData\WinGlide') then
      ShellExec('runas', ExpandConstant('{app}\winglide.exe'), '--uninstall-helpers=input,cam,firewall', '', SW_HIDE, ewWaitUntilTerminated, Code);
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'WinGlide');
    if IsAdmin then
      Exec(ExpandConstant('{cmd}'), '/C netsh advfirewall firewall delete rule name="WinGlide" >nul 2>&1', '', SW_HIDE, ewWaitUntilTerminated, Code);
  end;
  if (CurUninstallStep = usPostUninstall) and not UninstallSilent then
    MsgBox('WinGlide has been removed. Paired laptop keys and settings remain in ' +
      ExpandConstant('{localappdata}\winglide') + '. Delete that folder to remove them too.', mbInformation, MB_OK);
end;
