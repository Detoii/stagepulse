; StagePulse — Inno Setup 6 Installer Script
; Builds a per-user (no UAC required by default) or per-machine installer
; containing stagepulse.exe, the optional 32-bit RBR plugin DLL, and license notices.

#ifndef MyAppVersion
  #define MyAppVersion "0.1.0"
#endif

#ifndef RepoRoot
  #define RepoRoot "..\.."
#endif

#ifndef OutDir
  #define OutDir "..\..\dist\windows"
#endif

#define MyAppName "StagePulse"
#define MyAppPublisher "Detoi"
#define MyAppURL "https://github.com/Detoii/StagePulse"
#define MyAppExeName "stagepulse.exe"

[Setup]
AppId={{8D6B4F3E-4F2A-4D78-9E2D-9C6D24B2E1A7}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppVerName={#MyAppName} {#MyAppVersion}
AppPublisher={#MyAppPublisher}
AppPublisherURL={#MyAppURL}
AppSupportURL={#MyAppURL}/issues
AppUpdatesURL={#MyAppURL}/releases
DefaultDirName={autopf}\{#MyAppName}
DefaultGroupName={#MyAppName}
AllowNoIcons=yes
LicenseFile={#RepoRoot}\LICENSE
OutputDir={#OutDir}
OutputBaseFilename=StagePulse-{#MyAppVersion}-windows-x86_64-setup
SetupIconFile={#RepoRoot}\packaging\stagepulse.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#RepoRoot}\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\plugins\rbr-stagepulse\dist\StagePulse Plugin.dll"; DestDir: "{app}\rbr-plugin"; Flags: ignoreversion
Source: "{#RepoRoot}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\target\windows\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\NOTICE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#RepoRoot}\packaging\windows\README.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"
Name: "{group}\Quick Start (README)"; Filename: "{app}\README.txt"
Name: "{group}\{cm:UninstallProgram,{#MyAppName}}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,{#StringChange(MyAppName, '&', '&&')}}"; Flags: nowait postinstall skipifsilent

[Code]
var
  RbrDirPage: TWizardPage;
  RbrDirEdit: TNewPathEdit;

procedure BrowseRbrDirClick(Sender: TObject);
var
  Dir: string;
begin
  Dir := Trim(RbrDirEdit.Text);
  if BrowseForFolder('Select your Richard Burns Rally folder:', Dir, False) then
    RbrDirEdit.Text := Dir;
end;

procedure InitializeWizard;
var
  SubCaptionLabel: TNewStaticText;
  PromptLabel: TNewStaticText;
  BrowseButton: TNewButton;
  ButtonWidth: Integer;
  TopY: Integer;
begin
  RbrDirPage := CreateCustomPage(
    wpSelectTasks,
    'Optional: Install RBR FFB Bridge Plugin',
    'Select your Richard Burns Rally folder to copy StagePulse Plugin.dll into its Plugins\ directory.'
  );

  SubCaptionLabel := TNewStaticText.Create(RbrDirPage);
  SubCaptionLabel.Parent := RbrDirPage.Surface;
  SubCaptionLabel.Left := 0;
  SubCaptionLabel.Top := 0;
  SubCaptionLabel.Width := RbrDirPage.SurfaceWidth;
  SubCaptionLabel.Height := ScaleY(14);
  SubCaptionLabel.AutoSize := False;
  SubCaptionLabel.WordWrap := True;
  SubCaptionLabel.Caption :=
    'Leave this blank to skip. Pure NGP UDP telemetry works without the plugin, ' +
    'and you can copy rbr-plugin\StagePulse Plugin.dll manually at any time. ' +
    'RBR should be closed during installation.';
  SubCaptionLabel.AdjustHeight;
  TopY := SubCaptionLabel.Top + SubCaptionLabel.Height + ScaleY(16);

  PromptLabel := TNewStaticText.Create(RbrDirPage);
  PromptLabel.Parent := RbrDirPage.Surface;
  PromptLabel.Left := 0;
  PromptLabel.Top := TopY;
  PromptLabel.Width := RbrDirPage.SurfaceWidth;
  PromptLabel.Height := ScaleY(14);
  PromptLabel.AutoSize := False;
  PromptLabel.WordWrap := True;
  PromptLabel.Caption := 'Richard Burns Rally folder (optional):';
  PromptLabel.AdjustHeight;
  TopY := PromptLabel.Top + PromptLabel.Height + ScaleY(8);

  ButtonWidth := WizardForm.DirBrowseButton.Width;

  RbrDirEdit := TNewPathEdit.Create(RbrDirPage);
  RbrDirEdit.Parent := RbrDirPage.Surface;
  RbrDirEdit.Left := 0;
  RbrDirEdit.Top := TopY;
  RbrDirEdit.Width := RbrDirPage.SurfaceWidth - ButtonWidth - ScaleX(10);
  RbrDirEdit.Text := '';
  PromptLabel.FocusControl := RbrDirEdit;

  BrowseButton := TNewButton.Create(RbrDirPage);
  BrowseButton.Parent := RbrDirPage.Surface;
  BrowseButton.Left := RbrDirPage.SurfaceWidth - ButtonWidth;
  BrowseButton.Top := RbrDirEdit.Top - 1;
  BrowseButton.Width := ButtonWidth;
  BrowseButton.Height := WizardForm.DirBrowseButton.Height;
  BrowseButton.Caption := WizardForm.DirBrowseButton.Caption;
  BrowseButton.OnClick := @BrowseRbrDirClick;
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := (PageID = RbrDirPage.ID) and WizardSilent;
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  RbrDir: string;
begin
  Result := True;
  if CurPageID = RbrDirPage.ID then
  begin
    RbrDir := Trim(RbrDirEdit.Text);
    if (RbrDir <> '') and (not DirExists(RbrDir)) then
    begin
      MsgBox('The selected Richard Burns Rally folder does not exist. Choose an existing RBR folder or leave the field blank to skip.', mbError, MB_OK);
      Result := False;
    end;
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  RbrDir: string;
  PluginsDir: string;
  SrcDll: string;
  DstDll: string;
begin
  if CurStep = ssPostInstall then
  begin
    RbrDir := Trim(RbrDirEdit.Text);
    if RbrDir <> '' then
    begin
      PluginsDir := AddBackslash(RbrDir) + 'Plugins';
      ForceDirectories(PluginsDir);
      SrcDll := ExpandConstant('{app}\rbr-plugin\StagePulse Plugin.dll');
      DstDll := AddBackslash(PluginsDir) + 'StagePulse Plugin.dll';
      if not CopyFile(SrcDll, DstDll, False) then
      begin
        SuppressibleMsgBox(
          'StagePulse was installed, but copying StagePulse Plugin.dll to "' + DstDll + '" failed. ' +
          'Close RBR and copy it manually from "' + SrcDll + '".',
          mbInformation,
          MB_OK,
          IDOK
        );
      end;
    end;
  end;
end;
