//! Tells other programs on this computer, such as OpenHW, when OpenLTO is using the drive, and what the drive said about itself.
//!
//! Asking a tape drive for its temperature is harmless, except in between somebody else's writing: the drive reports a block it
//! couldn't write to whoever asks next, once, and all programs on a computer are the same one to it. So while OpenLTO has the
//! drive open, others should leave it alone and read here instead. The rest of the time, they can ask the drive themselves.
//!
//! There's one text file for each open drive, in [`folder`], for as long as it's open. OpenLTO keeps hold of it (on Windows,
//! nobody else can open it for writing; on Linux, it's locked with `flock`), so one that was left behind by a crash can be told
//! apart. The first line is [`MARK`], a space and the drive's address. Each of the others is a log page: its number, when it came
//! (seconds since 1970) and its bytes. A program that has [`MARK`] in its file does all this, and older ones don't.
//!
//! Nothing that goes wrong here stops OpenLTO from using the drive.

use openlto_scsi::opcode;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// The number at the end is the version of all this.
pub const MARK: &str = "OpenLTO shares the drive: 1";

/// Pages about the drive itself: cleaning, temperature, warnings, its history and its status. Nothing about what's on a tape.
const PAGES: [u8; 5] = [0x0C, 0x0D, 0x12, 0x14, 0x3E];

pub fn folder() -> PathBuf {
    #[cfg(windows)]
    return PathBuf::from(std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into())).join("OpenLTO");
    #[cfg(not(windows))]
    return PathBuf::from("/dev/shm");
}

/// Held for as long as a drive is open.
pub struct Shared {
    file: File,
    #[cfg(not(windows))]
    path: PathBuf,
    drive: String,
    pages: BTreeMap<u8, (u64, Vec<u8>)>,
}

impl Shared {
    pub fn begin(folder: &Path, drive: &str) -> io::Result<Shared> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        fs::create_dir_all(folder)?;
        let path = folder.join(format!("openlto-drive-{}-{}.txt", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let file = match hold(&path) {
            // From a program that had this number before and couldn't clean up.
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => fs::remove_file(&path).and_then(|()| hold(&path))?,
            other => other?,
        };
        let mut s = Shared {
            file,
            #[cfg(not(windows))]
            path,
            drive: drive.into(),
            pages: BTreeMap::new(),
        };
        // Even an empty one says that the drive is in use.
        let _ = s.write();
        Ok(s)
    }

    /// Passes on what came back for a command, if it's one of the pages.
    pub fn hear(&mut self, cdb: &[u8], answer: &[u8]) {
        let [opcode::LOG_SENSE, 0, page, 0, ..] = *cdb else { return };
        let page = page & 0x3F;
        if !PAGES.contains(&page) || answer.first().is_none_or(|b| b & 0x3F != page) {
            return;
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs());
        self.pages.insert(page, (now, answer.to_vec()));
        let _ = self.write();
    }

    fn write(&mut self) -> io::Result<()> {
        let mut text = format!("{MARK} {}\n", self.drive);
        for (page, (when, bytes)) in &self.pages {
            text += &format!("{page:02X} {when} ");
            text.extend(bytes.iter().map(|b| format!("{b:02X}")));
            text.push('\n');
        }
        // All at once, so that nobody reads half of it. It never gets shorter: pages only come in, and each one keeps its size.
        self.file.rewind()?;
        self.file.write_all(text.as_bytes())?;
        self.file.set_len(text.len() as u64)
    }
}

/// Windows deletes it when it's closed, even if OpenLTO crashes.
#[cfg(windows)]
fn hold(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_DELETE_ON_CLOSE, FILE_SHARE_DELETE, FILE_SHARE_READ};
    OpenOptions::new().write(true).create_new(true).share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE).custom_flags(FILE_FLAG_DELETE_ON_CLOSE).open(path)
}

#[cfg(not(windows))]
fn hold(path: &Path) -> io::Result<File> {
    let file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.lock()?;
    Ok(file)
}

#[cfg(not(windows))]
impl Drop for Shared {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn others_can_read_it_while_the_drive_is_open() {
        let folder = std::env::temp_dir().join(format!("openlto-share-{}", std::process::id()));
        let mut s = Shared::begin(&folder, r"\\.\Scsi9:0:4:0").unwrap();
        let path = fs::read_dir(&folder).unwrap().next().unwrap().unwrap().path();
        assert_eq!(fs::read_to_string(&path).unwrap(), "OpenLTO shares the drive: 1 \\\\.\\Scsi9:0:4:0\n");

        let ask = |page: u8| [opcode::LOG_SENSE, 0, 0x40 | page, 0, 0, 0, 0, 0x20, 0, 0];
        s.hear(&ask(0x0D), &[0x0D, 0, 0, 6, 0, 0, 3, 2, 0, 45]);
        // The tape's own page, an answer to something else, another command, and nothing at all.
        s.hear(&ask(0x17), &[0x17, 0, 0, 0]);
        s.hear(&ask(0x12), &[0x0D, 0, 0, 0]);
        s.hear(&[opcode::INQUIRY, 0, 0x4D, 0, 0, 0], &[0x0D]);
        s.hear(&ask(0x12), &[]);
        s.hear(&ask(0x0D), &[0x0D, 0, 0, 6, 0, 0, 3, 2, 0, 46]);
        let text = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(lines[1].starts_with("0D 1") && lines[1].ends_with(" 0D00000600000302002E"), "{text}");

        // It's held, which is how others know that it isn't an old one.
        #[cfg(windows)]
        assert!(File::options().write(true).open(&path).is_err());
        #[cfg(not(windows))]
        assert!(File::open(&path).unwrap().try_lock_shared().is_err());
        // A second drive has a file of its own.
        let second = Shared::begin(&folder, "another").unwrap();
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 2);
        drop((s, second));
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
        fs::remove_dir(&folder).unwrap();
    }

    #[test]
    fn a_folder_that_cant_be_used_is_only_an_error() {
        let file = std::env::temp_dir().join(format!("openlto-share-file-{}", std::process::id()));
        fs::write(&file, "x").unwrap();
        assert!(Shared::begin(&file, "drive").is_err());
        fs::remove_file(&file).unwrap();
    }
}
