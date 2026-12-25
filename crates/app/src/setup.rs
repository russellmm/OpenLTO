//! Getting administrator rights on Windows, and installing OpenLTO so that it doesn't have to ask for them each time.
//!
//! Windows only lets administrators send commands to a tape drive. Setup makes one entry in the Task Scheduler that starts
//! OpenLTO with those rights. It's approved once, during setup. Started from its installed place, OpenLTO runs that entry
//! and leaves; started from anywhere else, it asks Windows, which asks the person.
//!
//! The entry only ever starts the program in Program Files, which nothing without administrator rights can replace.

use openlto_service::admin::is_administrator;
use std::error::Error;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use windows::core::{w, Interface as _, GUID, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
use windows::Win32::System::Com::{CoTaskMemFree, CoCreateInstance, CoInitializeEx, IPersistFile, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Registry::{RegDeleteTreeW, RegSetKeyValueW, HKEY_LOCAL_MACHINE, REG_DWORD, REG_SZ};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::Shell::{FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_System, IShellLinkW, SHGetKnownFolderPath, ShellExecuteW, ShellLink, KF_FLAG_DEFAULT};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDOK, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_OKCANCEL, MESSAGEBOX_STYLE, SW_SHOWNORMAL};

type Done<T = ()> = Result<T, Box<dyn Error>>;

/// The entry in the Task Scheduler.
const TASK: &str = "OpenLTO";
/// The one that starts it when this person signs in to Windows, if they want that.
const AT_SIGN_IN: &str = "OpenLTO at sign-in";
/// What still has to be cleaned up after a crash.
const NOTES: PCWSTR = w!(r"SOFTWARE\OpenLTO");
const LISTED: PCWSTR = w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\OpenLTO");

/// What to do before there's a window.
pub enum Next {
    /// Open the window.
    Open,
    /// Everything is done, or another OpenLTO goes on.
    Leave,
}

pub fn begin() -> Next {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    let Ok(me) = std::env::current_exe() else { return Next::Open };
    if has("--uninstall") {
        return finish(uninstall(&me));
    }
    if has("--install") || is_setup(&me) {
        return finish(install(&me));
    }
    if is_administrator() {
        // Any program can set these for the next one that starts. The first kind would let it look into this window and use
        // its rights, and the second is for trying things out.
        for (name, _) in std::env::vars_os() {
            let upper = name.to_string_lossy().to_uppercase();
            if upper.starts_with("WEBVIEW2_") || upper.starts_with("OPENLTO_") {
                std::env::remove_var(name);
            }
        }
        return Next::Open;
    }
    // Trying things out doesn't need the drive, and what was started with rights but didn't get them won't get them now.
    if std::env::var_os("OPENLTO_PLAIN").is_some() || has("--started") {
        return Next::Open;
    }
    // Without rights, everything but the tape drive still works.
    if me == place() && start_entry() || raise(&me, "--started") { Next::Leave } else { Next::Open }
}

fn finish(r: Done) -> Next {
    if let Err(e) = r {
        say(&format!("That didn't work: {e}"), MB_OK | MB_ICONERROR);
    }
    Next::Leave
}

/// Setup is this same program under another name.
fn is_setup(me: &Path) -> bool {
    me.file_stem().is_some_and(|n| n.to_string_lossy().to_lowercase().contains("setup"))
}

/// One of Windows' own folders. From Windows itself, because any program can change the variables that others start with.
fn folder(id: &GUID, usual: &str) -> PathBuf {
    let ask = || unsafe {
        let text = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let path = text.to_string().ok();
        CoTaskMemFree(Some(text.0.cast()));
        path
    };
    ask().map_or_else(|| usual.into(), PathBuf::from)
}

/// Where OpenLTO is installed.
fn place() -> PathBuf {
    folder(&FOLDERID_ProgramFiles, r"C:\Program Files").join(r"OpenLTO\OpenLTO.exe")
}

fn shortcut() -> PathBuf {
    folder(&FOLDERID_ProgramData, r"C:\ProgramData").join(r"Microsoft\Windows\Start Menu\Programs\OpenLTO.lnk")
}

fn say(text: &str, style: MESSAGEBOX_STYLE) -> bool {
    unsafe { MessageBoxW(None, &HSTRING::from(text), w!("OpenLTO"), style) == IDOK }
}

/// Starts this program again with administrator rights, if the person agrees.
fn raise(me: &Path, arg: &str) -> bool {
    let r = unsafe { ShellExecuteW(None, w!("runas"), &HSTRING::from(me), &HSTRING::from(arg), None, SW_SHOWNORMAL) };
    r.0 as usize > 32
}

/// The Task Scheduler's own command, without its black window.
fn schtasks(args: &[&OsStr]) -> Done<bool> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let program = folder(&FOLDERID_System, r"C:\Windows\System32").join("schtasks.exe");
    Ok(Command::new(program).args(args).creation_flags(CREATE_NO_WINDOW).output()?.status.success())
}

