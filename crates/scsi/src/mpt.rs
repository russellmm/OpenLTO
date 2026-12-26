//! Linux: a second way to the tape drive, for blocks that are too large for the usual one.
//!
//! Linux moves at most 256 KB at once to a card behind a Thunderbolt port, because it copies such data through small buffers
//! if it has to. Tapes with larger blocks can't be read that way: a block only comes in one piece. The driver of LSI's SAS2
//! cards also takes whole messages for the card (`MPT3COMMAND`), and those have no such limit. Its device file is for root
//! only, since such messages can change the card itself. So this only ever builds one kind: a SCSI command to a tape drive.
//!
//! The layouts are from the kernel's `mpt3sas_ctl.h` and LSI's `mpi2_init.h`. Tried on an SAS2308 on 2026-12-26.

use crate::{status, Completion, Data, Error, Result, Sense};
use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// `_IOWR('L', 20, struct mpt3_ioctl_command)`. The size is the kernel's, which counts one byte of the message.
const MPT3COMMAND: libc::c_ulong = 0xC048_4C14;
/// A SCSI IO request, up to where the driver adds the list of buffers.
const FRAME: usize = 0x60;
const SENSE_LEN: usize = 96;
const REPLY_LEN: usize = 128;

/// `struct mpt3_ioctl_command`, with the message right behind it.
#[repr(C)]
struct Command {
    card: u32,
    port: u32,
    max_data: u32,
    /// In seconds. **If it runs out, the driver resets the drive.**
    timeout: u32,
    reply: *mut u8,
    data_in: *mut u8,
    data_out: *const u8,
    sense: *mut u8,
    reply_len: u32,
    in_len: u32,
    out_len: u32,
    sense_len: u32,
    /// Where the list of buffers goes in the message, in 4 bytes.
    list_at: u32,
    frame: [u8; FRAME],
}

/// The way to one tape drive through its card.
pub struct CardChannel {
    file: File,
    card: u32,
    /// The card's number for the drive. Kept open: once the drive is gone, reading it fails, and the card may give the number to
    /// something else.
    handle: File,
}

fn unsupported<T>(why: &str) -> Result<T> {
    Err(Error::Unsupported(why.into()))
}

/// The folder in `/sys` of a tape drive, its card's number and the device file of the card's driver.
fn look_up(path: &str) -> Result<(PathBuf, u32, &'static str)> {
    let name = path.strip_prefix("/dev/").filter(|n| n.strip_prefix("sg").is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())));
    let Some(name) = name else { return unsupported("That isn't the address of a tape drive") };
    let device = fs::canonicalize(Path::new("/sys/class/scsi_generic").join(name).join("device"))?;
    let read = |p: PathBuf| fs::read_to_string(p).map(|s| s.trim().to_string());
    if read(device.join("type"))? != "1" {
        return unsupported("That isn't a tape drive");
    }
    let address = device.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let numbers: Vec<&str> = address.split(':').collect();
    let [host, _, _, "0"] = numbers[..] else { return unsupported("The drive has an address that OpenLTO doesn't know") };
    let host = Path::new("/sys/class/scsi_host").join(format!("host{host}"));
    if read(host.join("proc_name"))? != "mpt2sas" {
        return unsupported("The drive isn't on an LSI SAS2 card");
    }
    let Ok(card) = read(host.join("unique_id"))?.parse() else { return unsupported("The SAS card has no number") };
    Ok((device, card, "/dev/mpt2ctl"))
}

impl CardChannel {
    /// More would work, but nobody needs it.
    pub const MOST: usize = 1 << 20;

    /// Whether this way exists for a drive. Needs no special rights, and sends nothing to anything.
    pub fn exists_for(path: &str) -> bool {
        look_up(path).is_ok_and(|(device, ..)| device.join("sas_device_handle").exists())
    }

