; Papyrus Windows Per-User Installer (Inno Setup 7)
; Built via scripts/package_release.ps1 from the whitelisted target/release-staging directory.

#ifndef AppVersion
  #error AppVersion is required. Run scripts/package_release.ps1.
#endif
#ifndef StagingDir
  #define StagingDir "..\target\release-staging"
#endif
#ifndef OutputDir
  #define OutputDir "..\target\release-dist"
#endif
#ifndef BrandIcon
  #define BrandIcon "..\assets\brand\papyrus-glyph.ico"
#endif

#define AppName "Papyrus"
#define AppPublisher "Papyrus Contributors"
#define AppExeName "papyrus.exe"
#define AppAssocProgId "Papyrus.Markdown"

[Setup]
AppId={{9F4C2A6E-7B1D-4E8A-B3C5-2E6F8A1D4B7C}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={localappdata}\Programs\{#AppName}
DefaultGroupName={#AppName}
DisableDirPage=no
DisableProgramGroupPage=yes
DisableWelcomePage=no
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
WizardStyle=modern dynamic
Compression=lzma2/ultra64
SolidCompression=yes
CloseApplications=yes
RestartApplications=yes
ChangesAssociations=yes
SetupIconFile={#BrandIcon}
UninstallDisplayIcon={app}\{#AppExeName}
UninstallDisplayName={#AppName}
LicenseFile={#StagingDir}\LICENSE
OutputDir={#OutputDir}
OutputBaseFilename=Papyrus-Setup-{#AppVersion}-x64

[Languages]
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
chinesesimplified.TaskDesktop=创建桌面快捷方式
english.TaskDesktop=Create a desktop shortcut
chinesesimplified.TaskAssocMd=关联 .md 与 .markdown 文件（双击使用 Papyrus 打开）
english.TaskAssocMd=Associate .md and .markdown files with Papyrus
chinesesimplified.TaskNewMd=在资源管理器右键“新建”中添加 Markdown 文档
english.TaskNewMd=Add "Markdown Document" to Explorer right-click New menu
chinesesimplified.SafeModeName=Papyrus (安全模式)
english.SafeModeName=Papyrus (Safe Mode)
chinesesimplified.UninstallName=卸载 Papyrus
english.UninstallName=Uninstall Papyrus
chinesesimplified.LaunchAfter=安装完成后启动 Papyrus
english.LaunchAfter=Launch Papyrus after installation
chinesesimplified.MdDocType=Papyrus Markdown 文档
english.MdDocType=Papyrus Markdown Document
chinesesimplified.GroupShortcuts=快捷方式与文件关联
english.GroupShortcuts=Shortcuts and File Associations
chinesesimplified.UninstallDeleteDataPrompt=是否同时删除 Papyrus 的本地配置、缓存与日志（data 目录）？%n%n注：您保存在 documents 目录中的文档不会被删除。
english.UninstallDeleteDataPrompt=Also remove local Papyrus settings, cache, and logs (data folder)?%n%nNote: Your saved files in the documents folder will be preserved.

[Tasks]
Name: "desktopicon"; Description: "{cm:TaskDesktop}"; GroupDescription: "{cm:GroupShortcuts}"
Name: "associate_md"; Description: "{cm:TaskAssocMd}"; GroupDescription: "{cm:GroupShortcuts}"
Name: "context_new_md"; Description: "{cm:TaskNewMd}"; GroupDescription: "{cm:GroupShortcuts}"; Flags: unchecked

[Files]
; Strictly whitelisted payload from target/release-staging (never includes source or preview assets).
Source: "{#StagingDir}\papyrus.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StagingDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StagingDir}\THIRD_PARTY_NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StagingDir}\PRIVACY.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StagingDir}\assets\brand\papyrus-markdown.ico"; DestDir: "{app}\assets\brand"; Flags: ignoreversion

Source: "{#StagingDir}\assets\fonts\manifest.json"; DestDir: "{app}\assets\fonts"; Flags: ignoreversion
Source: "{#StagingDir}\assets\fonts\lxgw-wenkai\LXGWWenKai-Regular.ttf"; DestDir: "{app}\assets\fonts\lxgw-wenkai"; Flags: ignoreversion
Source: "{#StagingDir}\assets\fonts\lxgw-wenkai\OFL.txt"; DestDir: "{app}\assets\fonts\lxgw-wenkai"; Flags: ignoreversion
Source: "{#StagingDir}\assets\fonts\jetbrains-mono\JetBrainsMono-Regular.ttf"; DestDir: "{app}\assets\fonts\jetbrains-mono"; Flags: ignoreversion
Source: "{#StagingDir}\assets\fonts\jetbrains-mono\JetBrainsMono-Italic.ttf"; DestDir: "{app}\assets\fonts\jetbrains-mono"; Flags: ignoreversion
Source: "{#StagingDir}\assets\fonts\jetbrains-mono\JetBrainsMono-Bold.ttf"; DestDir: "{app}\assets\fonts\jetbrains-mono"; Flags: ignoreversion
Source: "{#StagingDir}\assets\fonts\jetbrains-mono\OFL.txt"; DestDir: "{app}\assets\fonts\jetbrains-mono"; Flags: ignoreversion
Source: "{#StagingDir}\themes\github\theme.json"; DestDir: "{app}\themes\github"; Flags: ignoreversion
Source: "{#StagingDir}\themes\papyrus-tex-fd\theme.json"; DestDir: "{app}\themes\papyrus-tex-fd"; Flags: ignoreversion
Source: "{#StagingDir}\themes\papyrus-tex-fl\theme.json"; DestDir: "{app}\themes\papyrus-tex-fl"; Flags: ignoreversion
Source: "{#StagingDir}\themes\papyrus-tex-nd\theme.json"; DestDir: "{app}\themes\papyrus-tex-nd"; Flags: ignoreversion
Source: "{#StagingDir}\themes\papyrus-tex-nl\theme.json"; DestDir: "{app}\themes\papyrus-tex-nl"; Flags: ignoreversion
Source: "{#StagingDir}\themes\Vellum\theme.json"; DestDir: "{app}\themes\Vellum"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#AppName}\{#AppName}"; Filename: "{app}\{#AppExeName}"
Name: "{autoprograms}\{#AppName}\{cm:SafeModeName}"; Filename: "{app}\{#AppExeName}"; Parameters: "--safe-mode"
Name: "{autoprograms}\{#AppName}\{cm:UninstallName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Registry]
; Register application for Explorer "Open with" (per-user, no UAC).
Root: HKCU; Subkey: "Software\Classes\Applications\{#AppExeName}\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExeName}"" ""%1"""; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\{#AppExeName}\SupportedTypes"; ValueType: string; ValueName: ".md"; ValueData: ""; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\{#AppExeName}\SupportedTypes"; ValueType: string; ValueName: ".markdown"; ValueData: ""; Flags: uninsdeletekey

; Register ProgID for .md / .markdown associations.
Root: HKCU; Subkey: "Software\Classes\{#AppAssocProgId}"; ValueType: string; ValueName: ""; ValueData: "{cm:MdDocType}"; Flags: uninsdeletekey; Tasks: associate_md
Root: HKCU; Subkey: "Software\Classes\{#AppAssocProgId}\DefaultIcon"; ValueType: string; ValueName: ""; ValueData: """{app}\assets\brand\papyrus-markdown.ico"",0"; Flags: uninsdeletekey; Tasks: associate_md
Root: HKCU; Subkey: "Software\Classes\{#AppAssocProgId}\shell\open\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#AppExeName}"" ""%1"""; Flags: uninsdeletekey; Tasks: associate_md

Root: HKCU; Subkey: "Software\Classes\.md"; ValueType: string; ValueName: ""; ValueData: "{#AppAssocProgId}"; Flags: uninsdeletevalue; Tasks: associate_md
Root: HKCU; Subkey: "Software\Classes\.md\OpenWithProgids"; ValueType: string; ValueName: "{#AppAssocProgId}"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate_md
Root: HKCU; Subkey: "Software\Classes\.markdown"; ValueType: string; ValueName: ""; ValueData: "{#AppAssocProgId}"; Flags: uninsdeletevalue; Tasks: associate_md
Root: HKCU; Subkey: "Software\Classes\.markdown\OpenWithProgids"; ValueType: string; ValueName: "{#AppAssocProgId}"; ValueData: ""; Flags: uninsdeletevalue; Tasks: associate_md

; Optional Explorer "New -> Markdown Document" shell entry.
Root: HKCU; Subkey: "Software\Classes\.md\ShellNew"; ValueType: string; ValueName: "NullFile"; ValueData: ""; Flags: uninsdeletekey; Tasks: context_new_md

[Run]
Filename: "{app}\{#AppExeName}"; Description: "{cm:LaunchAfter}"; Flags: nowait postinstall skipifsilent

[Code]
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  DataDir: string;
begin
  if (CurUninstallStep = usPostUninstall) and (not UninstallSilent) then
  begin
    DataDir := ExpandConstant('{app}\data');
    if DirExists(DataDir) then
    begin
      if MsgBox(ExpandConstant('{cm:UninstallDeleteDataPrompt}'), mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
      begin
        DelTree(DataDir, True, True, True);
        RemoveDir(ExpandConstant('{app}'));
      end;
    end;
  end;
end;
