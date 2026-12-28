; Script generated for FoxLoader Inno Setup 7
#define MyAppName "FoxLoader"
#define MyAppVersion "1.3.0"
#define MyAppPublisher "Ermiya Heidari (erm-iya)"
#define MyAppURL "https://github.com/erm-iya/FoxLoader"
#define MyAppExeName "ErmiyaDesktop.exe"

[Setup]
AppId={{C8E19B1A-7F12-4C67-9BE1-D84EF101375B}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}/issues
AppUpdatesURL={#MyAppURL}/releases
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
AllowNoIcons=yes
OutputDir=ReleaseBundle
OutputBaseFilename=FoxLoader_Setup_v1.3.0
SetupIconFile=windows\Assets\AppIcon.ico
UninstallDisplayIcon={app}\Assets\AppIcon.ico
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: checkedonce
Name: "runatstartup"; Description: "Launch FoxLoader automatically on Windows startup"; GroupDescription: "Startup Options:"; Flags: checkedonce

[Files]
Source: "ReleaseOutput\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\Assets\AppIcon.ico"; AppUserModelID: "FoxLoader.App"
Name: "{group}\{cm:UninstallProgram,{#MyAppName}}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; IconFilename: "{app}\Assets\AppIcon.ico"; AppUserModelID: "FoxLoader.App"; Tasks: desktopicon

[Registry]
; Run at Windows Startup
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "{#MyAppName}"; ValueData: """{app}\{#MyAppExeName}"""; Flags: uninsdeletevalue; Tasks: runatstartup

; Native Messaging Registration for Chrome, Edge, Brave
Root: HKCU; Subkey: "Software\Google\Chrome\NativeMessagingHosts\com.ermiya.downloadmanager"; ValueType: string; ValueData: "{app}\native_host_manifest.json"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Microsoft\Edge\NativeMessagingHosts\com.ermiya.downloadmanager"; ValueType: string; ValueData: "{app}\native_host_manifest.json"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\BraveSoftware\Brave-Browser\NativeMessagingHosts\com.ermiya.downloadmanager"; ValueType: string; ValueData: "{app}\native_host_manifest.json"; Flags: uninsdeletekey

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent
