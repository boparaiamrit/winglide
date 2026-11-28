; WinGlide for Windows: a per-user installer (no admin prompt required) built with Inno Setup 6.
;
;   iscc /DAppVersion=0.1.0 /DOutputName=winglide-v0.1.0-windows-x64-setup packaging\windows\winglide.iss
;
; Installs winglide.exe to %LOCALAPPDATA%\winglide\bin and adds a Start menu shortcut.
; Uninstalling removes winglide.exe and shortcuts while keeping paired tokens in %LOCALAPPDATA%\winglide.

#ifndef AppVersion
  #define AppVersion "0.1.0"
#endif
#ifndef OutputName
  #define OutputName "winglide-setup"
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
VersionInfoDescription=WinGlide setup
DefaultDirName={localappdata}\winglide\bin
DisableDirPage=yes
DisableProgramGroupPage=yes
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
WelcomeLabel2=This installs WinGlide {#AppVersion}: control up to three Windows laptops and multi-monitor setups seamlessly from one keyboard and mouse over LAN.%n%nPair your laptops once with a 6-digit code and glide across screen edges. No administrator rights are needed.

[Tasks]
Name: "autostart"; Description: "Start WinGlide in the system tray when Windows signs in"; Flags: checkedonce
Name: "desktopicon"; Description: "Add a desktop shortcut"; Flags: unchecked

[Files]
Source: "{#SourceDir}\winglide.exe"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\WinGlide"; Filename: "{app}\winglide.exe"; Comment: "One keyboard and mouse across three Windows laptops"
Name: "{autodesktop}\WinGlide"; Filename: "{app}\winglide.exe"; Comment: "One keyboard and mouse across three Windows laptops"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "WinGlide"; ValueData: """{app}\winglide.exe"" --background"; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\winglide.exe"; Description: "Launch WinGlide"; Flags: postinstall nowait skipifsilent

[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  Exec('taskkill.exe', '/F /IM winglide.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if (CurUninstallStep = usPostUninstall) and not UninstallSilent then
    MsgBox('WinGlide has been removed. Paired laptop keys and settings remain in ' +
      ExpandConstant('{localappdata}\winglide') + '. Delete that folder to remove them too.', mbInformation, MB_OK);
end;
