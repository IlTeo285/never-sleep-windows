; Per-user installer: no administrator rights. Build it with
; scripts/build-installer.ps1, which passes Version, Built and Output.

#define Name "Never Sleep"
#define Exe "never-sleep.exe"
#define Id "6C0E7B52-3D0B-4E0E-9B57-5B0C5D7A1F43"

[Setup]
AppId={{{#Id}}
AppName={#Name}
AppVersion={#Version}
AppVerName={#Name} {#Version}
AppPublisher=Never Sleep for Windows (unofficial)
AppPublisherURL=https://github.com/IlTeo285/never-sleep-windows
AppSupportURL=https://github.com/IlTeo285/never-sleep-windows/issues
AppUpdatesURL=https://github.com/IlTeo285/never-sleep-windows/releases
VersionInfoVersion={#Version}
DefaultDirName={autopf}\{#Name}
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.22000
DisableProgramGroupPage=yes
; FolderIsSafe below is stricter than the usual question.
DirExistsWarning=no
WizardStyle=modern
SetupIconFile=..\assets\app-icon.ico
UninstallDisplayIcon={app}\app-icon.ico
UninstallDisplayName={#Name}
; The code below closes the app, which has no visible window to close.
CloseApplications=no
OutputDir={#Output}
OutputBaseFilename=never-sleep-{#Version}-setup
Compression=lzma2
SolidCompression=yes

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#Built}"; DestDir: "{app}"; DestName: "{#Exe}"; Flags: ignoreversion
Source: "..\assets\app-icon.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\docs\guide.md"; DestDir: "{app}"; DestName: "README.md"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\licenses\*"; DestDir: "{app}\licenses"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#Name}"; Filename: "{app}\{#Exe}"; IconFilename: "{app}\app-icon.ico"
Name: "{autodesktop}\{#Name}"; Filename: "{app}\{#Exe}"; IconFilename: "{app}\app-icon.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\{#Exe}"; Description: "{cm:LaunchProgram,{#Name}}"; Flags: nowait postinstall skipifsilent

; Downloaded updates. The settings are elsewhere, and have a question of their own.
[UninstallDelete]
Type: filesandordirs; Name: "{localappdata}\never-sleep-windows\updates"
Type: dirifempty; Name: "{localappdata}\never-sleep-windows"

[Code]
const
  WM_CLOSE = $0010;
  { These three match src/instance.rs, src/tray.rs and src/startup.rs. }
  ActiveMutex = 'Local\never-sleep-windows-active';
  TrayClass = 'NeverSleepTray';
  RunValue = 'NeverSleepWindows';
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
  UninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{{#Id}}_is1';
  FolderInUse = 'This folder already contains other files. Choose an empty or new folder, so that none of them are replaced.';
  StillRunning = 'Never Sleep is still running. Right-click its icon in the notification area, choose Quit Never Sleep, and try again.';

{ Asks the running copy to quit as its own menu does, so nothing is lost. }
function CloseApp: Boolean;
var
  Tray: HWND;
  Waited: Integer;
begin
  Waited := 0;
  while CheckForMutexes(ActiveMutex) and (Waited < 10000) do
  begin
    Tray := FindWindowByClassName(TrayClass);
    if (Tray <> 0) and (Waited mod 1000 = 0) then
      PostMessage(Tray, WM_CLOSE, 0, 0);
    Sleep(100);
    Waited := Waited + 100;
  end;
  Result := not CheckForMutexes(ActiveMutex);
end;

function IsEmpty(Folder: String): Boolean;
var
  Entry: TFindRec;
begin
  Result := True;
  if FindFirst(AddBackslash(Folder) + '*', Entry) then
  try
    repeat
      if (Entry.Name <> '.') and (Entry.Name <> '..') then
        Result := False;
    until not Result or not FindNext(Entry);
  finally
    FindClose(Entry);
  end;
end;

{ Files with the same names would be replaced now and deleted on uninstall, so
  only a new or empty folder will do, or the one where the app is installed. }
function FolderIsSafe(Folder: String): Boolean;
var
  Installed: String;
begin
  Result := IsEmpty(Folder);
  if not Result then
    if RegQueryStringValue(HKCU, UninstallKey, 'Inno Setup: App Path', Installed) then
      Result := CompareText(RemoveBackslashUnlessRoot(Installed), RemoveBackslashUnlessRoot(Folder)) = 0;
end;

function NextButtonClick(CurPageID: Integer): Boolean;
begin
  Result := (CurPageID <> wpSelectDir) or FolderIsSafe(WizardDirValue);
  if not Result then
    SuppressibleMsgBox(FolderInUse, mbError, MB_OK, IDOK);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  { Again, because the folder may have changed since it was chosen. }
  if not FolderIsSafe(WizardDirValue) then
    Result := FolderInUse
  else if CloseApp then
    Result := ''
  else
    Result := StillRunning;
end;

function InitializeUninstall: Boolean;
begin
  Result := CloseApp;
  if not Result then
    SuppressibleMsgBox(StillRunning, mbError, MB_OK, IDOK);
end;

{ Only the entry of this copy: another one may be in use elsewhere. }
procedure RemoveStartupEntry;
var
  Command: String;
begin
  if RegQueryStringValue(HKCU, RunKey, RunValue, Command) then
    if CompareText(Command, '"' + ExpandConstant('{app}\{#Exe}') + '" --autostart') = 0 then
      RegDeleteValue(HKCU, RunKey, RunValue);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Settings: String;
begin
  if CurUninstallStep = usUninstall then
    RemoveStartupEntry;
  if CurUninstallStep = usPostUninstall then
  begin
    Settings := ExpandConstant('{userappdata}\never-sleep-windows');
    if DirExists(Settings) then
      if SuppressibleMsgBox('Do you also want to delete your Never Sleep settings?', mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
        DelTree(Settings, True, True, True);
  end;
end;
