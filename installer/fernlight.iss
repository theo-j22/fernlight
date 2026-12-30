; Fernlight installer. Build it with build-installer.ps1, which passes AppVersion, PublishDir, SourceZip, OutputDir and RustLicences.

[Setup]
; Windows recognises updates by this id. Never change it. It is not that of the version in C#, which can stay installed.
AppId={{1985024A-2218-4B82-A781-6CAEA3BD4C3E}
AppName=Fernlight (Rust)
AppVersion={#AppVersion}
AppVerName=Fernlight (Rust) {#AppVersion}
AppPublisher=Fernlight contributors
VersionInfoVersion={#AppVersion}
; For the current user only, so nobody is asked for an administrator password.
PrivilegesRequired=lowest
DefaultDirName={autopf}\Fernlight Rust
DisableProgramGroupPage=yes
DisableDirPage=auto
LicenseFile=terms.txt
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
SetupIconFile={#PublishDir}\Assets\Fernlight.ico
UninstallDisplayIcon={app}\Fernlight.exe
WizardStyle=modern dynamic
Compression=lzma2/max
SolidCompression=yes
; Fernlight may be playing something, so setup asks instead of closing it. See FernlightClosed.
CloseApplications=no
OutputDir={#OutputDir}
ChangesAssociations=yes
OutputBaseFilename=Fernlight-Rust-Setup-{#AppVersion}-x64

[Tasks]
Name: desktopicon; Description: "Add a desktop shortcut"; Flags: unchecked
Name: mpvsource; Description: "Also keep the source code of the mpv player (60 MB)"; Flags: unchecked

[InstallDelete]
; An update must not leave old plugins behind.
Type: filesandordirs; Name: "{app}\libvlc"

[Files]
Source: "{#PublishDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs
Source: "mpv\libmpv-2.dll"; DestDir: "{app}\mpv"; Flags: ignoreversion
Source: "{#SourceZip}"; DestDir: "{app}\source"; DestName: "fernlight-source.zip"; Flags: ignoreversion
Source: "THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "{#RustLicences}"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "mpv\licenses\*"; DestDir: "{app}\licenses\mpv"; Flags: ignoreversion
; mpv's licence asks that its source goes along with it. It is always in the installer, and copied to the PC on request.
Source: "mpv\build-libmpv.sh"; DestDir: "{app}\source\mpv"; Tasks: mpvsource; Flags: ignoreversion
Source: "mpv\sources\*"; DestDir: "{app}\source\mpv\sources"; Tasks: mpvsource; Flags: ignoreversion nocompression

[Icons]
Name: "{autoprograms}\Fernlight (Rust)"; Filename: "{app}\Fernlight.exe"
Name: "{autodesktop}\Fernlight (Rust)"; Filename: "{app}\Fernlight.exe"; Tasks: desktopicon

[Registry]
; Offers Fernlight under Open with and in Windows' list of default apps. It takes no file type away from another app.
Root: HKCU; Subkey: "Software\Classes\FernlightRust.Video"; ValueType: string; ValueData: "Video"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\FernlightRust.Video\DefaultIcon"; ValueType: string; ValueData: "{app}\Fernlight.exe,0"
Root: HKCU; Subkey: "Software\Classes\FernlightRust.Video\shell\open\command"; ValueType: string; ValueData: """{app}\Fernlight.exe"" ""%1"""
Root: HKCU; Subkey: "Software\FernlightRust"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\FernlightRust\Capabilities"; ValueType: string; ValueName: "ApplicationName"; ValueData: "Fernlight (Rust)"
Root: HKCU; Subkey: "Software\FernlightRust\Capabilities"; ValueType: string; ValueName: "ApplicationDescription"; ValueData: "Plays films, series and video files"
Root: HKCU; Subkey: "Software\RegisteredApplications"; ValueType: string; ValueName: "Fernlight (Rust)"; ValueData: "Software\FernlightRust\Capabilities"; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.mkv\OpenWithProgids"; ValueType: string; ValueName: "FernlightRust.Video"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\FernlightRust\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mkv"; ValueData: "FernlightRust.Video"
Root: HKCU; Subkey: "Software\Classes\.mp4\OpenWithProgids"; ValueType: string; ValueName: "FernlightRust.Video"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\FernlightRust\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mp4"; ValueData: "FernlightRust.Video"
Root: HKCU; Subkey: "Software\Classes\.m4v\OpenWithProgids"; ValueType: string; ValueName: "FernlightRust.Video"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\FernlightRust\Capabilities\FileAssociations"; ValueType: string; ValueName: ".m4v"; ValueData: "FernlightRust.Video"
Root: HKCU; Subkey: "Software\Classes\.webm\OpenWithProgids"; ValueType: string; ValueName: "FernlightRust.Video"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\FernlightRust\Capabilities\FileAssociations"; ValueType: string; ValueName: ".webm"; ValueData: "FernlightRust.Video"
Root: HKCU; Subkey: "Software\Classes\.avi\OpenWithProgids"; ValueType: string; ValueName: "FernlightRust.Video"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\FernlightRust\Capabilities\FileAssociations"; ValueType: string; ValueName: ".avi"; ValueData: "FernlightRust.Video"
Root: HKCU; Subkey: "Software\Classes\.mov\OpenWithProgids"; ValueType: string; ValueName: "FernlightRust.Video"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\FernlightRust\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mov"; ValueData: "FernlightRust.Video"
Root: HKCU; Subkey: "Software\Classes\.ts\OpenWithProgids"; ValueType: string; ValueName: "FernlightRust.Video"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\FernlightRust\Capabilities\FileAssociations"; ValueType: string; ValueName: ".ts"; ValueData: "FernlightRust.Video"
Root: HKCU; Subkey: "Software\Classes\.m2ts\OpenWithProgids"; ValueType: string; ValueName: "FernlightRust.Video"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\FernlightRust\Capabilities\FileAssociations"; ValueType: string; ValueName: ".m2ts"; ValueData: "FernlightRust.Video"
Root: HKCU; Subkey: "Software\Classes\.mpg\OpenWithProgids"; ValueType: string; ValueName: "FernlightRust.Video"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\FernlightRust\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mpg"; ValueData: "FernlightRust.Video"
Root: HKCU; Subkey: "Software\Classes\.mpeg\OpenWithProgids"; ValueType: string; ValueName: "FernlightRust.Video"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\FernlightRust\Capabilities\FileAssociations"; ValueType: string; ValueName: ".mpeg"; ValueData: "FernlightRust.Video"
Root: HKCU; Subkey: "Software\Classes\.wmv\OpenWithProgids"; ValueType: string; ValueName: "FernlightRust.Video"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\FernlightRust\Capabilities\FileAssociations"; ValueType: string; ValueName: ".wmv"; ValueData: "FernlightRust.Video"
Root: HKCU; Subkey: "Software\Classes\.flv\OpenWithProgids"; ValueType: string; ValueName: "FernlightRust.Video"; ValueData: ""; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\FernlightRust\Capabilities\FileAssociations"; ValueType: string; ValueName: ".flv"; ValueData: "FernlightRust.Video"

[Run]
Filename: "{app}\Fernlight.exe"; Description: "Open Fernlight (Rust)"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; Left over only if Fernlight was stopped while it played a torrent. Removed even if the person keeps their data.
Type: filesandordirs; Name: "{localappdata}\Fernlight-Rust\torrents"

[Code]
function OpenEvent(Access: LongWord; Inherit: BOOL; Name: String): THandle;
  external 'OpenEventW@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): BOOL;
  external 'CloseHandle@kernel32.dll stdcall';

// Fernlight holds this event while it runs, also when only its icon next to the clock is left. See main.rs.
function FernlightRunning: Boolean;
var
  Event: THandle;
begin
  Event := OpenEvent($100000 { SYNCHRONIZE }, False, 'Local\FernlightRust.Opened');
  Result := Event <> 0;
  if Result then CloseHandle(Event);
end;

// Waits until the person has closed Fernlight. Without anyone to ask, the answer is no.
function FernlightClosed: Boolean;
begin
  Result := True;
  while Result and FernlightRunning do
    Result := SuppressibleMsgBox('Fernlight is open. Close it, then choose Retry.'
      + #13#10#13#10 + 'If you see no window, right-click the Fernlight icon next to the clock and choose Quit.',
      mbError, MB_RETRYCANCEL, IDCANCEL) = IDRETRY;
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  if not FernlightClosed then Result := 'Fernlight is open. Close it and start setup again.';
end;

function InitializeUninstall: Boolean;
begin
  Result := FernlightClosed;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Data: String;
begin
  if CurUninstallStep <> usPostUninstall then exit;
  Data := ExpandConstant('{localappdata}\Fernlight-Rust');
  // Without anyone to ask, the data stays.
  if DirExists(Data) and (SuppressibleMsgBox('Also delete the data of Fernlight (Rust) on this PC? That is your sign-in, add-ons, library, watch progress and settings.'
    + #13#10#13#10 + 'Choose No if you may install Fernlight again.', mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES) then
    DelTree(Data, True, True, True);
end;
