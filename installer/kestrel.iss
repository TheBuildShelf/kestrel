; Inno Setup 6 script for Kestrel.
; Build the release binary first (cargo build --release --locked), then:
;   "%ProgramFiles(x86)%\Inno Setup 6\ISCC.exe" installer\kestrel.iss
; Output: dist\Kestrel-Setup-0.1.0.exe

#define AppName    "Kestrel"
#define AppVersion "0.1.10"
#define AppExe     "kestrel.exe"

[Setup]
AppId={{DE5D0395-597C-413C-B6F1-D744846C0862}
AppName={#AppName}
AppVersion={#AppVersion}
CloseApplications=yes
RestartApplications=no
AppPublisher=Kestrel
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
SetupIconFile=..\assets\kestrel.ico
UninstallDisplayIcon={app}\{#AppExe}
OutputDir=..\dist
OutputBaseFilename=Kestrel-Setup-{#AppVersion}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; GroupDescription: "Shortcuts:"; Flags: unchecked

[Files]
Source: "..\target\release\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Registry]
; Makes Kestrel selectable under Settings > Apps > Default apps (Windows asks the user to confirm).
Root: HKA; Subkey: "Software\Classes\KestrelHTML"; ValueType: string; ValueName: ""; ValueData: "Kestrel HTML Document"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Classes\KestrelHTML\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\{#AppExe},0"
Root: HKA; Subkey: "Software\Classes\KestrelHTML\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExe}"" ""%1"""
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\Kestrel"; ValueType: string; ValueName: ""; ValueData: "Kestrel"; Flags: uninsdeletekey
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\Kestrel\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: "{app}\{#AppExe},0"
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\Kestrel\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExe}"""
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\Kestrel\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Kestrel"
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\Kestrel\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Fast, lightweight browser with built-in ad blocking"
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\Kestrel\Capabilities\URLAssociations"; ValueType: string; ValueName: "http"; ValueData: "KestrelHTML"
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\Kestrel\Capabilities\URLAssociations"; ValueType: string; ValueName: "https"; ValueData: "KestrelHTML"
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\Kestrel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".htm"; ValueData: "KestrelHTML"
Root: HKA; Subkey: "Software\Clients\StartMenuInternet\Kestrel\Capabilities\FileAssociations"; ValueType: string; ValueName: ".html"; ValueData: "KestrelHTML"
Root: HKA; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "Kestrel"; ValueData: "Software\Clients\StartMenuInternet\Kestrel\Capabilities"; Flags: uninsdeletevalue

[Run]
Filename: "{app}\{#AppExe}"; Description: "Launch {#AppName}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\{#AppExe}"; Flags: nowait runasoriginaluser; Check: WizardSilent

; Browsing data in %LOCALAPPDATA%\Kestrel is intentionally kept on uninstall.

[Code]
function WebView2Installed(): Boolean;
var
  Ver, Id: String;
begin
  Id := '{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';
  Result :=
    (RegQueryStringValue(HKLM32, 'SOFTWARE\Microsoft\EdgeUpdate\Clients\' + Id, 'pv', Ver) and (Ver <> '') and (Ver <> '0.0.0.0')) or
    (RegQueryStringValue(HKLM64, 'SOFTWARE\Microsoft\EdgeUpdate\Clients\' + Id, 'pv', Ver) and (Ver <> '') and (Ver <> '0.0.0.0')) or
    (RegQueryStringValue(HKCU, 'Software\Microsoft\EdgeUpdate\Clients\' + Id, 'pv', Ver) and (Ver <> '') and (Ver <> '0.0.0.0'));
end;

function InitializeSetup(): Boolean;
begin
  Result := True;
  if not WebView2Installed() then
  begin
    if MsgBox('Kestrel needs the Microsoft Edge WebView2 Runtime (Evergreen), which was not found.' + #13#10 + #13#10 +
              'Install it from https://developer.microsoft.com/microsoft-edge/webview2/ (Evergreen) and run this setup again, ' +
              'or continue now and install it afterwards.' + #13#10 + #13#10 + 'Continue anyway?',
              mbConfirmation, MB_YESNO) = IDNO then
      Result := False;
  end;
end;
