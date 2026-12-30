#ifndef AppVersion
  #error AppVersion must be supplied by the release workflow
#endif

#ifndef AppArch
  #error AppArch must be supplied by the release workflow
#endif

#define AppName "Apple Music Rust"
#define AppExeName "apple-music-rust.exe"
#define RepoRoot GetEnv("GITHUB_WORKSPACE")
#if AppArch == "x64"
  #define AppAllowedArch "x64compatible"
#else
  #define AppAllowedArch "arm64"
#endif

[Setup]
AppId={{9CC85B97-8D20-42CB-B6C0-0D31B8E9D52F}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher=egokam
AppPublisherURL=https://github.com/egokam/Music
AppSupportURL=https://github.com/egokam/Music/issues
DefaultDirName={localappdata}\Programs\Apple Music Rust
DefaultGroupName=Apple Music Rust
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed={#AppAllowedArch}
ArchitecturesInstallIn64BitMode={#AppAllowedArch}
SetupIconFile={#RepoRoot}\crates\am-app\app-icon.ico
UninstallDisplayIcon={app}\{#AppExeName}
LicenseFile={#RepoRoot}\LICENSE
OutputDir=.
OutputBaseFilename=apple-music-rust-windows-{#AppArch}-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=yes
RestartApplications=no

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional shortcuts:"; Flags: unchecked

[Files]
Source: "{#RepoRoot}\dist\apple-music-rust-windows-{#AppArch}.exe"; DestDir: "{app}"; DestName: "{#AppExeName}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Apple Music Rust"; Filename: "{app}\{#AppExeName}"
Name: "{autodesktop}\Apple Music Rust"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExeName}"; Description: "Launch Apple Music Rust"; Flags: postinstall nowait skipifsilent
