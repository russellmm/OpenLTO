//! Linux: commands go through the generic SCSI device (`/dev/sgN`). The `st` tape driver isn't used.

use crate::{status, text, Completion, Data, Error, Found, Result, Sense, Transport};
use std::fs::{self, File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::time::Duration;

const SG_IO: libc::c_ulong = 0x2285;
const BLKSECTGET: libc::c_ulong = 0x1267;
const SG_DXFER_NONE: i32 = -1;
const SG_DXFER_TO_DEV: i32 = -2;
const SG_DXFER_FROM_DEV: i32 = -3;
const DID_NO_CONNECT: u16 = 0x01;
const DID_TIME_OUT: u16 = 0x03;
const SENSE_LEN: usize = 64;

/// `struct sg_io_hdr` from `<scsi/sg.h>`.
#[repr(C)]
struct SgIoHdr {
    interface_id: i32,
    dxfer_direction: i32,
    cmd_len: u8,
    mx_sb_len: u8,
    iovec_count: u16,
    dxfer_len: u32,
    dxferp: *mut libc::c_void,
    cmdp: *const u8,
    sbp: *mut u8,
    timeout: u32,
    flags: u32,
    pack_id: i32,
    usr_ptr: *mut libc::c_void,
    status: u8,
    masked_status: u8,
    msg_status: u8,
    sb_len_wr: u8,
    host_status: u16,
    driver_status: u16,
    resid: i32,
    duration: u32,
    info: u32,
}

/// Tape drives the kernel already knows about. This reads `/sys` and sends nothing to any device.
pub fn discover() -> Result<Vec<Found>> {
    let mut found = vec![];
    // No sg module, no entries: that's "no drives", not an error.
    let Ok(entries) = fs::read_dir("/sys/class/scsi_generic") else { return Ok(found) };
    for entry in entries.flatten() {
        let device = entry.path().join("device");
        let read = |name: &str| fs::read(device.join(name)).map(|b| text(b.trim_ascii_end())).unwrap_or_default();
        if read("type") == "1" {
            found.push(Found {
                path: format!("/dev/{}", entry.file_name().to_string_lossy()),
                vendor: read("vendor"),
                product: read("model"),
                revision: read("rev"),
                claimed: false,
            });
        }
    }
    found.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(found)
}

/// A drive reached through `/dev/sgN`.
pub struct SgDevice {
    file: File,
    max_transfer: Option<usize>,
}

impl SgDevice {
    pub fn open(path: &str) -> Result<Self> {
        let file = OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK).open(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => Error::NoRights,
            _ => Error::Io(e),
        })?;
        // On an sg device this answers in bytes.
        let mut bytes: libc::c_int = 0;
        let ok = unsafe { libc::ioctl(file.as_raw_fd(), BLKSECTGET as _, &mut bytes) } == 0;
        Ok(SgDevice { file, max_transfer: (ok && bytes > 0).then_some(bytes as usize) })
    }
}

/// Whether a command got to the drive and back, going by what the adapter and its driver say. What the drive itself says is
/// something else.
fn arrived(host: u16, driver: u16) -> Result<()> {
    /// The driver only mentions that the drive explained an error.
    const DRIVER_SENSE: u16 = 0x08;
    const DRIVER_TIMEOUT: u16 = 0x06;
    match (host, driver & 0x0F) {
        (0, 0 | DRIVER_SENSE) => Ok(()),
        (DID_NO_CONNECT, _) => Err(Error::Disconnected),
        (DID_TIME_OUT, _) | (0, DRIVER_TIMEOUT) => Err(Error::Io(std::io::ErrorKind::TimedOut.into())),
        (0, other) => Err(Error::Io(std::io::Error::other(format!("the adapter's driver reported error {other:02X}h")))),
        (other, _) => Err(Error::Io(std::io::Error::other(format!("the adapter reported error {other:02X}h")))),
    }
}

impl Transport for SgDevice {
    fn max_transfer(&self) -> Option<usize> {
        self.max_transfer
    }

    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        if cdb.is_empty() || cdb.len() > 16 {
            return Err(Error::Unsupported("SCSI commands are 1 to 16 bytes long".into()));
        }
        let (direction, pointer, len) = match data {
            Data::In(b) if !b.is_empty() => (SG_DXFER_FROM_DEV, b.as_mut_ptr(), b.len()),
            // The kernel only reads from this buffer.
            Data::Out(b) if !b.is_empty() => (SG_DXFER_TO_DEV, b.as_ptr() as *mut u8, b.len()),
            _ => (SG_DXFER_NONE, std::ptr::null_mut(), 0),
        };
        if len > i32::MAX as usize {
            return Err(Error::Unsupported(format!("{len} bytes is more than one command can move")));
        }
        let mut sense = [0u8; SENSE_LEN];
        let mut hdr: SgIoHdr = unsafe { std::mem::zeroed() };
        hdr.interface_id = 'S' as i32;
        hdr.dxfer_direction = direction;
        hdr.cmd_len = cdb.len() as u8;
        hdr.cmdp = cdb.as_ptr();
        hdr.mx_sb_len = SENSE_LEN as u8;
        hdr.sbp = sense.as_mut_ptr();
        hdr.dxfer_len = len as u32;
        hdr.dxferp = pointer.cast();
        hdr.timeout = timeout.as_millis().clamp(1000, i32::MAX as u128) as u32;
        if unsafe { libc::ioctl(self.file.as_raw_fd(), SG_IO as _, &mut hdr) } < 0 {
            let e = std::io::Error::last_os_error();
            return Err(match e.raw_os_error() {
                Some(libc::ENODEV | libc::ENXIO) => Error::Disconnected,
                _ => Error::Io(e),
            });
        }
        arrived(hdr.host_status, hdr.driver_status)?;
        let sense = (hdr.status == status::CHECK_CONDITION).then(|| Sense::parse(&sense[..(hdr.sb_len_wr as usize).min(SENSE_LEN)])).flatten();
        Ok(Completion { status: hdr.status, transferred: len.saturating_sub(hdr.resid.max(0) as usize), sense })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_matches_the_kernel() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(std::mem::size_of::<SgIoHdr>(), 88);
    }

    #[test]
    fn trouble_on_the_way() {
        assert!(arrived(0, 0).is_ok() && arrived(0, 8).is_ok());
        assert!(matches!(arrived(DID_NO_CONNECT, 0), Err(Error::Disconnected)));
        for (host, driver) in [(DID_TIME_OUT, 0), (0, 6), (7, 0), (0, 4), (0, 0x15)] {
            assert!(matches!(arrived(host, driver), Err(Error::Io(_))), "{host} {driver}");
        }
    }

    #[test]
    fn looking_for_drives_never_fails() {
        discover().unwrap();
    }
}
