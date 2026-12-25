//! The helper on Windows: a named pipe that only this Windows user can open, and only from this computer.

use crate::wire::{answer, Drives, End, Remote};
use openlto_scsi::{Cards, Device, Error, Found, Result};
use std::fs::File;
use std::io;
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::FromRawHandle as _;
use std::ptr::null_mut;
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::Duration;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::Authorization::*;
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION};
use windows_sys::Win32::System::Pipes::*;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

const PIPE: &str = r"\\.\pipe\OpenLTO.drive";
const BUFFER: u32 = 1 << 20;
/// Reading and writing, and nothing else: whoever talks to the helper can't open a pipe of the same name to play the helper,
/// and can't change who may use it.
const TALK: u32 = 0x0012_019B;

/// Only one conversation at a time may have the drive.
static DRIVE: Mutex<()> = Mutex::new(());
static WINDING: AtomicBool = AtomicBool::new(false);

struct Real;

impl Drives for Real {
    type Link = Device;
    fn list(&self) -> Result<Vec<Found>> {
        openlto_scsi::discover()
    }
    fn open(&self, path: &str) -> Result<Device> {
        crate::open_directly(path)
    }
    fn cards(&self) -> Result<Cards> {
        // Holding on to the drive meanwhile, so that nobody starts winding a tape in the middle of it.
        let free = DRIVE.try_lock();
        openlto_scsi::card_temperatures(!matches!(free, Err(TryLockError::WouldBlock)))
    }
}

/// Whoever had the drive may just be on the way out, so this waits a moment for it.
fn alone() -> Option<MutexGuard<'static, ()>> {
    for _ in 0..20 {
        match DRIVE.try_lock() {
            Ok(g) => return Some(g),
            Err(TryLockError::Poisoned(g)) => return Some(g.into_inner()),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
    None
}

/// Runs the helper until somebody asks it to quit. `say` gets a line for each thing worth seeing.
pub fn serve(allowed: Vec<String>, say: fn(&str)) -> io::Error {
    let mut first = true;
    loop {
        let mut pipe = match listen(PIPE, first) {
            Ok(p) => p,
            // Too many conversations for a moment, or somebody left before saying anything.
            Err(e) if !first && matches!(e.raw_os_error().map(|n| n as u32), Some(ERROR_PIPE_BUSY | ERROR_BROKEN_PIPE | ERROR_NO_DATA)) => {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            Err(e) => return e,
        };
        first = false;
        let allowed = allowed.clone();
        std::thread::spawn(move || match answer(&mut pipe, &Real, &allowed, &WINDING, alone) {
            Ok(End::Left) => {}
            Ok(End::Quit) => {
                // Whoever asked should still hear the answer.
                let _ = pipe.sync_all();
                // Never leave in the middle of somebody's work.
                drop(DRIVE.lock());
                std::process::exit(0);
            }
            Err(e) => say(&format!("Ended a conversation: {e}")),
        });
    }
}

/// Asks the helper to end, once the drive is free. Says whether there was one.
pub fn quit() -> Result<bool> {
    match connect()? {
        Some(mut r) => r.quit().map(|()| true),
        None => Ok(false),
    }
}

/// The helper, if it's open.
pub fn connect() -> Result<Option<Remote<File>>> {
    connect_to(PIPE)
}

fn connect_to(name: &str) -> Result<Option<Remote<File>>> {
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    for _ in 0..50 {
        // The other side learns who this is, and can't act in this user's name.
        match File::options().access_mode(TALK).security_qos_flags(SECURITY_IDENTIFICATION).open(name) {
            Ok(f) => return Remote::new(f).map(Some),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            // Between two conversations there may be no free pipe for a moment.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => unsafe {
                WaitNamedPipeW(wide.as_ptr(), 100);
            },
            Err(e) => return Err(Error::Io(e)),
        }
    }
    Err(Error::Unsupported("OpenLTO's drive helper doesn't answer".into()))
}

/// Waits for somebody to connect.
fn listen(name: &str, first: bool) -> io::Result<File> {
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let access = Access::this_user()?;
    let attributes = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: access.0, bInheritHandle: 0 };
    let open = PIPE_ACCESS_DUPLEX | if first { FILE_FLAG_FIRST_PIPE_INSTANCE } else { 0 };
    let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    unsafe {
        let h = CreateNamedPipeW(name.as_ptr(), open, mode, 16, BUFFER, BUFFER, 0, &attributes);
        if h == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let file = File::from_raw_handle(h);
        if ConnectNamedPipe(h, null_mut()) == 0 && !matches!(GetLastError(), ERROR_PIPE_CONNECTED | ERROR_NO_DATA) {
            return Err(io::Error::last_os_error());
        }
        Ok(file)
    }
}

