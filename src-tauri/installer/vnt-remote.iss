#ifndef AppVersion
  #error AppVersion must be provided by scripts/package-inno.mjs
#endif

#define StageDir "..\..\target\release\bundle\inno\stage"

[Setup]
AppId={{A6B4429F-2A44-4A68-9712-0FB45D0C7C7E}
AppName=VNT Remote
AppVersion={#AppVersion}
AppPublisher=vnt-dev
DefaultDirName={code:GetDefaultInstallDir}
DefaultGroupName=VNT Remote
DisableProgramGroupPage=yes
#if Defined(UpdateInstaller)
  PrivilegesRequired=lowest
  PrivilegesRequiredOverridesAllowed=commandline
  UsePreviousPrivileges=no
  DisableStartupPrompt=yes
#else
PrivilegesRequired=admin
#endif
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
RestartApplications=no
SetupIconFile=..\icons\icon.ico
UninstallDisplayIcon={app}\vnt-remote.exe
OutputDir=..\..\target\release\bundle\inno
#if Defined(UpdateInstaller)
  OutputBaseFilename=vnt-remote-{#AppVersion}-windows-x64-update
#else
  OutputBaseFilename=vnt-remote-{#AppVersion}-windows-x64-setup
#endif
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
VersionInfoCompany=vnt-dev
VersionInfoDescription=VNT Remote
VersionInfoProductName=VNT Remote

[Tasks]
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "附加快捷方式："; Flags: unchecked

[Files]
Source: "{#StageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\VNT Remote"; Filename: "{app}\vnt-remote.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\VNT Remote"; Filename: "{app}\vnt-remote.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Registry]
Root: HKLM64; Subkey: "Software\VNT Remote"; ValueName: "InstallDir"; ValueType: string; ValueData: "{app}"; Flags: uninsdeletevalue
Root: HKLM64; Subkey: "Software\VNT Remote"; Flags: uninsdeletekey

[Run]
#if Defined(UpdateInstaller)
Filename: "{app}\vnt-remote.exe"; Flags: nowait runasoriginaluser; Check: ShouldRestartAfterUpdate
#else
Filename: "{app}\vnt-remote.exe"; Description: "启动 VNT Remote"; Flags: nowait postinstall skipifsilent runasoriginaluser
#endif

[Code]
const
  LegacyNsisUninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\vnt-remote';
  InstallDirectoryKey = 'Software\VNT Remote';

function Unquote(const Value: String): String;
begin
  Result := Trim(Value);
  if (Length(Result) >= 2) and (Result[1] = '"') and (Result[Length(Result)] = '"') then
    Result := Copy(Result, 2, Length(Result) - 2);
end;

function NormalizePath(const Value: String): String;
begin
  Result := ExpandFileName(Unquote(Value));
  if (Length(Result) > 3) and (Result[Length(Result)] = '\') then
    Delete(Result, Length(Result), 1);
end;

function IsWithinDirectory(const Path, Root: String): Boolean;
var
  NormalizedPath, NormalizedRoot: String;
begin
  NormalizedPath := AddBackslash(NormalizePath(Path));
  NormalizedRoot := AddBackslash(NormalizePath(Root));
  Result := CompareText(Copy(NormalizedPath, 1, Length(NormalizedRoot)), NormalizedRoot) = 0;
end;

function GetLegacyNsisInstallDir: String;
var
  Value: String;
begin
  Result := '';
  if RegQueryStringValue(HKLM64, LegacyNsisUninstallKey, 'InstallLocation', Value) then
    Result := NormalizePath(Value);
end;

function GetDefaultInstallDir(Param: String): String;
var
  Value: String;
begin
  if RegQueryStringValue(HKLM64, InstallDirectoryKey, 'InstallDir', Value) then
    Result := NormalizePath(Value)
  else if RegQueryStringValue(HKLM64, LegacyNsisUninstallKey, 'InstallLocation', Value) then
    Result := NormalizePath(Value)
  else
    Result := ExpandConstant('{autopf}\vnt-remote');
end;

function HasCommandLineParam(const Name: String): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do begin
    if CompareText(ParamStr(I), Name) = 0 then begin
      Result := True;
      Exit;
    end;
  end;
end;

#if Defined(UpdateInstaller)
function InitializeSetup: Boolean;
var
  Parameters: String;
  ResultCode: Integer;
begin
  Result := IsAdminInstallMode and WizardSilent;
  if Result then
    Exit;

  { Existing Tauri clients send NSIS switches. Start Inno's silent install
    from this unelevated process so the install elevates only once. }
  Parameters := '/ALLUSERS /VERYSILENT /SUPPRESSMSGBOXES /NORESTART';
  if HasCommandLineParam('/UPDATE') then
    Parameters := Parameters + ' /UPDATE';
  if HasCommandLineParam('/R') then
    Parameters := Parameters + ' /R';
  if not Exec(ExpandConstant('{srcexe}'), Parameters, '', SW_HIDE, ewWaitUntilTerminated, ResultCode) then
    MsgBox('无法启动 VNT Remote 更新：' + SysErrorMessage(ResultCode), mbError, MB_OK)
  else if ResultCode <> 0 then
    MsgBox('VNT Remote 更新未完成。退出码：' + IntToStr(ResultCode), mbError, MB_OK);
end;
#endif

function ShouldRestartAfterUpdate: Boolean;
begin
  Result := HasCommandLineParam('/R');
end;

function IsInProgramFiles: Boolean;
begin
  Result := IsWithinDirectory(ExpandConstant('{app}'), ExpandConstant('{autopf}')) or
    IsWithinDirectory(ExpandConstant('{app}'), ExpandConstant('{autopf32}'));
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  LegacyInstallDir, ServicePath: String;
  ResultCode: Integer;
begin
  Result := '';
  LegacyInstallDir := GetLegacyNsisInstallDir;
  if (LegacyInstallDir <> '') and
    (CompareText(LegacyInstallDir, NormalizePath(ExpandConstant('{app}'))) <> 0) then begin
    Result := '检测到旧版安装位于：' + LegacyInstallDir + #13#10 +
      '请使用该目录完成升级，或先卸载旧版后再安装。';
    Exit;
  end;

  if not IsInProgramFiles and not HasCommandLineParam('/UPDATE') then begin
    if WizardSilent then begin
      Result := '静默安装只能使用 Program Files 中的目录。';
      Exit;
    end;
    if MsgBox(
      '您选择的安装目录为：' + #13#10 + ExpandConstant('{app}') + #13#10 + #13#10 +
      '该目录不在系统 Program Files 中。VNT Remote 被控服务以 SYSTEM 权限运行；如果其他普通用户或程序可以修改安装目录或其父目录，就可能替换服务程序并获得系统权限。' + #13#10 + #13#10 +
      '建议使用 Program Files，或由管理员保护自定义目录及其父目录。安装器不会修改自定义目录的访问权限。' + #13#10 + #13#10 +
      '您是否理解并接受此风险，仍要继续安装？', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) <> IDYES then begin
      Result := '已取消安装。';
      Exit;
    end;
  end;

  ServicePath := ExpandConstant('{app}\vnt-service.exe');
  if FileExists(ServicePath) then begin
    if not Exec(ServicePath, '--prepare-upgrade', '', SW_HIDE, ewWaitUntilTerminated, ResultCode) or
      (ResultCode <> 0) then
      Result := '无法停止并保存 VNT Remote 被控服务状态。请关闭相关进程后重试安装。';
  end;
end;

procedure RemoveLegacyNsisRegistration;
var
  UninstallerPath: String;
begin
  if not RegKeyExists(HKLM64, LegacyNsisUninstallKey) then
    Exit;
  UninstallerPath := ExpandConstant('{app}\uninstall.exe');
  if FileExists(UninstallerPath) and not DeleteFile(UninstallerPath) then
    RaiseException('无法移除旧版卸载程序：' + UninstallerPath);
  if not RegDeleteKeyIncludingSubkeys(HKLM64, LegacyNsisUninstallKey) then
    RaiseException('无法移除旧版 VNT Remote 卸载登记。');
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ResultCode: Integer;
  ServicePath: String;
begin
  if CurStep = ssPostInstall then begin
    ServicePath := ExpandConstant('{app}\vnt-service.exe');
    if not Exec(ServicePath, '--install', '', SW_HIDE, ewWaitUntilTerminated, ResultCode) or
      (ResultCode <> 0) then begin
      MsgBox('Windows 被控服务安装失败。请检查安装目录是否可由 SYSTEM 账户访问，并检查日志：' +
        ExpandConstant('{app}\logs\vnt-installer.log') + '。应用当前只能作为主控。',
        mbError, MB_OK);
      Abort;
    end;
    RemoveLegacyNsisRegistration;
  end;
end;

function InitializeUninstall: Boolean;
var
  ResultCode: Integer;
  ServicePath: String;
begin
  Result := True;
  ServicePath := ExpandConstant('{app}\vnt-service.exe');
  if FileExists(ServicePath) and
    (not Exec(ServicePath, '--uninstall', '', SW_HIDE, ewWaitUntilTerminated, ResultCode) or
      (ResultCode <> 0)) then begin
    MsgBox('无法删除 VNT Remote 被控服务，已停止卸载。请确认管理员权限后重试。',
      mbError, MB_OK);
    Result := False;
  end;
end;
