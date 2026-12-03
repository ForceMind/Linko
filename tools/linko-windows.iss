[Setup]
AppId={#ApplicationId}
AppName=Linko
AppVersion={#BuildVersion}
VersionInfoVersion={#NumericVersion}
AppPublisher=Linko
DefaultDirName={localappdata}\Programs\Linko
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
DisableProgramGroupPage=yes
LicenseFile={#PayloadRoot}\LICENSE
UninstallDisplayIcon={app}\Linko.exe
RestartApplications=no
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Files]
Source: "{#PayloadRoot}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{userprograms}\Linko"; Filename: "{app}\Linko.exe"; WorkingDir: "{app}"
