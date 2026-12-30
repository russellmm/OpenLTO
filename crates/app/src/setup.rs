//! Getting administrator rights on Windows without asking for them each time, and starting when somebody signs in.
//!
//! Windows only lets administrators send commands to a tape drive. The installer (`packaging/windows/openlto.iss`) makes one
//! entry in the Task Scheduler that starts OpenLTO with those rights. It's approved once, during setup. Started from its
//! installed place, OpenLTO runs that entry and leaves; started from anywhere else, it asks Windows, which asks the person.
//!
//! The entry only ever starts the program in Program Files, which nothing without administrator rights can replace.
//!
//! OpenLTO never makes or changes such an entry itself. Up to 1.3.13 it did, at every start, and Microsoft Defender took a
//! program that renews its own start with administrator rights for malware. Starting at sign-in is a line in Windows' usual
//! list for that now, which also shows up in the Task Manager.

use openlto_service::admin::is_administrator;
use std::error::Error;
use std::path::{Path, PathBuf};
use windows::core::{w, BSTR, GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::Registry::{RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ};
use windows::Win32::System::TaskScheduler::{ITaskService, TaskScheduler};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, SHGetKnownFolderPath, ShellExecuteW, KF_FLAG_DEFAULT};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

type Done<T = ()> = Result<T, Box<dyn Error>>;

/// Its folder in Program Files, its entry in the Task Scheduler and its line in the list of what starts at sign-in, as in the
/// installer. Another name is only for trying out the installer next to the installed OpenLTO.
const NAME: &str = match option_env!("OPENLTO_NAME") {
    Some(name) => name,
    None => "OpenLTO",
};
/// What this person's Windows starts when they sign in.
const AT_SIGN_IN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
/// Started at sign-in. Whether it then shows its window is a setting.
const QUIETLY: &str = "--quietly";

/// What to do before there's a window.
#[derive(Debug)]
pub enum Next {
    /// Open the window.
    Open,
    /// Another OpenLTO goes on.
    Leave,
}

pub fn begin() -> Next {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x == a);
    let Ok(me) = std::env::current_exe() else { return Next::Open };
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
    let quietly = has(QUIETLY);
    if me == place() && start_entry(quietly) {
        return Next::Leave;
    }
    // Nobody is asked for anything just because they signed in. Without rights, everything but the tape drive still works.
    if !quietly && raise(&me, "--started") { Next::Leave } else { Next::Open }
}

/// Where OpenLTO is installed. From Windows itself, because any program can change the variables that others start with.
fn place() -> PathBuf {
    let ask = || unsafe {
        let text = SHGetKnownFolderPath(&FOLDERID_ProgramFiles as *const GUID, KF_FLAG_DEFAULT, None).ok()?;
        let path = text.to_string().ok();
        CoTaskMemFree(Some(text.0.cast()));
        path
    };
    ask().map_or_else(|| r"C:\Program Files".into(), PathBuf::from).join(NAME).join("OpenLTO.exe")
}

/// Starts this program again with administrator rights, if the person agrees.
fn raise(me: &Path, arg: &str) -> bool {
    let r = unsafe { ShellExecuteW(None, w!("runas"), &HSTRING::from(me), &HSTRING::from(arg), None, SW_SHOWNORMAL) };
    r.0 as usize > 32
}

/// Has the Task Scheduler start OpenLTO with its rights. In a thread of its own, because the window needs this one set up in
/// another way.
fn start_entry(quietly: bool) -> bool {
    let run = move || unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let ran = (|| {
            let none = VARIANT::default();
            let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
            service.Connect(&none, &none, &none, &none)?;
            let entry = service.GetFolder(&BSTR::from("\\"))?.GetTask(&BSTR::from(NAME))?;
            entry.Run(&if quietly { VARIANT::from(QUIETLY) } else { none }).map(drop)
        })();
        CoUninitialize();
        ran
    };
    std::thread::spawn(move || run().is_ok()).join().unwrap_or(false)
}

/// Has Windows start OpenLTO whenever this person signs in, or not anymore.
pub fn at_sign_in(on: bool) -> Result<(), String> {
    let place = place();
    if std::env::current_exe().ok().as_ref() != Some(&place) {
        // The line belongs to the installed one.
        return if on { Err("Only the installed OpenLTO can start with Windows. Run its setup first.".into()) } else { Ok(()) };
    }
    let line = format!("\"{}\" {QUIETLY}", place.display());
    list(NAME, on.then_some(&line)).map_err(|e| format!("OpenLTO couldn't change what starts when you sign in: {e}"))
}

/// Puts a line in the list of what starts when this person signs in, or takes it away. If it's as it should be, nothing is
/// written.
fn list(name: &str, line: Option<&str>) -> Done {
    let name = HSTRING::from(name);
    if listed(&name).as_deref() == line {
        return Ok(());
    }
    let Some(line) = line else {
        let gone = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, AT_SIGN_IN, &name) };
        return if gone == ERROR_FILE_NOT_FOUND { Ok(()) } else { Ok(gone.ok()?) };
    };
    let text: Vec<u16> = line.encode_utf16().chain([0]).collect();
    Ok(unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, AT_SIGN_IN, &name, REG_SZ.0, Some(text.as_ptr().cast()), (text.len() * 2) as u32) }.ok()?)
}

/// What Windows starts at sign-in for OpenLTO, for trying out the installer.
#[allow(dead_code)]
pub fn at_sign_in_now() -> Option<String> {
    listed(&HSTRING::from(NAME))
}

/// The line under this name. One that's too long for OpenLTO's isn't it.
fn listed(name: &HSTRING) -> Option<String> {
    let mut text = [0u16; 1024];
    let mut size = size_of_val(&text) as u32;
    unsafe { RegGetValueW(HKEY_CURRENT_USER, AT_SIGN_IN, name, RRF_RT_REG_SZ, None, Some(text.as_mut_ptr().cast()), Some(&mut size)) }.ok().ok()?;
    Some(String::from_utf16_lossy(&text[..(size as usize / 2).saturating_sub(1)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_knows_its_folders() {
        // Whatever the variables say.
        assert!(place().ends_with(r"OpenLTO\OpenLTO.exe") && place().parent().unwrap().parent().unwrap().is_dir(), "{}", place().display());
    }

    #[test]
    fn a_line_for_signing_in() {
        // Under a name of its own, and what it would start isn't there.
        let name = format!("OpenLTO test {}", std::process::id());
        let there = || listed(&HSTRING::from(&name));
        assert_eq!(there(), None);
        list(&name, None).unwrap();
        for line in [r#""C:\Nothing here\OpenLTO.exe" --quietly"#, r#""C:\Nothing at all\Ä\OpenLTO.exe" --quietly"#] {
            list(&name, Some(line)).unwrap();
            assert_eq!(there().as_deref(), Some(line));
        }
        list(&name, None).unwrap();
        assert_eq!(there(), None);
    }

    #[test]
    fn another_copy_leaves_the_line_alone() {
        assert!(at_sign_in(true).is_err());
        at_sign_in(false).unwrap();
    }
}
