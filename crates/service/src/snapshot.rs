//! Snapshots of drives, for files that other programs have open. Windows makes them (VSS), and only for administrators.
//!
//! One is made the first time a backup comes across such a file, and only of the drive it's on. It's gone when the backup
//! is. Its number is written down in the meantime, so that one that's left after a crash or a power cut is removed later.

use crate::lock;
use crate::notes::Notes;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A snapshot's number, and where its files are.
#[derive(Debug, Clone)]
struct Made {
    id: String,
    device: String,
}

/// The snapshots of one backup.
#[derive(Debug)]
pub struct Snapshots {
    /// By volume. A drive that can't be done isn't tried again for every file.
    made: Mutex<HashMap<PathBuf, Result<Made, String>>>,
    /// Where the numbers are written down.
    list: Notes,
}

impl Snapshots {
    pub fn new(folder: &Path) -> Snapshots {
        Snapshots { made: Mutex::default(), list: Notes::new(folder, "snapshots") }
    }

    /// How many there are right now.
    pub fn count(&self) -> usize {
        lock(&self.made).values().filter(|m| m.is_ok()).count()
    }
}

impl openlto_engine::Frozen for Snapshots {
    fn place(&self, path: &Path) -> Result<PathBuf, String> {
        let volume = system::volume(path)?;
        let rest = path.strip_prefix(&volume).map_err(|_| "OpenLTO can't tell which drive this file is on".to_string())?.to_path_buf();
        // Whoever comes second waits, and then uses the same one.
        let mut all = lock(&self.made);
        let made = all.entry(volume.clone()).or_insert_with(|| {
            let m = system::make(&volume)?;
            note(&self.list, |ids| ids.push(m.id.clone()));
            Ok(m)
        });
        let device = made.as_ref().map_err(String::clone)?.device.clone();
        // Joined as text: to Windows, only what's written exactly like this is a path.
        Ok(PathBuf::from(format!(r"{device}\{}", rest.display())))
    }
}

impl Drop for Snapshots {
    fn drop(&mut self) {
        let made: Vec<Made> = lock(&self.made).drain().filter_map(|(_, m)| m.ok()).collect();
        for m in made {
            if system::remove(&m.id).is_ok() {
                note(&self.list, |ids| ids.retain(|i| *i != m.id));
            }
        }
    }
}

/// Changes the list of snapshots that OpenLTO still has to remove.
fn note(list: &Notes, change: impl FnOnce(&mut Vec<String>)) {
    let mut ids = list.read();
    change(&mut ids);
    list.write(&ids);
}

/// Finds what a crash left behind, and gives back what removes it, which can take a while. Only the ones OpenLTO made: others,
/// such as Windows' restore points, aren't its business.
pub fn left_behind(folder: &Path) -> impl FnOnce() + Send + 'static {
    let list = Notes::new(folder, "snapshots");
    // Any program could have put a restore point in this one, for OpenLTO to delete.
    if let Some(old) = list.file() {
        let _ = std::fs::remove_file(old);
    }
    let left = list.read();
    move || {
        for id in left {
            if system::remove(&id).is_ok() {
                note(&list, |ids| ids.retain(|i| *i != id));
            }
        }
    }
}

#[cfg(not(windows))]
mod system {
    use super::Made;
    use std::path::{Path, PathBuf};

    pub fn volume(_: &Path) -> Result<PathBuf, String> {
        Err("OpenLTO only makes snapshots on Windows".into())
    }
    pub fn make(_: &Path) -> Result<Made, String> {
        Err("OpenLTO only makes snapshots on Windows".into())
    }
    pub fn remove(_: &str) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(windows)]