fn start_entry() -> bool {
    schtasks(&["/run".as_ref(), "/tn".as_ref(), TASK.as_ref()]).unwrap_or(false)
}

/// `file` is where it's written for a moment. Whoever could change it there would decide what runs with administrator rights.
fn make_entry(name: &str, xml: &str, file: &Path) -> Done {
    // The Task Scheduler wants UTF-16.
    let bytes: Vec<u8> = [0xFEFF].into_iter().chain(xml.encode_utf16()).flat_map(u16::to_le_bytes).collect();
    std::fs::write(file, bytes)?;
    let made = schtasks(&["/create".as_ref(), "/f".as_ref(), "/tn".as_ref(), name.as_ref(), "/xml".as_ref(), file.as_os_str()]);
    let _ = std::fs::remove_file(file);
    if made? { Ok(()) } else { Err("Windows didn't accept the entry that starts OpenLTO.".into()) }
}

/// `rights` is `HighestAvailable` or `LeastPrivilege`. Priority 4 is the usual one: the Task Scheduler's own choice slows
/// down everything that reads or writes files.
fn entry(user: &str, program: &Path, rights: &str) -> String {
    let safe = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>Starts OpenLTO with the administrator rights a tape drive needs.</Description></RegistrationInfo>
  <Principals><Principal id="Author"><UserId>{}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>{rights}</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>Parallel</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>false</AllowHardTerminate>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{}</Command><Arguments>--started</Arguments></Exec></Actions>
</Task>
"#,
        safe(user),
        safe(&program.display().to_string())
    )
}

/// The account this runs under, in Windows' own notation.
fn account() -> Done<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let mut user = [0u64; 32];
        let mut size = 0;
        let got = GetTokenInformation(token, TokenUser, Some(user.as_mut_ptr().cast()), size_of_val(&user) as u32, &mut size);
        let _ = CloseHandle(token);
        got?;
        let mut text = PWSTR::null();
        ConvertSidToStringSidW((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text)?;
        let sid = text.to_string();
        LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(sid?)
    }
}

/// Half a minute after signing in, when Windows is done with the most important things.
fn sign_in_entry(user: &str, program: &Path) -> String {
    let trigger = format!("<Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId><Delay>PT30S</Delay></LogonTrigger></Triggers>\n  <Principals>");
    entry(user, program, "HighestAvailable").replacen("<Principals>", &trigger, 1).replace("--started<", "--started --quietly<")
}

/// Has Windows start OpenLTO, without its window, whenever this person signs in, or not anymore.
pub fn at_sign_in(on: bool) -> Result<(), String> {
    let change = || -> Done {
        if !on {
            // If it isn't there, that's how it should be.
            schtasks(&["/delete".as_ref(), "/f".as_ref(), "/tn".as_ref(), AT_SIGN_IN.as_ref()])?;
            return Ok(());
        }
        let (user, program) = (account()?, place());
        make_entry(AT_SIGN_IN, &sign_in_entry(&user, &program), &program.with_file_name("sign-in.xml"))
    };
    if on && std::env::current_exe().ok() != Some(place()) {
        return Err("Only the installed OpenLTO can start with Windows. Run its setup first.".into());
    }
    if !is_administrator() {
        return Err("OpenLTO doesn't have administrator rights right now. Close it, and open it from the Start menu.".into());
    }
    change().map_err(|e| e.to_string())
}

