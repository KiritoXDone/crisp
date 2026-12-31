; Crisp per-user Windows installer (Inno Setup 6).
; Build via release/windows/build_installer.ps1 which supplies version,
; architecture, staged files, and output location.

#ifndef MyAppVersion
  #define MyAppVersion "0.3.0-rc.1"
#endif
#ifndef MyAppArch
  #define MyAppArch "x86_64"
#endif
#ifndef MyArchAllowed
  #define MyArchAllowed "x64compatible"
#endif
#ifndef MyArch64BitMode
  #define MyArch64BitMode "x64compatible"
#endif
#ifndef MySourceDir
  #define MySourceDir "..\..\target\release"
#endif
#ifndef MyOutputDir
  #define MyOutputDir "..\..\target\release"
#endif
#ifndef MyOutputBaseFilename
  #define MyOutputBaseFilename "Crisp-Setup-" + MyAppArch
#endif

[Setup]
AppId={{B3D9D7E2-5C8F-4A9E-9F02-2C6A5B8D4E11}
AppName=Crisp
AppVersion={#MyAppVersion}
AppVerName=Crisp {#MyAppVersion}
AppPublisher=KiritoXDone
AppPublisherURL=https://github.com/KiritoXDone/crisp
AppSupportURL=https://github.com/KiritoXDone/crisp/issues
AppUpdatesURL=https://github.com/KiritoXDone/crisp/releases
DefaultDirName={localappdata}\Programs\Crisp
DefaultGroupName=Crisp
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed={#MyArchAllowed}
ArchitecturesInstallIn64BitMode={#MyArch64BitMode}
LicenseFile={#MySourceDir}\LICENSE
SetupIconFile=crisp.ico
UninstallDisplayIcon={app}\crisp.exe
UninstallDisplayName=Crisp
OutputDir={#MyOutputDir}
OutputBaseFilename={#MyOutputBaseFilename}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no
ChangesEnvironment=yes

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "addtopath"; Description: "Add Crisp CLI (&crisp.exe) to your user PATH"; GroupDescription: "Additional options:"
Name: "desktopicon"; Description: "Create a &desktop shortcut"; GroupDescription: "Additional options:"; Flags: unchecked
Name: "autostart"; Description: "Start Crisp automatically when you sign in to Windows"; GroupDescription: "Additional options:"; Flags: unchecked

[Files]
Source: "{#MySourceDir}\crisp.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MySourceDir}\crisp.exe.manifest"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MySourceDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#MySourceDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Crisp"; Filename: "{app}\crisp.exe"
Name: "{autodesktop}\Crisp"; Filename: "{app}\crisp.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Crisp"; ValueData: """{app}\crisp.exe"" --autostart"; Tasks: autostart

[Run]
Filename: "{app}\crisp.exe"; Description: "Launch Crisp"; Flags: nowait postinstall skipifsilent

[Code]
const
  EnvKey = 'Environment';

function NormalizeDir(const S: string): string;
begin
  Result := Trim(S);
  while (Length(Result) > 1) and (Result[Length(Result)] = '\') do
    Delete(Result, Length(Result), 1);
end;

function PathContains(const PathValue, Target: string): Boolean;
var
  Remaining, Entry, Needle: string;
  SepPos: Integer;
begin
  Result := False;
  Needle := UpperCase(NormalizeDir(Target));
  Remaining := PathValue;
  while Length(Remaining) > 0 do
  begin
    SepPos := Pos(';', Remaining);
    if SepPos > 0 then
    begin
      Entry := Copy(Remaining, 1, SepPos - 1);
      Delete(Remaining, 1, SepPos);
    end
    else
    begin
      Entry := Remaining;
      Remaining := '';
    end;
    if UpperCase(NormalizeDir(Entry)) = Needle then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

procedure AddToUserPath(const Dir: string);
var
  Current: string;
begin
  if not RegQueryStringValue(HKCU, EnvKey, 'Path', Current) then
    Current := '';
  if PathContains(Current, Dir) then
    Exit;
  if (Length(Current) > 0) and (Current[Length(Current)] <> ';') then
    Current := Current + ';';
  Current := Current + Dir;
  RegWriteExpandStringValue(HKCU, EnvKey, 'Path', Current);
end;

procedure RemoveFromUserPath(const Dir: string);
var
  Current, Remaining, Entry, Updated, Needle: string;
  SepPos: Integer;
begin
  if not RegQueryStringValue(HKCU, EnvKey, 'Path', Current) then
    Exit;
  Needle := UpperCase(NormalizeDir(Dir));
  Remaining := Current;
  Updated := '';
  while Length(Remaining) > 0 do
  begin
    SepPos := Pos(';', Remaining);
    if SepPos > 0 then
    begin
      Entry := Copy(Remaining, 1, SepPos - 1);
      Delete(Remaining, 1, SepPos);
    end
    else
    begin
      Entry := Remaining;
      Remaining := '';
    end;
    if (Length(Trim(Entry)) > 0) and (UpperCase(NormalizeDir(Entry)) <> Needle) then
    begin
      if Length(Updated) > 0 then
        Updated := Updated + ';';
      Updated := Updated + Entry;
    end;
  end;
  if Updated <> Current then
    RegWriteExpandStringValue(HKCU, EnvKey, 'Path', Updated);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
    AddToUserPath(ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';
var
  Entry, QuotedExe: string;
begin
  if CurUninstallStep = usPostUninstall then
  begin
    RemoveFromUserPath(ExpandConstant('{app}'));
    { Settings may have enabled sign-in after setup. Preserve other installs. }
    QuotedExe := '"' + ExpandConstant('{app}\crisp.exe') + '"';
    if RegQueryStringValue(HKCU, RunKey, 'Crisp', Entry) and
       ((CompareText(Entry, QuotedExe) = 0) or
        (CompareText(Entry, QuotedExe + ' --autostart') = 0)) then
      RegDeleteValue(HKCU, RunKey, 'Crisp');
  end;
end;