mod system {
    use super::Made;
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
    use std::path::{Path, PathBuf};
    use windows::core::{w, BSTR, HSTRING, PCWSTR};
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumePathNameW};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE};
    use windows::Win32::System::Variant::{VARIANT, VT_BSTR};
    use windows::Win32::System::Wmi::{IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator, WBEM_E_ACCESS_DENIED, WBEM_E_NOT_FOUND, WBEM_FLAG_RETURN_WBEM_COMPLETE};

    const WINNT: u32 = 10;
    const NO_SERVICE: u32 = 0;
    const REMOVABLE: u32 = 2;
    const FIXED: u32 = 3;

    /// The drive or mounted folder that a file is on, if it's in this computer.
    pub fn volume(path: &Path) -> Result<PathBuf, String> {
        let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut root = vec![0u16; name.len().max(300)];
        unsafe { GetVolumePathNameW(PCWSTR(name.as_ptr()), &mut root) }.map_err(|e| e.message())?;
        let kind = unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) };
        if kind != FIXED && kind != REMOVABLE {
            return Err("it's on a network drive, where Windows can't make a snapshot".into());
        }
        let end = root.iter().position(|c| *c == 0).unwrap_or(root.len());
        Ok(PathBuf::from(std::ffi::OsString::from_wide(&root[..end])))
    }

    const ONLY_ADMINISTRATORS: &str = "Windows only makes snapshots for administrators";

    /// Windows has no words for most errors of this kind.
    fn reason(e: windows::core::Error) -> String {
        match e.code().0 {
            c if c == WBEM_E_ACCESS_DENIED.0 || c == windows::Win32::Foundation::E_ACCESSDENIED.0 => ONLY_ADMINISTRATORS.into(),
            c if e.message().is_empty() => format!("Windows couldn't make a snapshot (error {c:#010x})"),
            _ => format!("Windows couldn't make a snapshot: {}", e.message().trim_end_matches('.')),
        }
    }

    /// Talks to Windows on a thread of its own, since that needs some setting up for each thread.
    fn ask<T: Send>(what: impl FnOnce(&IWbemServices) -> windows::core::Result<Result<T, String>> + Send) -> Result<T, String> {
        // Everything from Windows has to be gone before `CoUninitialize`, errors too: they can hold on to something of its.
        let work = || unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(reason)?;
            struct Done;
            impl Drop for Done {
                fn drop(&mut self) {
                    unsafe { CoUninitialize() };
                }
            }
            let _done = Done;
            connected(what).map_err(reason)?
        };
        std::thread::scope(|s| s.spawn(work).join()).map_err(|_| "asking Windows for a snapshot went wrong".to_string())?
    }

    fn connected<T>(what: impl FnOnce(&IWbemServices) -> windows::core::Result<Result<T, String>>) -> windows::core::Result<Result<T, String>> {
        unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
            let none = BSTR::new();
            let service = locator.ConnectServer(&BSTR::from(r"ROOT\CIMV2"), &none, &none, &none, 0, &none, None)?;
            CoSetProxyBlanket(&service, WINNT, NO_SERVICE, PCWSTR::null(), RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE, None, EOAC_NONE)?;
            what(&service)
        }
    }

    unsafe fn text(o: &IWbemClassObject, name: PCWSTR) -> windows::core::Result<String> {
        let mut v = VARIANT::default();
        unsafe { o.Get(name, 0, &mut v, None, None)? };
        unsafe {
            let v = &v.Anonymous.Anonymous;
            Ok(if v.vt == VT_BSTR { v.Anonymous.bstrVal.to_string() } else { String::new() })
        }
    }

    unsafe fn object(service: &IWbemServices, path: &str) -> windows::core::Result<IWbemClassObject> {
        let mut found = None;
        unsafe { service.GetObject(&BSTR::from(path), WBEM_FLAG_RETURN_WBEM_COMPLETE, None, Some(&mut found), None)? };
        found.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_POINTER))
    }

    pub fn make(volume: &Path) -> Result<Made, String> {
        if !openlto_bridge::is_administrator() {
            return Err(ONLY_ADMINISTRATORS.into());
        }
        // As people write it, such as D:\.
        let plain = volume.to_string_lossy().trim_start_matches(r"\\?\").to_string();
        ask(move |service| unsafe {
            let class = object(service, "Win32_ShadowCopy")?;
            let mut signature = None;
            class.GetMethod(w!("Create"), 0, &mut signature, &mut None)?;
            let Some(signature) = signature else { return Ok(Err("Windows can't make snapshots here".into())) };
            let input = signature.SpawnInstance(0)?;
            input.Put(w!("Volume"), 0, &VARIANT::from(BSTR::from(&plain)), 0)?;
            // Without asking other programs to get ready first: many of them don't answer, and a file is then as it would
            // be after a power cut, which databases are made for.
            input.Put(w!("Context"), 0, &VARIANT::from(BSTR::from("ClientAccessible")), 0)?;
            let mut output = None;
            service.ExecMethod(&BSTR::from("Win32_ShadowCopy"), &BSTR::from("Create"), WBEM_FLAG_RETURN_WBEM_COMPLETE, None, &input, Some(&mut output), None)?;
            let Some(output) = output else { return Ok(Err("Windows didn't confirm the snapshot".into())) };
            let mut v = VARIANT::default();
            output.Get(w!("ReturnValue"), 0, &mut v, None, None)?;
            let code = u32::try_from(&v).unwrap_or(u32::MAX);
            if code != 0 {
                return Ok(Err(match code {
                    1 => ONLY_ADMINISTRATORS.into(),
                    5 => "this kind of drive can't have snapshots".into(),
                    8 => "there are too many snapshots of this drive already".into(),
                    9 => "Windows is making another snapshot right now".into(),
                    n => format!("Windows couldn't make a snapshot (code {n})"),
                }));
            }
            let id = text(&output, w!("ShadowID"))?;
            let copy = object(service, &format!("Win32_ShadowCopy.ID='{id}'"))?;
            Ok(Ok(Made { device: text(&copy, w!("DeviceObject"))?, id }))
        })
    }

    pub fn remove(id: &str) -> Result<(), String> {
        // Nothing but a number may get in there.
        if !id.chars().all(|c| c.is_ascii_hexdigit() || "{}-".contains(c)) {
            return Ok(());
        }
        let path = HSTRING::from(format!("Win32_ShadowCopy.ID='{id}'"));
        ask(move |service| unsafe {
            match service.DeleteInstance(&BSTR::from_wide(&path), WBEM_FLAG_RETURN_WBEM_COMPLETE, None, None) {
                // Windows removed it by itself, or somebody did.
                Err(e) if e.code().0 == WBEM_E_NOT_FOUND.0 => Ok(Ok(())),
                r => r.map(Ok),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_written_down_until_they_are_gone() {
        let at = std::env::temp_dir().join(format!("openlto-snapshots-{}.txt", std::process::id()));
        let list = Notes::new(&std::env::temp_dir(), &format!("openlto-snapshots-{}", std::process::id()));
        note(&list, |ids| ids.push("{A}".into()));
        note(&list, |ids| ids.push("{B}".into()));
        note(&list, |ids| ids.retain(|i| i != "{A}"));
        assert_eq!(list.read(), ["{B}"]);
        assert_eq!(at.exists(), list.file().is_none(), "an administrator's are somewhere else");
        note(&list, |ids| ids.clear());
        assert!(!at.exists() && list.read().is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn which_drive_a_file_is_on() {
        let here = openlto_engine::paths::exact(&std::env::temp_dir()).unwrap();
        let v = system::volume(&here).unwrap();
        assert!(here.starts_with(&v) && v.to_string_lossy().ends_with('\\'), "{}", v.display());
    }
}
