; wintop installer (Inno Setup 7, 64-bit setup). Built by scripts\package.ps1 from the package folder:
;   ISCC /DAppVersion=1.4.6 /DPayload=<dist\wintop-1.4.6-windows-x64> installer\wintop.iss
;
; The wizard copies nothing into Program Files on its own: it extracts the exe, the modules and the
; portable terminal to a temporary folder and runs `wintop.exe --install`, the same hardened path as
; always (folder owned by Administrators with a protected ACL, no-UAC scheduled task, Start menu
; shortcut and the "Installed apps" entry, whose uninstall is `--uninstall`).
; It also installs PawnIO (official release download, SHA-256 checked) and offers RTSS.

#ifndef AppVersion
  #error Defina AppVersion (/DAppVersion=x.y.z)
#endif
#ifndef Payload
  #error Defina Payload (/DPayload=<pasta do pacote>)
#endif

; PawnIO pinned to one version: the hash is checked before its installer runs.
#define PawnIOVersion "2.2.0"
#define PawnIOUrl "https://github.com/namazso/PawnIO.Setup/releases/download/" + PawnIOVersion + "/PawnIO_setup.exe"
#define PawnIOSha256 "1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032"
#define RtssUrl "https://www.guru3d.com/download/rtss-rivatuner-statistics-server-download/"

