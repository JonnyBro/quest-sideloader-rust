; Inno Setup script for the Windows installer. The release workflow passes AppVersion and SourceDir (the folder with the built exe) on the command line.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\..\..\target\x86_64-pc-windows-msvc\release"
#endif

[Setup]
; Never change the AppId: updates find the installed copy by it.
AppId={{676817AC-495C-4950-9377-BF2DB6F30F71}
AppName=Quest Sideloader
AppVersion={#AppVersion}
AppPublisher=JonnyBro
AppPublisherURL=https://github.com/JonnyBro/quest-sideloader-rust
AppSupportURL=https://github.com/JonnyBro/quest-sideloader-rust/issues
AppUpdatesURL=https://github.com/JonnyBro/quest-sideloader-rust/releases
DefaultDirName={autopf}\Quest Sideloader
DefaultGroupName=Quest Sideloader
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
LicenseFile=..\..\..\LICENSE
SetupIconFile=..\assets\app-icon\quest-sideloader.ico
UninstallDisplayIcon={app}\quest-sideloader.exe
WizardStyle=modern
Compression=lzma2
SolidCompression=yes
CloseApplications=yes
OutputBaseFilename=quest-sideloader-setup

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "ru"; MessagesFile: "compiler:Languages\Russian.isl"
Name: "uk"; MessagesFile: "compiler:Languages\Ukrainian.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#SourceDir}\quest-sideloader.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Quest Sideloader"; Filename: "{app}\quest-sideloader.exe"
Name: "{autodesktop}\Quest Sideloader"; Filename: "{app}\quest-sideloader.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\quest-sideloader.exe"; Description: "{cm:LaunchProgram,Quest Sideloader}"; Flags: nowait postinstall skipifsilent
; The app runs a silent update with /relaunch=1 and has closed by then
Filename: "{app}\quest-sideloader.exe"; Flags: nowait runasoriginaluser; Check: Relaunch

[CustomMessages]
en.DeleteData=Also delete the settings and data of Quest Sideloader?%n%nThis removes the save backups, the logs and the signing keys of renamed copies; without its key a copy can't be updated. Games downloaded to the default folder are deleted too.
ru.DeleteData=Удалить также настройки и данные Quest Sideloader?%n%nБудут удалены бэкапы сохранений, журналы и ключи подписи копий; без своего ключа копию нельзя обновить. Игры, скачанные в папку по умолчанию, тоже удалятся.
uk.DeleteData=Видалити також налаштування й дані Quest Sideloader?%n%nБуде видалено резервні копії збережень, журнали та ключі підпису копій; без свого ключа копію не можна оновити. Ігри, завантажені в теку за замовчуванням, теж видаляться.

[Code]
function Relaunch: Boolean;
begin
  Result := ExpandConstant('{param:relaunch|0}') = '1';
end;

// The data is kept unless the user says otherwise
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if (CurUninstallStep = usPostUninstall) and not UninstallSilent then
    if MsgBox(CustomMessage('DeleteData'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
    begin
      DelTree(ExpandConstant('{userappdata}\quest-sideloader'), True, True, True);
      DelTree(ExpandConstant('{localappdata}\quest-sideloader'), True, True, True);
    end;
end;
