//! The folders on this computer, for choosing what to back up.

use crate::{say, Answer};
use openlto_engine::paths;
use serde_json::{json, Value};
use std::path::Path;

/// More than this in one folder can't be looked through by eye anyway.
const MOST: usize = 2000;

/// What's in a folder, or the places to start from.
pub fn list(path: Option<&str>, practice: &Path) -> Answer {
    let Some(path) = path else { return Ok(json!({ "entries": starts(), "more": 0 })) };
    let mut entries: Vec<(bool, String, String, u64)> = vec![];
    for e in std::fs::read_dir(paths::exact(Path::new(path)).map_err(say)?).map_err(say)? {
        let Ok(e) = e else { continue };
        let Ok(meta) = e.metadata() else { continue };
        let name = e.file_name();
        // Names that aren't text, links and the system's own things are never backed up, or not from here.
        let Some(name) = name.to_str() else { continue };
        let whole = paths::plain(&e.path());
        if meta.is_symlink() || system(&meta) || whole == practice {
            continue;
        }
        entries.push((!meta.is_dir(), name.into(), whole.display().to_string(), if meta.is_dir() { 0 } else { meta.len() }));
    }
    entries.sort_by_cached_key(|e| (e.0, e.1.to_lowercase()));
    let more = entries.len().saturating_sub(MOST);
    entries.truncate(MOST);
    let entries: Vec<Value> = entries.into_iter().map(|(file, name, path, size)| json!({ "name": name, "path": path, "file": file, "size": size })).collect();
    Ok(json!({ "entries": entries, "more": more }))
}

fn start(name: String, path: String, home: bool) -> Value {
    json!({ "name": name, "path": path, "file": false, "size": 0, "start": if home { "home" } else { "drive" } })
}

#[cfg(windows)]
fn system(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    meta.file_attributes() & 0x4 != 0
}

#[cfg(windows)]
fn starts() -> Vec<Value> {
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW};
    const REMOVABLE: u32 = 2;
    const FIXED: u32 = 3;
    let mut all = vec![];
    if let Ok(home) = std::env::var("USERPROFILE") {
        let name = Path::new(&home).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        all.push(start(format!("{name} (your files)"), home, true));
    }
    let there = unsafe { GetLogicalDrives() };
    for n in 0..26u8 {
        if there & (1 << n) == 0 {
            continue;
        }
        let letter = (b'A' + n) as char;
        let root: Vec<u16> = format!("{letter}:\\\0").encode_utf16().collect();
        // Network drives can take half a minute to say they're not there, so they aren't asked for a name.
        let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
        let mut label = [0u16; 64];
        let ready = matches!(kind, REMOVABLE | FIXED)
            && unsafe { GetVolumeInformationW(root.as_ptr(), label.as_mut_ptr(), 64, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), 0) } != 0;
        const NETWORK: u32 = 4;
        if !ready && kind != NETWORK {
            continue;
        }
        let label = String::from_utf16_lossy(&label[..label.iter().position(|&c| c == 0).unwrap_or(0)]);
        let name = match (kind, label.as_str()) {
            (NETWORK, _) => format!("{letter}: (network)"),
            (_, "") => format!("{letter}:"),
            (_, l) => format!("{letter}: ({l})"),
        };
        all.push(start(name, format!("{letter}:\\"), false));
    }
    all
}

#[cfg(unix)]
fn system(_: &std::fs::Metadata) -> bool {
    false
}

#[cfg(unix)]
fn starts() -> Vec<Value> {
    let mut all = vec![];
    if let Ok(home) = std::env::var("HOME") {
        let name = Path::new(&home).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        all.push(start(format!("{name} (your files)"), home, true));
    }
    all.push(start("Whole system".into(), "/".into(), false));
    // Where desktops put other disks.
    let user = std::env::var("USER").unwrap_or_default();
    for top in [format!("/media/{user}"), format!("/run/media/{user}"), "/mnt".into()] {
        for e in std::fs::read_dir(top).into_iter().flatten().flatten() {
            if e.path().is_dir() {
                all.push(start(e.file_name().to_string_lossy().into_owned(), e.path().display().to_string(), false));
            }
        }
    }
    all
}