    /// Only root can.
    pub fn open(path: &str) -> Result<CardChannel> {
        let (device, card, driver) = look_up(path)?;
        let handle = File::open(device.join("sas_device_handle"))?;
        let file = OpenOptions::new().read(true).write(true).open(driver).map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => Error::NoRights,
            _ => Error::Io(e),
        })?;
        let channel = CardChannel { file, card, handle };
        channel.drive()?;
        Ok(channel)
    }

    /// The card's number for the drive, as it is right now.
    fn drive(&self) -> Result<u16> {
        let mut b = [0u8; 16];
        let n = self.handle.read_at(&mut b, 0).map_err(|_| Error::Disconnected)?;
        let text = String::from_utf8_lossy(&b[..n]);
        match u16::from_str_radix(text.trim().trim_start_matches("0x"), 16) {
            Ok(h) if h != 0 => Ok(h),
            _ => Err(Error::Disconnected),
        }
    }

    pub fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        let (data_in, data_out, len) = match data {
            Data::In(b) => (b.as_mut_ptr(), std::ptr::null(), b.len()),
            Data::Out(b) => (std::ptr::null_mut(), b.as_ptr(), b.len()),
            Data::None => (std::ptr::null_mut(), std::ptr::null(), 0),
        };
        if len == 0 || len > Self::MOST || cdb.is_empty() || cdb.len() > 16 {
            return unsupported("This way to the drive is only for blocks of up to 1 MB");
        }
        let out = !data_out.is_null();
        let (mut reply, mut sense) = ([0u8; REPLY_LEN], [0u8; SENSE_LEN]);
        let mut command = Command {
            card: self.card,
            port: 0,
            max_data: 0,
            timeout: timeout.as_secs().clamp(10, 24 * 3600) as u32,
            reply: reply.as_mut_ptr(),
            data_in,
            data_out,
            sense: sense.as_mut_ptr(),
            reply_len: REPLY_LEN as u32,
            in_len: if out { 0 } else { len as u32 },
            out_len: if out { len as u32 } else { 0 },
            sense_len: SENSE_LEN as u32,
            list_at: FRAME as u32 / 4,
            frame: frame(self.drive()?, cdb, len as u32, out),
        };
        // The driver waits for its turn before it sends anything, and only that wait can be interrupted.
        while unsafe { libc::ioctl(self.file.as_raw_fd(), MPT3COMMAND as _, &mut command) } < 0 {
            let e = std::io::Error::last_os_error();
            match e.raw_os_error() {
                Some(libc::EINTR) => {}
                Some(libc::ENODATA) => return Err(Error::Io(std::io::ErrorKind::TimedOut.into())),
                Some(libc::ENODEV | libc::ENXIO) => return Err(Error::Disconnected),
                _ => return Err(Error::Io(e)),
            }
        }
        completion(&reply, &sense, len)
    }
}

/// Ctrl+C in a terminal goes to every program in it. From now on, this one goes on.
pub fn ignore_interrupts() {
    unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
}

/// The message for the card: one SCSI command for one device.
fn frame(drive: u16, cdb: &[u8], len: u32, out: bool) -> [u8; FRAME] {
    let mut f = [0u8; FRAME];
    f[0..2].copy_from_slice(&drive.to_le_bytes());
    // 03h is the function: 0, a SCSI command.
    f[0x14] = FRAME as u8 / 4;
    f[0x1C..0x20].copy_from_slice(&len.to_le_bytes());
    f[0x24..0x26].copy_from_slice(&(cdb.len() as u16).to_le_bytes());
    // 34h to 3Bh is the unit: 0.
    f[0x3C..0x40].copy_from_slice(&(if out { 0x0100_0000u32 } else { 0x0200_0000 }).to_le_bytes());
    f[0x40..0x40 + cdb.len()].copy_from_slice(cdb);
    f
}