/// Whether this program has administrator rights.
pub fn is_administrator() -> bool {
    unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut raised = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut size = 0;
        let ok = GetTokenInformation(token, TokenElevation, std::ptr::from_mut(&mut raised).cast(), size_of::<TOKEN_ELEVATION>() as u32, &mut size);
        CloseHandle(token);
        ok != 0 && raised.TokenIsElevated != 0
    }
}

/// A Windows access list that lets in the user who runs this program, and nobody else. Its label (medium) says programs
/// without administrator rights may write to the pipe.
struct Access(PSECURITY_DESCRIPTOR);

impl Access {
    fn this_user() -> io::Result<Self> {
        let bad = || Err(io::Error::last_os_error());
        unsafe {
            let mut token: HANDLE = null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return bad();
            }
            let mut user = [0u64; 32];
            let mut size = 0;
            let ok = GetTokenInformation(token, TokenUser, user.as_mut_ptr().cast(), size_of_val(&user) as u32, &mut size);
            CloseHandle(token);
            let mut sid: *mut u16 = null_mut();
            if ok == 0 || ConvertSidToStringSidW((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut sid) == 0 {
                return bad();
            }
            let len = (0..).take_while(|i| *sid.add(*i) != 0).count();
            let name = String::from_utf16_lossy(std::slice::from_raw_parts(sid, len));
            LocalFree(sid.cast());
            // A helper without administrator rights has nobody to be careful about, and needs all of them itself.
            let rule = if is_administrator() { format!("D:P(A;;GA;;;BA)(A;;GA;;;SY)(A;;{TALK:#x};;;{name})S:(ML;;NW;;;ME)") } else { format!("D:P(A;;GA;;;{name})S:(ML;;NW;;;ME)") };
            let rule: Vec<u16> = rule.encode_utf16().chain([0]).collect();
            let mut access: PSECURITY_DESCRIPTOR = null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(rule.as_ptr(), SDDL_REVISION_1, &mut access, null_mut()) == 0 {
                return bad();
            }
            Ok(Self(access))
        }
    }
}

impl Drop for Access {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    struct Nothing;
    impl Drives for Nothing {
        type Link = Device;
        fn list(&self) -> Result<Vec<Found>> {
            Ok(vec![])
        }
        fn open(&self, _: &str) -> Result<Device> {
            Err(Error::Disconnected)
        }
        fn cards(&self) -> Result<Cards> {
            Ok(vec![])
        }
    }

    #[test]
    fn a_conversation_goes_through_the_pipe() {
        let name = format!(r"\\.\pipe\OpenLTO.test.{}", std::process::id());
        assert!(connect_to(&name).unwrap().is_none());
        let server = name.clone();
        let t = std::thread::spawn(move || answer(&mut listen(&server, true).unwrap(), &Nothing, &["A1".into(), "B2".into()], &AtomicBool::new(false), || Some(())));
        let mut r = loop {
            if let Some(r) = connect_to(&name).unwrap() {
                break r;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!((r.list().unwrap(), r.allowed().unwrap()), (vec![], vec!["A1".to_string(), "B2".into()]));
        assert!(matches!(r.open(r"\\.\Scsi1:0:0:0"), Err(Error::Disconnected)));
        r.quit().unwrap();
        assert_eq!(t.join().unwrap().unwrap(), End::Quit);
    }
}
