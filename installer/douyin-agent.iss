; 抖音记忆助手 · 离线安装包（Inno Setup 6）
; 由 scripts/build_installer.py 准备好 build\bundle 后调用 ISCC 编译，不要直接编译。
; 本文件必须保存为带 BOM 的 UTF-8，否则中文会乱码。

#ifndef BundleDir
  #error 请用 uv run python scripts/build_installer.py 生成安装包
#endif
#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef OutputDir
  #define OutputDir "..\dist"
#endif
#ifndef Compression
  #define Compression "lzma2/max"
#endif

#define AppName "抖音记忆助手"
#define Launcher "{app}\python\pythonw.exe"
; -E -s：忽略 PYTHONHOME / PYTHONPATH 等环境变量和用户自己装的包，免得被电脑上别的 Python 干扰
; Inno 参数值里的双引号写成两个；用预处理器的单引号字符串原样保留，展开后是 "-E -s ""{app}\launcher.pyw"""
#define LauncherArgs '"-E -s ""{app}\launcher.pyw"""'

[Setup]
; AppId 决定「升级」还是「另装一份」，以后不要改
AppId={{32254366-BB4C-428E-933B-43BECEFDDAF7}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
; 装到当前用户目录（%LOCALAPPDATA%\Programs\DouyinAgent）：不需要管理员权限，聊天数据就在安装目录的 data 里
PrivilegesRequired=lowest
DefaultDirName={autopf}\DouyinAgent
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
AllowNoIcons=yes
OutputDir={#OutputDir}
OutputBaseFilename=DouyinAgent-Setup-{#AppVersion}
SetupIconFile={#BundleDir}\app.ico
UninstallDisplayIcon={app}\app.ico
UninstallDisplayName={#AppName}
Compression={#Compression}
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
; 安装新版本时如果程序还开着，提示关闭（也会先用 core.launcher stop 结束它）
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "chs"; MessagesFile: "ChineseSimplified.isl"

[Tasks]
Name: "desktopicon"; Description: "在桌面创建快捷方式"; GroupDescription: "快捷方式："

[InstallDelete]
; 升级时先删掉旧版本的程序和依赖，免得残留旧文件；data\ 里的聊天数据不动
Type: filesandordirs; Name: "{app}\python"
Type: filesandordirs; Name: "{app}\core"
Type: filesandordirs; Name: "{app}\views"
Type: filesandordirs; Name: "{app}\prompts"
Type: filesandordirs; Name: "{app}\models"

[Files]
Source: "{#BundleDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\{#AppName}"; Filename: "{#Launcher}"; Parameters: {#LauncherArgs}; WorkingDir: "{app}"; IconFilename: "{app}\app.ico"
Name: "{group}\卸载{#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{#Launcher}"; Parameters: {#LauncherArgs}; WorkingDir: "{app}"; IconFilename: "{app}\app.ico"; Tasks: desktopicon

[Run]
Filename: "{#Launcher}"; Parameters: {#LauncherArgs}; WorkingDir: "{app}"; Description: "现在打开{#AppName}"; Flags: postinstall nowait skipifsilent

[UninstallRun]
; 卸载前结束正在运行的界面和后台任务，否则文件删不掉
Filename: "{app}\python\python.exe"; Parameters: "-E -s -m core.launcher stop"; WorkingDir: "{app}"; Flags: runhidden waituntilterminated; RunOnceId: "StopApp"

[UninstallDelete]
; 运行时生成的缓存；data\ 由下面的 [Code] 询问后再决定
Type: filesandordirs; Name: "{app}\python"
Type: filesandordirs; Name: "{app}\core"
Type: filesandordirs; Name: "{app}\views"
Type: filesandordirs; Name: "{app}\prompts"
Type: filesandordirs; Name: "{app}\models"
Type: filesandordirs; Name: "{app}\scripts"
Type: filesandordirs; Name: "{app}\__pycache__"

[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  { 升级：先结束旧版本正在运行的界面 }
  if FileExists(ExpandConstant('{app}\python\python.exe')) then
    Exec(ExpandConstant('{app}\python\python.exe'), '-E -s -m core.launcher stop', ExpandConstant('{app}'),
         SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Result := '';
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if (CurUninstallStep = usPostUninstall) and DirExists(ExpandConstant('{app}\data')) then
  begin
    if SuppressibleMsgBox('要同时删除聊天记录、知识库、API Key 和抖音登录信息吗？' + #13#10 + #13#10 +
         '选「否」会保留在 ' + ExpandConstant('{app}\data') + '，以后重新安装可以接着用。',
         mbConfirmation, MB_YESNO or MB_DEFBUTTON2, IDNO) = IDYES then
    begin
      { 只删 data，不删整个安装目录：用户可能装在了放着别的东西的文件夹里 }
      DelTree(ExpandConstant('{app}\data'), True, True, True);
      RemoveDir(ExpandConstant('{app}'));
    end;
  end;
end;