/// What the card said. If everything went well it says nothing, and the reply stays empty.
fn completion(reply: &[u8; REPLY_LEN], sense: &[u8; SENSE_LEN], len: usize) -> Result<Completion> {
    let long = |i: usize| u32::from_le_bytes([reply[i], reply[i + 1], reply[i + 2], reply[i + 3]]) as usize;
    if reply[2] == 0 {
        return Ok(Completion { status: status::GOOD, transferred: len, sense: None });
    }
    let (drive, state) = (reply[0x0C], reply[0x0D]);
    /// The drive's explanation came along.
    const SENSE_VALID: u8 = 0x01;
    /// The drive's explanation is missing, there's no status, or the command was ended by the card.
    const INCOMPLETE: u8 = 0x02 | 0x04 | 0x08;
    match u16::from_le_bytes([reply[0x0E], reply[0x0F]]) & 0x7FFF {
        // Done, done after a retry, more data than there was room for, and less than that.
        0x0000 | 0x0040 | 0x0044 | 0x0045 if state & INCOMPLETE == 0 => {
            let explained = drive == status::CHECK_CONDITION && state & SENSE_VALID != 0;
            let sense = explained.then(|| Sense::parse(&sense[..long(0x18).min(SENSE_LEN)])).flatten();
            Ok(Completion { status: drive, transferred: long(0x14).min(len), sense })
        }
        // The drive's number doesn't exist, or the drive is gone.
        0x0042 | 0x0043 => Err(Error::Disconnected),
        other => Err(Error::Io(std::io::Error::other(format!("the SAS card reported error {other:04X}h, state {state:02X}h")))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_is_the_kernels() {
        #[cfg(target_pointer_width = "64")]
        {
            assert_eq!((std::mem::offset_of!(Command, reply), std::mem::offset_of!(Command, list_at)), (16, 64));
            assert_eq!(std::mem::offset_of!(Command, frame), 68);
        }
        assert_eq!(MPT3COMMAND, (3 << 30) | (72 << 16) | ((b'L' as libc::c_ulong) << 8) | 20);
    }

    /// The message that a real drive answered on 2026-12-26: an INQUIRY with room for 512 KB.
    #[test]
    fn message_as_tried() {
        let f = frame(9, &[0x12, 0, 0, 0, 96, 0], 512 * 1024, false);
        let mut expected = [0u8; FRAME];
        for (i, b) in [(0, 9), (0x14, 0x18), (0x1E, 8), (0x24, 6), (0x3F, 2), (0x40, 0x12), (0x44, 0x60)] {
            expected[i] = b;
        }
        assert_eq!(f, expected);
        assert_eq!(frame(9, &[0x0A, 0, 8, 0, 0, 0], 512 * 1024, true)[0x3C..0x40], [0, 0, 0, 1]);
    }

    fn reply(ioc: u16, drive: u8, state: u8, moved: u32, sense: u32) -> [u8; REPLY_LEN] {
        let mut r = [0; REPLY_LEN];
        r[2] = 13;
        (r[0x0C], r[0x0D]) = (drive, state);
        r[0x0E..0x10].copy_from_slice(&ioc.to_le_bytes());
        r[0x14..0x18].copy_from_slice(&moved.to_le_bytes());
        r[0x18..0x1C].copy_from_slice(&sense.to_le_bytes());
        r
    }

    #[test]
    fn answers() {
        let mut sense = [0u8; SENSE_LEN];
        let done = completion(&[0; REPLY_LEN], &sense, 1000).unwrap();
        assert_eq!((done.status, done.transferred, done.sense), (status::GOOD, 1000, None));
        let done = completion(&reply(0x0045, 0, 0, 96, 0), &sense, 1000).unwrap();
        assert_eq!((done.status, done.transferred), (status::GOOD, 96));
        // A filemark instead of a block, with the card's note that there's more in its log.
        (sense[0], sense[2], sense[6], sense[7]) = (0xF0, 0x80, 0xE8, 10);
        let done = completion(&reply(0x8045, status::CHECK_CONDITION, 1, 0, 18), &sense, 1000).unwrap();
        assert!(done.transferred == 0 && done.sense.unwrap().filemark);
        // An explanation that didn't make it isn't "everything's fine".
        for (ioc, state) in [(0, 0x02), (0x0045, 0x04), (0x0045, 0x08), (0x0048, 0), (0x004B, 0x0C), (0x0047, 0)] {
            assert!(matches!(completion(&reply(ioc, 0, state, 0, 0), &sense, 1000), Err(Error::Io(_))), "{ioc:04X} {state}");
        }
        assert!(matches!(completion(&reply(0x0043, 0, 0x0C, 0, 0), &sense, 1000), Err(Error::Disconnected)));
    }

    #[test]
    fn only_tape_drives() {
        for path in ["/dev/sda", "/dev/sg", "/dev/sg1/../sda", "/dev/sg99999", "sg0", "/dev/mpt2ctl", ""] {
            assert!(!CardChannel::exists_for(path) && CardChannel::open(path).is_err(), "{path}");
        }
    }
}
