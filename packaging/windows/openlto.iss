; The Windows setup, made with Inno Setup 6.7 by tools/build-windows.sh. It needs
;   /DVersion=1.3.14 "/DDay=Dec 29, 2026" /DProgram=openlto-window.exe /DLicenses=text file /DOut=folder for the setup file
; With /DTry=1 it makes another setup, under another name, that can be tried out next to an installed OpenLTO: tools/check-setup.sh.
;
; OpenLTO always goes to Program Files: the Task Scheduler starts it with administrator rights, so it has to be in a folder that no
; other program can write to. The names here are the same as in crates/app/src/setup.rs.
#ifdef Try
  #define Name "OpenLTO Try"
#else
  #define Name "OpenLTO"
#endif

[Setup]
AppId={#Name}
AppName={#Name}
AppVersion={#Version} (built {#Day})
AppVerName={#Name} {#Version} (built {#Day})
AppPublisher=russellmm
AppPublisherURL=https://github.com/russellmm/OpenLTO
AppSupportURL=https://github.com/russellmm/OpenLTO/issues
AppUpdatesURL=https://github.com/russellmm/OpenLTO/releases
AppCopyright=Copyright (C) 2026 russellmm. GNU General Public License, version 3.
VersionInfoVersion={#Version}
VersionInfoDescription={#Name} setup
DefaultDirName={autopf64}\{#Name}
DisableWelcomePage=no
DisableDirPage=yes
DisableProgramGroupPage=yes
UsePreviousAppDir=no
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
LicenseFile=..\..\LICENSE
SetupIconFile=..\..\crates\app\icons\icon.ico
UninstallDisplayIcon={app}\OpenLTO.exe
UninstallDisplayName={#Name}
WizardStyle=modern dynamic
WizardImageFile=wizard.png
WizardImageFileDynamicDark=wizard.png
WizardSmallImageFile=wizard-small.png
WizardSmallImageFileDynamicDark=wizard-small.png
; Never ends a running OpenLTO, which may be writing to a tape. It asks people to close it instead.
CloseApplications=no
#ifndef Try
AppMutex=com.openlto.app-sim
#endif
SetupMutex={#Name}-setup
OutputDir={#Out}
#ifdef Try
OutputBaseFilename=OpenLTO-Try-Setup
#else
OutputBaseFilename=OpenLTO-Setup
#endif
Compression=lzma2/max
SolidCompression=yes

[Messages]
WelcomeLabel2=This will install [name/ver] on your computer.
SetupAppRunningError=OpenLTO is running.%n%nClose it first. If its icon is in the notification area next to the clock, right-click the icon and choose Quit. Then click OK to continue, or Cancel to exit.
UninstallAppRunningError=OpenLTO is running.%n%nClose it first. If its icon is in the notification area next to the clock, right-click the icon and choose Quit. Then click OK to continue, or Cancel to exit.
ConfirmUninstall=Remove %1 from this computer?%n%nYour list of tapes and backups stays, and so does everything on your tapes.

[Tasks]
Name: desktopicon; Description: "{cm:CreateDesktopIcon}"; Flags: unchecked

[InstallDelete]
; What versions up to 1.3.13 could leave behind.
Type: files; Name: "{app}\OpenLTO-removed-*.exe"
Type: files; Name: "{app}\entry.xml"
Type: files; Name: "{app}\sign-in.xml"

[Files]
Source: "{#Program}"; DestDir: "{app}"; DestName: "OpenLTO.exe"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "License.txt"; Flags: ignoreversion
Source: "{#Licenses}"; DestDir: "{app}"; DestName: "Licenses of the libraries.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\{#Name}"; Filename: "{app}\OpenLTO.exe"; Comment: "Back up to tape and restore from it"
Name: "{autodesktop}\{#Name}"; Filename: "{app}\OpenLTO.exe"; Comment: "Back up to tape and restore from it"; Tasks: desktopicon

[Registry]
; What OpenLTO notes there while it runs, to clean up after a crash. Only taken away with OpenLTO.
Root: HKLM64; Subkey: "SOFTWARE\{#Name}"; Flags: dontcreatekey uninsdeletekey

[Run]
; Without setup's own administrator rights, as if it was opened from the Start menu.
Filename: "{app}\OpenLTO.exe"; Description: "{cm:LaunchProgram,{#Name}}"; Flags: nowait postinstall skipifsilent runasoriginaluser

[UninstallDelete]
; Setup only takes away a folder that it made, and this one may have been there.
Type: dirifempty; Name: "{app}"

[Code]
const
  Listed = 'SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{#Name}';
  AtSignIn = 'Software\Microsoft\Windows\CurrentVersion\Run';

function InXml(const S: String): String;
begin
  Result := S;
  StringChangeEx(Result, '&', '&amp;', True);
  StringChangeEx(Result, '<', '&lt;', True);
  StringChangeEx(Result, '>', '&gt;', True);
end;

function TaskScheduler: Variant;
begin
  Result := CreateOleObject('Schedule.Service');
  Result.Connect;
end;

// The entry that starts OpenLTO with administrator rights, when this person opens it and never by itself. Only the word
// --quietly is ever passed in $(Arg0), by OpenLTO at sign-in. Priority 4 is the usual one: the Task Scheduler's own choice slows
// down everything that reads or writes files. Unassigned means none: Windows takes an empty password for one, and refuses it.
procedure MakeEntry;
var
  Service: Variant;
  User: String;
begin
  Service := TaskScheduler;
  User := Service.ConnectedDomain + '\' + Service.ConnectedUser;
  Service.GetFolder('\').RegisterTask('{#Name}',
    '<?xml version="1.0"?>' +
    '<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">' +
    '<RegistrationInfo><Author>{#Name}</Author><Description>Starts {#Name} with the administrator rights a tape drive needs, when you open it.</Description></RegistrationInfo>' +
    '<Principals><Principal id="Author"><UserId>' + InXml(User) + '</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>' +
    '<Settings><MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>' +
    '<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><AllowHardTerminate>false</AllowHardTerminate>' +
    '<ExecutionTimeLimit>PT0S</ExecutionTimeLimit><Priority>4</Priority></Settings>' +
    '<Actions Context="Author"><Exec><Command>' + InXml(ExpandConstant('{app}\OpenLTO.exe')) + '</Command><Arguments>--started $(Arg0)</Arguments></Exec></Actions>' +
    '</Task>', 6, Unassigned, Unassigned, 3, Unassigned);
end;

procedure DeleteEntry(const Name: String);
begin
  try
    TaskScheduler.GetFolder('\').DeleteTask(Name, 0);
  except
    // It isn't there, which is how it should be.
  end;
end;

// Every Windows 11 has it, and so does Windows 10 with its updates.
function HasWebView2: Boolean;
var
  V: String;
begin
  Result :=
    (RegQueryStringValue(HKLM32, 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', V) and (V <> '') and (V <> '0.0.0.0')) or
    (RegQueryStringValue(HKCU, 'Software\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', V) and (V <> '') and (V <> '0.0.0.0'));
end;

procedure CurStepChanged(Step: TSetupStep);
var
  Code: Integer;
begin
  if Step <> ssPostInstall then Exit;
  // Versions up to 1.3.13 put these there themselves.
  RegDeleteKeyIncludingSubkeys(HKLM64, Listed);
  DeleteEntry('{#Name} at sign-in');
  try
    MakeEntry;
  except
    Log('The entry in the Task Scheduler: ' + GetExceptionMessage);
    SuppressibleMsgBox('OpenLTO is installed, but Windows will ask for permission each time you open it.', mbInformation, MB_OK, IDOK);
  end;
  if not HasWebView2 and (SuppressibleMsgBox('OpenLTO also needs Microsoft Edge WebView2, which isn''t on this computer.' + #13#10#13#10 + 'Open Microsoft''s download page now?', mbConfirmation, MB_YESNO, IDNO) = IDYES) then
    ShellExecAsOriginalUser('open', 'https://developer.microsoft.com/microsoft-edge/webview2/', '', '', SW_SHOWNORMAL, ewNoWait, Code);
end;

procedure CurUninstallStepChanged(Step: TUninstallStep);
begin
  if Step <> usUninstall then Exit;
  DeleteEntry('{#Name}');
  // OpenLTO puts this there when it should start at sign-in.
  RegDeleteValue(HKCU, AtSignIn, '{#Name}');
#ifndef Try
  // The name its messages come under.
  RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\AppUserModelId\OpenLTO.App');
#endif
end;