/// Whether a folder is on another computer. Databases have to be more careful there.
#[cfg(windows)]
pub fn shared(folder: &Path) -> bool {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    const REMOTE: u32 = 4;
    let text = paths::plain(folder).display().to_string();
    if text.starts_with(r"\\") {
        return true;
    }
    let root: Vec<u16> = text.chars().take(3).collect::<String>().encode_utf16().chain([0]).collect();
    unsafe { GetDriveTypeW(root.as_ptr()) == REMOTE }
}

/// By the numbers Linux has for NFS and for Windows' shares.
#[cfg(unix)]
#[allow(clippy::unnecessary_cast)] // The types differ between systems.
pub fn shared(folder: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt as _;
    let Ok(path) = std::ffi::CString::new(folder.as_os_str().as_bytes()) else { return false };
    let mut s: libc::statfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statfs(path.as_ptr(), &mut s) }) == 0 && matches!(s.f_type as u64 & 0xFFFF_FFFF, 0x6969 | 0xFF53_4D42 | 0xFE53_4D42 | 0x517B)
}

/// How a database keeps its latest changes. The quick way needs memory that all its users share, so it doesn't work over a
/// network.
pub fn journal(database: &Path) -> &'static str {
    if database.parent().is_some_and(shared) { "PRAGMA journal_mode = DELETE; PRAGMA synchronous = FULL;" } else { "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;" }
}

/// Memory that programs could still get without the computer slowing down, and all there is.
#[cfg(windows)]
pub fn memory() -> Option<(u64, u64)> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // What other programs have set aside counts, too: Windows can't give out more than it has promised.
    (unsafe { GlobalMemoryStatusEx(&mut m) } != 0).then_some((m.ullAvailPhys.min(m.ullAvailPageFile), m.ullTotalPhys))
}

#[cfg(unix)]
pub fn memory() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = |name: &str| text.lines().find_map(|l| l.strip_prefix(name)?.trim_start_matches(':').split_whitespace().next()?.parse::<u64>().ok()).map(|kb| kb << 10);
    Some((line("MemAvailable")?, line("MemTotal")?))
}

/// Room left on the disk that holds this folder.
#[cfg(windows)]
pub fn free(folder: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt as _;
    let wide: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free)
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)] // The types differ between systems.
pub fn free(folder: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt as _;
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(path.as_ptr(), &mut s) } == 0).then_some(s.f_bavail as u64 * s.f_frsize as u64)
}
/// Where programs keep what belongs to this person on this computer. From Windows itself: any program can change the
/// variables that others start with.
#[cfg(windows)]
pub fn own_folder() -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    unsafe {
        let text = SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None).ok()?;
        let path = text.to_string().ok();
        CoTaskMemFree(Some(text.0.cast()));
        path.map(Into::into)
    }
}

/// Who may read a file OpenLTO makes. Windows goes by the folder it's in, which only its owner and administrators can read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum For {
    Anybody,
    /// It holds a secret.
    Owner,
}

/// Replaces a file in one go. The new one is really on the disk before it takes the place of the old one, so that whatever
/// happens, even if the power fails, there's always one or the other.
pub fn replace(path: &Path, data: impl AsRef<[u8]>, who: For) -> std::io::Result<()> {
    let new = path.with_extension("new");
    // One that was left behind may be readable for others.
    match std::fs::remove_file(&new) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    write(&new, data, who)?;
    std::fs::rename(&new, path)?;
    #[cfg(unix)]
    if let Some(folder) = path.parent() {
        // The new name, too. Not every kind of disk can be asked for that.
        let _ = std::fs::File::open(folder).and_then(|f| f.sync_all());
    }
    Ok(())
}

/// Writes a file, and waits until it's on the disk.
pub fn write(path: &Path, data: impl AsRef<[u8]>, who: For) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut o = std::fs::File::options();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if who == For::Owner {
        use std::os::unix::fs::OpenOptionsExt as _;
        o.mode(0o600);
    }
    let mut f = o.open(path)?;
    // It may have been there before.
    only_owner(path, who == For::Owner);
    f.write_all(data.as_ref())?;
    f.sync_all()
}

/// Keeps others on this computer from reading a file or a folder, if `yes`. Disks from Windows don't know about that on
/// Linux, and then it stays the way it is.
pub fn only_owner(path: &Path, yes: bool) {
    #[cfg(unix)]
    if yes {
        use std::os::unix::fs::PermissionsExt as _;
        if let Ok(m) = std::fs::metadata(path) {
            let mode = m.permissions().mode();
            if mode & 0o077 != 0 {
                let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & !0o077));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = (path, yes);
}

