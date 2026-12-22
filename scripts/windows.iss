[Setup]
AppId=artificia1.RectoStudio
AppName=Recto Studio
AppVersion={#Version}
AppPublisher=Artificia
DefaultDirName={localappdata}\Programs\Recto Studio
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\Recto Studio.exe
OutputDir=..\release-artifacts
OutputBaseFilename=Recto-Studio-Windows-x64-Setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Files]
Source: "..\release-artifacts\portable\*"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\Recto Studio"; Filename: "{app}\Recto Studio.exe"
Name: "{userdesktop}\Recto Studio"; Filename: "{app}\Recto Studio.exe"

[Run]
Filename: "{app}\Recto Studio.exe"; Description: "Launch Recto Studio"; Flags: nowait postinstall skipifsilent