[Setup]
AppId={{A23D9621-3052-4E2C-893E-0FB5326E0F0B}
AppName=wintop
AppVersion={#AppVersion}
AppVerName=wintop {#AppVersion}
AppPublisher=Guilherme da Luz Weber
AppPublisherURL=https://github.com/Guilherme-Weber/wintop
AppSupportURL=https://github.com/Guilherme-Weber/wintop/issues
VersionInfoVersion={#AppVersion}
VersionInfoDescription=wintop setup
; The folder is wintop's fixed one (C:\Program Files\wintop), created by --install.
CreateAppDir=no
DisableProgramGroupPage=yes
; Uninstall is wintop's own (entry written by --install).
Uninstallable=no
PrivilegesRequired=admin
; Native x64 setup (Inno Setup 7): wintop is x64 only. It also makes the next two lines the default.
SetupArchitecture=x64
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir=..\dist
OutputBaseFilename=wintop-{#AppVersion}-setup
SetupIconFile=..\assets\wintop.ico
WizardStyle=modern
Compression=lzma2/max
SolidCompression=yes
CloseApplications=no
ShowLanguageDialog=auto

[Languages]
Name: "en"; MessagesFile: "compiler:Default.isl"
Name: "ptbr"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"

[CustomMessages]
en.TaskPawnIO=Install PawnIO {#PawnIOVersion} (CPU temperature and power; official release, downloaded now)
ptbr.TaskPawnIO=Instalar o PawnIO {#PawnIOVersion} (temperatura e potência da CPU; release oficial, baixado agora)
en.TaskRtss=Open the RivaTuner Statistics Server download page (identifies the game: API, resolution, GPU time)
ptbr.TaskRtss=Abrir a página de download do RivaTuner Statistics Server (identifica o jogo: API, resolução, tempo de GPU)
en.GroupDeps=Optional components:
ptbr.GroupDeps=Componentes opcionais:
en.Installing=Installing wintop...
ptbr.Installing=Instalando o wintop...
en.InstallingPawnIO=Installing PawnIO...
ptbr.InstallingPawnIO=Instalando o PawnIO...
en.InstallFailed=wintop could not be installed:%n%n%1
ptbr.InstallFailed=Não foi possível instalar o wintop:%n%n%1
en.PawnIOFailed=PawnIO setup ended with code %1. wintop works without it, but without CPU temperature and power; install it later with: winget install namazso.PawnIO
ptbr.PawnIOFailed=O instalador do PawnIO terminou com o código %1. O wintop funciona sem ele, mas sem temperatura e potência da CPU; instale depois com: winget install namazso.PawnIO
en.RunWintop=Open wintop
ptbr.RunWintop=Abrir o wintop

[Tasks]
Name: "pawnio"; Description: "{cm:TaskPawnIO}"; GroupDescription: "{cm:GroupDeps}"; Check: not PawnIOInstalled
Name: "rtss"; Description: "{cm:TaskRtss}"; GroupDescription: "{cm:GroupDeps}"; Flags: unchecked; Check: not RtssInstalled

[Files]
Source: "{#Payload}\wintop.exe"; DestDir: "{tmp}\wintop"; Flags: ignoreversion deleteafterinstall
Source: "{#Payload}\modules\*"; DestDir: "{tmp}\wintop\modules"; Flags: ignoreversion recursesubdirs deleteafterinstall
Source: "{#Payload}\terminal\*"; DestDir: "{tmp}\wintop\terminal"; Flags: ignoreversion recursesubdirs deleteafterinstall

[Run]
Filename: "{#RtssUrl}"; Flags: shellexec nowait runasoriginaluser; Tasks: rtss
; Through the scheduled task, like the Start menu shortcut: the final page's checkbox runs as the
; original user (not elevated), and the exe itself would fail with error 740 (requireAdministrator).
Filename: "{sys}\schtasks.exe"; Parameters: "/run /tn ""wintop"""; Description: "{cm:RunWintop}"; Flags: postinstall nowait skipifsilent runhidden; Check: WintopInstalled

[Code]
var
  DownloadPage: TDownloadWizardPage;
  InstallOk: Boolean;

function PawnIOInstalled: Boolean;
begin
  Result := RegKeyExists(HKLM64, 'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO');
end;

function RtssInstalled: Boolean;
begin
  Result := RegKeyExists(HKLM32, 'SOFTWARE\Unwinder\RTSS');
end;

function WintopInstalled: Boolean;
begin
  Result := InstallOk and FileExists(ExpandConstant('{commonpf64}\wintop\wintop.exe'));
end;

procedure InitializeWizard;
begin
  DownloadPage := CreateDownloadPage(SetupMessage(msgWizardPreparing), SetupMessage(msgPreparingDesc), nil);
end;

{ PawnIO is downloaded before installing (hash checked); a failure here returns to the wizard. }
function NextButtonClick(CurPageID: Integer): Boolean;
begin
  Result := True;
  if (CurPageID = wpReady) and WizardIsTaskSelected('pawnio') then
  begin
    DownloadPage.Clear;
    DownloadPage.Add('{#PawnIOUrl}', 'PawnIO_setup.exe', '{#PawnIOSha256}');
    DownloadPage.Show;
    try
      try
        DownloadPage.Download;
      except
        if DownloadPage.AbortedByUser then
          Log('PawnIO: download canceled')
        else
          SuppressibleMsgBox(AddPeriod(GetExceptionMessage), mbCriticalError, MB_OK, IDOK);
        Result := False;
      end;
    finally
      DownloadPage.Hide;
    end;
  end;
end;

{ Output of --install (stdout and stderr), to show the cause if it fails. }
function ReadLog(const Path: String): String;
var
  Lines: TArrayOfString;
  I: Integer;
begin
  Result := '';
  if LoadStringsFromFile(Path, Lines) then
    for I := 0 to GetArrayLength(Lines) - 1 do
      Result := Result + Lines[I] + #13#10;
end;

procedure RunInstall;
var
  Exe, LogFile: String;
  Code: Integer;
begin
  WizardForm.StatusLabel.Caption := CustomMessage('Installing');
  Exe := ExpandConstant('{tmp}\wintop\wintop.exe');
  LogFile := ExpandConstant('{tmp}\wintop-install.log');
  if not Exec(ExpandConstant('{cmd}'), '/d /c ""' + Exe + '" --install > "' + LogFile + '" 2>&1"',
    ExpandConstant('{tmp}\wintop'), SW_HIDE, ewWaitUntilTerminated, Code) then
    Code := -1;
  Log('wintop --install: ' + IntToStr(Code) + #13#10 + ReadLog(LogFile));
  InstallOk := Code = 0;
  if not InstallOk then
    SuppressibleMsgBox(FmtMessage(CustomMessage('InstallFailed'), [ReadLog(LogFile)]),
      mbCriticalError, MB_OK, IDOK);
end;

procedure RunPawnIO;
var
  Code: Integer;
begin
  WizardForm.StatusLabel.Caption := CustomMessage('InstallingPawnIO');
  if not Exec(ExpandConstant('{tmp}\PawnIO_setup.exe'), '-install -silent', '', SW_SHOW,
    ewWaitUntilTerminated, Code) then
    Code := -1;
  Log('PawnIO setup: ' + IntToStr(Code));
  if (Code <> 0) and not PawnIOInstalled then
    SuppressibleMsgBox(FmtMessage(CustomMessage('PawnIOFailed'), [IntToStr(Code)]),
      mbError, MB_OK, IDOK);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    { PawnIO first: the wintop opened at the end already finds the driver. }
    if WizardIsTaskSelected('pawnio') then
      RunPawnIO;
    RunInstall;
  end;
end;