fn make_shortcut(at: &Path, program: &Path) -> Done {
    unsafe {
        // It may have been set up already, which is fine.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(&HSTRING::from(program))?;
        link.SetDescription(w!("Back up to tape and restore from it"))?;
        link.cast::<IPersistFile>()?.Save(&HSTRING::from(at), true)?;
    }
    Ok(())
}

/// Puts OpenLTO in Windows' list of installed apps, so it can be removed there.
fn list_it(program: &Path, bytes: u64) -> Done {
    let text = |name: PCWSTR, value: String| unsafe {
        let v: Vec<u16> = OsStr::new(&value).encode_wide().chain([0]).collect();
        RegSetKeyValueW(HKEY_LOCAL_MACHINE, LISTED, name, REG_SZ.0, Some(v.as_ptr().cast()), (v.len() * 2) as u32).ok()
    };
    let number = |name: PCWSTR, value: u32| unsafe { RegSetKeyValueW(HKEY_LOCAL_MACHINE, LISTED, name, REG_DWORD.0, Some((&raw const value).cast()), 4).ok() };
    text(w!("DisplayName"), "OpenLTO".into())?;
    text(w!("DisplayVersion"), env!("CARGO_PKG_VERSION").into())?;
    text(w!("DisplayIcon"), program.display().to_string())?;
    text(w!("InstallLocation"), program.parent().unwrap_or(program).display().to_string())?;
    text(w!("UninstallString"), format!("\"{}\" --uninstall", program.display()))?;
    number(w!("EstimatedSize"), (bytes / 1024) as u32)?;
    number(w!("NoModify"), 1)?;
    number(w!("NoRepair"), 1)?;
    Ok(())
}

/// Whether the installed program is running. Windows doesn't let a running program be written to.
fn in_use(program: &Path) -> bool {
    program.exists() && std::fs::OpenOptions::new().write(true).open(program).is_err()
}

fn install(me: &Path) -> Done {
    let to = place();
    if !is_administrator() {
        let text = "Install OpenLTO on this computer?\n\nWindows asks for permission once, now. After that, OpenLTO opens from the Start menu without asking.";
        if say(text, MB_OKCANCEL | MB_ICONQUESTION) {
            raise(me, "--install");
        }
        return Ok(());
    }
    if in_use(&to) {
        return Err("OpenLTO is running. Close it, and if there's an OpenLTO icon next to the clock, right-click it and choose Quit. Then run setup again.".into());
    }
    let home = to.parent().ok_or("There's no place for it.")?;
    std::fs::create_dir_all(home)?;
    let bytes = std::fs::copy(me, &to)?;
    make_entry(TASK, &entry(&account()?, &to, "HighestAvailable"), &home.join("entry.xml"))?;
    make_shortcut(&shortcut(), &to)?;
    list_it(&to, bytes)?;
    if say("OpenLTO is installed. You'll find it in the Start menu.\n\nOpen it now?", MB_OKCANCEL | MB_ICONINFORMATION) && !start_entry() {
        return Err("OpenLTO is installed, but it didn't open. Try it from the Start menu.".into());
    }
    Ok(())
}

