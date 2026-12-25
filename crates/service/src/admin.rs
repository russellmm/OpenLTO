//! Making up for what's different when a program runs as administrator on Windows.
//!
//! Windows only lets administrators send commands to a tape drive, so OpenLTO's window runs as one. Two things would
//! surprise people then: their network drives aren't there, because Windows keeps those apart for administrators, and new
//! files belong to the administrators instead of to them.

use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

#[cfg(windows)]
pub use openlto_bridge::is_administrator;

/// Network drives that are being connected right now.
static CONNECTING: Mutex<usize> = Mutex::new(0);
static DONE: Condvar = Condvar::new();

/// Once, when the window starts. It doesn't wait for the network.
pub fn settle_in() {
    #[cfg(windows)]
    {
        own_new_files();
        connect_drives();
    }
}

/// Waits until the network drives are there, or for this long. A server that's off takes a while to give up on.
pub fn wait_for_drives(at_most: Duration) {
    let until = Instant::now() + at_most;
    let mut busy = crate::lock(&CONNECTING);
    while *busy > 0 {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        busy = DONE.wait_timeout(busy, left).unwrap_or_else(|e| e.into_inner()).0;
    }
}

/// Connects the network drives this person has set up, for as long as OpenLTO runs. Windows uses the sign-in it already
/// has or remembers for them.
#[cfg(windows)]
fn connect_drives() {
    use windows_sys::Win32::Storage::FileSystem::GetLogicalDrives;
    let there = unsafe { GetLogicalDrives() };
    let missing: Vec<(char, String)> = network_drives().into_iter().filter(|(l, _)| there & (1 << (*l as u8 - b'A')) == 0).collect();
    *crate::lock(&CONNECTING) += missing.len();
    for (letter, place) in missing {
        std::thread::spawn(move || {
            connect(letter, &place);
            *crate::lock(&CONNECTING) -= 1;
            DONE.notify_all();
        });
    }
}

#[cfg(windows)]
fn connect(letter: char, place: &str) {
    use windows_sys::Win32::NetworkManagement::WNet::{WNetAddConnection2W, NETRESOURCEW, RESOURCETYPE_DISK};
    let (mut name, mut place) = (wide(&format!("{letter}:")), wide(place));
    let what = NETRESOURCEW { dwType: RESOURCETYPE_DISK, lpLocalName: name.as_mut_ptr(), lpRemoteName: place.as_mut_ptr(), ..Default::default() };
    // If it doesn't work, the drive just isn't there, as if its server were off. 0: nothing is remembered.
    unsafe { WNetAddConnection2W(&what, std::ptr::null(), std::ptr::null(), 0) };
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// The letters and places of the network drives that come back whenever this person signs in.
#[cfg(windows)]
fn network_drives() -> Vec<(char, String)> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let mut all = vec![];
    for letter in 'A'..='Z' {
        let mut place = [0u16; 1024];
        let mut size = size_of_val(&place) as u32;
        let key = wide(&format!("Network\\{letter}"));
        let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), wide("RemotePath").as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), place.as_mut_ptr().cast(), &mut size) };
        let place = String::from_utf16_lossy(&place[..(size as usize / 2).saturating_sub(1).min(1023)]);
        if r == 0 && place.starts_with("\\\\") {
            all.push((letter, place));
        }
    }
    all
}

/// New files belong to whoever runs OpenLTO, as they would without administrator rights.
#[cfg(windows)]
fn own_new_files() {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{GetTokenInformation, SetTokenInformation, TokenOwner, TokenUser, TOKEN_ADJUST_DEFAULT, TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_ADJUST_DEFAULT, &mut token) == 0 {
            return;
        }
        let mut user = [0u64; 32];
        let mut size = 0;
        if GetTokenInformation(token, TokenUser, user.as_mut_ptr().cast(), size_of_val(&user) as u32, &mut size) != 0 {
            let owner = TOKEN_OWNER { Owner: (*user.as_ptr().cast::<TOKEN_USER>()).User.Sid };
            SetTokenInformation(token, TokenOwner, std::ptr::from_ref(&owner).cast(), size_of::<TOKEN_OWNER>() as u32);
        }
        CloseHandle(token);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn settling_in_again_changes_nothing() {
        // Without administrator rights, the drives are there already and files belong to this person anyway.
        settle_in();
        let begun = Instant::now();
        wait_for_drives(Duration::from_millis(50));
        assert!(begun.elapsed() < Duration::from_secs(5));
        assert!(network_drives().iter().all(|(l, p)| l.is_ascii_uppercase() && p.len() > 4 && !p.contains('\0')));
    }
}
