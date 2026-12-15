; Inno Setup script. Built by .github/workflows/release.yml:
;   iscc /DAppVersion=0.2.0 installer\netbond.iss
; Expects ..\stage to hold netbond-gui.exe, netbond.exe, wintun.dll and the licence files.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{B4E6F1A2-6D0C-4E0B-9C57-2F1A7C3D9E10}
AppName=netbond
AppVersion={#AppVersion}
AppVerName=netbond {#AppVersion}
AppPublisher=nooblk-98
AppPublisherURL=https://github.com/nooblk-98/netbond
AppSupportURL=https://github.com/nooblk-98/netbond/issues
DefaultDirName={autopf}\netbond
DefaultGroupName=netbond
DisableProgramGroupPage=yes
; The tunnel adapter and routes need administrator rights anyway.
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir=..\out
OutputBaseFilename=netbond-setup
SetupIconFile=netbond.ico
UninstallDisplayIcon={app}\netbond.ico
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked

[Files]
Source: "..\stage\netbond-gui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\stage\netbond.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\stage\wintun.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\stage\wintun-LICENSE.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\stage\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "netbond.ico"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\netbond"; Filename: "{app}\netbond-gui.exe"; IconFilename: "{app}\netbond.ico"
Name: "{autodesktop}\netbond"; Filename: "{app}\netbond-gui.exe"; IconFilename: "{app}\netbond.ico"; Tasks: desktopicon

[Run]
Filename: "{app}\netbond-gui.exe"; Description: "Start netbond"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
; Settings, including the key, live here.
Type: filesandordirs; Name: "{userappdata}\netbond"