fn uninstall(me: &Path) -> Done {
    if !is_administrator() {
        if say("Remove OpenLTO from this computer?\n\nYour list of tapes and backups stays, and so does everything on your tapes.", MB_OKCANCEL | MB_ICONQUESTION) {
            raise(me, "--uninstall");
        }
        return Ok(());
    }
    let program = place();
    let _ = schtasks(&["/delete".as_ref(), "/f".as_ref(), "/tn".as_ref(), TASK.as_ref()]);
    let _ = schtasks(&["/delete".as_ref(), "/f".as_ref(), "/tn".as_ref(), AT_SIGN_IN.as_ref()]);
    let _ = std::fs::remove_file(shortcut());
    let _ = unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, LISTED) };
    let _ = unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, NOTES) };
    let Some(home) = program.parent() else { return Err("There's no place for it.".into()) };
    // A running program can't be deleted, but it can get another name. Windows deletes it at the next restart, with all rights
    // there are. So it stays in this folder: in one that any program can change, something else could take its place.
    let mut later = vec![];
    if std::fs::remove_file(&program).is_err() && program.exists() {
        let aside = home.join(format!("OpenLTO-removed-{}.exe", std::process::id()));
        later.push(if std::fs::rename(&program, &aside).is_ok() { aside } else { program.clone() });
    }
    // Only if nothing else is in it, now or after the restart.
    if std::fs::remove_dir(home).is_err() && !later.is_empty() {
        later.push(home.into());
    }
    for at in later {
        let _ = unsafe { MoveFileExW(&HSTRING::from(at.as_path()), None, MOVEFILE_DELAY_UNTIL_REBOOT) };
    }
    say("OpenLTO is removed.", MB_OK | MB_ICONINFORMATION);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_is_told_by_its_name() {
        assert!(is_setup(Path::new(r"C:\Downloads\OpenLTO-Setup (1).exe")));
        assert!(!is_setup(&place()));
        assert!(!is_setup(Path::new(r"F:\OpenLTO\target\release\openlto-window.exe")));
    }

    #[test]
    fn windows_knows_its_folders() {
        // Whatever the variables say.
        assert!(place().ends_with(r"OpenLTO\OpenLTO.exe") && place().parent().unwrap().parent().unwrap().is_dir(), "{}", place().display());
        assert!(shortcut().parent().unwrap().is_dir(), "{}", shortcut().display());
        assert!(folder(&FOLDERID_System, "").join("schtasks.exe").is_file());
    }

    #[test]
    fn a_shortcut_can_be_made() {
        let at = std::env::temp_dir().join(format!("openlto-{}.lnk", std::process::id()));
        make_shortcut(&at, &std::env::current_exe().unwrap()).unwrap();
        assert!(std::fs::metadata(&at).unwrap().len() > 100);
        std::fs::remove_file(at).unwrap();
    }

    /// Makes an entry of its own without extra rights, runs it and deletes it. Changes the Task Scheduler for a moment, so
    /// it only runs when asked for.
    #[test]
    #[ignore]
    fn windows_accepts_the_entry() {
        let name = format!("OpenLTO test {}", std::process::id());
        let xml = entry(&account().unwrap(), &folder(&FOLDERID_System, r"C:\Windows\System32").join("where.exe"), "LeastPrivilege");
        make_entry(&name, &xml, &std::env::temp_dir().join("openlto-entry.xml")).unwrap();
        let ran = schtasks(&["/run".as_ref(), "/tn".as_ref(), name.as_ref()]).unwrap();
        let gone = schtasks(&["/delete".as_ref(), "/f".as_ref(), "/tn".as_ref(), name.as_ref()]).unwrap();
        assert!(ran && gone);
    }

    /// Makes an entry of its own and deletes it, as administrator:
    ///   cargo test -p openlto-app -- --ignored signing_in
    #[test]
    #[ignore = "changes the Task Scheduler for a moment, and needs administrator rights"]
    fn signing_in() {
        let name = "OpenLTO sign-in test";
        let xml = sign_in_entry(&account().unwrap(), &place());
        let made = make_entry(name, &xml, &std::env::temp_dir().join(format!("openlto-test-{}.xml", std::process::id())));
        let shown = Command::new("schtasks").args(["/query", "/xml", "/tn", name]).output().unwrap();
        let _ = schtasks(&["/delete".as_ref(), "/f".as_ref(), "/tn".as_ref(), name.as_ref()]);
        if let Some(to) = std::env::var_os("OPENLTO_SAY") {
            std::fs::write(to, format!("{made:?}\n{}", String::from_utf8_lossy(&shown.stdout))).unwrap();
        }
        made.unwrap();
        let shown = String::from_utf8_lossy(&shown.stdout).replace('\0', "");
        assert!(shown.contains("<LogonTrigger>") && shown.contains("--started --quietly") && shown.contains("HighestAvailable"), "{shown}");
    }
}
