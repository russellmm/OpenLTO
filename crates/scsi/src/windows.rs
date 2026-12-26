//! Windows: commands go through the SAS adapter's driver (`\\.\ScsiN:`), so no tape driver is needed. Windows allows
//! this only while no tape driver has claimed the drive. Opening the adapter needs administrator rights.

use crate::{status, text, Completion, Data, Error, Found, Result, Sense, Transport};
use std::ffi::c_void;
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::time::Duration;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::Storage::IscsiDisc::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::IO::DeviceIoControl;

const DATA_OUT: u8 = 0;
const DATA_IN: u8 = 1;
const DATA_NONE: u8 = 2;
const SENSE_LEN: usize = 64;
const TAPE: u8 = 1;
/// Buffers start on a page, which satisfies any adapter's alignment rule.
const PAGE: usize = 4096;

struct Handle(HANDLE);
// The handle is only used through &self/&mut self calls that Windows allows from any thread.
unsafe impl Send for Handle {}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn os_error() -> Error {
    let e = std::io::Error::last_os_error();
    match e.raw_os_error().map(|c| c as u32) {
        Some(ERROR_DEVICE_NOT_CONNECTED | ERROR_NO_SUCH_DEVICE | ERROR_DEV_NOT_EXIST | ERROR_DEVICE_REMOVED) => Error::Disconnected,
        _ => Error::Io(e),
    }
}

fn open_adapter(port: u8, access: u32) -> Result<Handle> {
    let path = wide(&format!(r"\\.\Scsi{port}:"));
    let h = unsafe { CreateFileW(path.as_ptr(), access, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, 0, null_mut()) };
    if h == INVALID_HANDLE_VALUE {
        return Err(os_error());
    }
    Ok(Handle(h))
}

/// Adapter port numbers, from the list Windows keeps in the registry.
fn ports() -> Vec<u8> {
    let mut found = vec![];
    let mut root: HKEY = null_mut();
    let path = wide(r"HARDWARE\DEVICEMAP\Scsi");
    if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, path.as_ptr(), 0, KEY_READ, &mut root) } != ERROR_SUCCESS {
        return found;
    }
    for i in 0.. {
        let mut name = [0u16; 64];
        let mut len = name.len() as u32;
        let r = unsafe { RegEnumKeyExW(root, i, name.as_mut_ptr(), &mut len, null(), null_mut(), null_mut(), null_mut()) };
        if r != ERROR_SUCCESS {
            break;
        }
        let name = String::from_utf16_lossy(&name[..len as usize]);
        found.extend(name.strip_prefix("Scsi Port ").and_then(|n| n.parse::<u8>().ok()));
    }
    unsafe { RegCloseKey(root) };
    found.sort_unstable();
    found
}

/// Tape drives Windows already knows about. This reads Windows' own records and sends nothing to any device.
pub fn discover() -> Result<Vec<Found>> {
    let mut found = vec![];
    let mut denied = false;
    for port in ports() {
        let h = match open_adapter(port, 0) {
            Ok(h) => h,
            Err(e) => {
                denied |= is_denied(&e);
                continue;
            }
        };
        let mut buf = vec![0u8; 64 * 1024];
        let mut got = 0u32;
        let ok = unsafe {
            DeviceIoControl(h.0, IOCTL_SCSI_GET_INQUIRY_DATA, null(), 0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut got, null_mut())
        };
        if ok != 0 {
            tapes_in(port, &buf[..got as usize], &mut found);
        }
    }
    // "No drives" would be a guess if there were adapters nobody let us look at.
    if found.is_empty() && denied {
        return Err(Error::NoRights);
    }
    Ok(found)
}

fn is_denied(e: &Error) -> bool {
    matches!(e, Error::Io(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32))
}

/// Picks the tape drives out of a `SCSI_ADAPTER_BUS_INFO` reply.
fn tapes_in(port: u8, buf: &[u8], found: &mut Vec<Found>) {
    let u32_at = |i: usize| buf.get(i..i + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    let buses = buf.first().copied().unwrap_or(0) as usize;
    let first_bus = offset_of!(SCSI_ADAPTER_BUS_INFO, BusData);
    for bus in 0..buses {
        let Some(mut at) = u32_at(first_bus + bus * size_of::<SCSI_BUS_DATA>() + offset_of!(SCSI_BUS_DATA, InquiryDataOffset)) else { break };
        // Offsets only ever go forward; anything else is the end, or damage.
        while at != 0 {
            let data = at + offset_of!(SCSI_INQUIRY_DATA, InquiryData);
            let Some(inquiry) = buf.get(data..data + 36) else { break };
            if inquiry[0] & 0x1F == TAPE {
                found.push(Found {
                    path: format!(r"\\.\Scsi{port}:{}:{}:{}", buf[at], buf[at + 1], buf[at + 2]),
                    vendor: text(&inquiry[8..16]),
                    product: text(&inquiry[16..32]),
                    revision: text(&inquiry[32..36]),
                    claimed: buf[at + offset_of!(SCSI_INQUIRY_DATA, DeviceClaimed)] != 0,
                });
            }
            match u32_at(at + offset_of!(SCSI_INQUIRY_DATA, NextInquiryDataOffset)) {
                Some(next) if next > at => at = next,
                _ => break,
            }
        }
    }
}

/// `\\.\Scsi9:0:4:0` to port, bus, target, unit.
fn parse(path: &str) -> Option<[u8; 4]> {
    let mut parts = path.strip_prefix(r"\\.\Scsi")?.split(':').map(|p| p.parse::<u8>().ok());
    let address = [parts.next()??, parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(address)
}

/// The driver in charge of an adapter, from Windows' records.
fn driver_of(port: u8) -> String {
    let path = wide(&format!(r"HARDWARE\DEVICEMAP\Scsi\Scsi Port {port}"));
    let mut name = [0u16; 64];
    let mut bytes = size_of_val(&name) as u32;
    let r = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, path.as_ptr(), wide("Driver").as_ptr(), RRF_RT_REG_SZ, null_mut(), name.as_mut_ptr().cast(), &mut bytes)
    };
    if r != ERROR_SUCCESS {
        return String::new();
    }
    String::from_utf16_lossy(&name).trim_end_matches('\0').to_string()
}

/// Adapters that lost their drive in the middle of working with a tape. Their card may be stuck.
static LOST: Mutex<Vec<u8>> = Mutex::new(vec![]);

fn lost() -> std::sync::MutexGuard<'static, Vec<u8>> {
    LOST.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether a command works with the tape, so a drive that's gone by then wasn't just turned off between two questions.
fn works_with_tape(opcode: u8) -> bool {
    use crate::opcode::*;
    matches!(opcode, REWIND | FORMAT_MEDIUM | READ_6 | WRITE_6 | WRITE_FILEMARKS_6 | SPACE_6 | SPACE_16 | ERASE | LOAD_UNLOAD | LOCATE_10 | LOCATE_16)
}

/// The cards to ask, with their drive: those that have one, or else all of them, except for any that may be stuck.
fn to_ask<'a>(cards: &[u8], drives: &'a [Found], lost: &[u8]) -> Vec<(u8, Option<&'a Found>)> {
    let on = |port: u8| drives.iter().find(|d| parse(&d.path).is_some_and(|a| a[0] == port));
    let (with, without): (Vec<_>, Vec<_>) = cards.iter().map(|p| (*p, on(*p))).partition(|(_, d)| d.is_some());
    if with.is_empty() { without.into_iter().filter(|(p, _)| !lost.contains(p)).collect() } else { with }
}

/// Asks the LSI SAS2 cards for their temperature: the ones that have a tape drive, or all of them if none does. Only LSI's
/// SAS2 driver understands the question, so any other adapter is left alone.
///
/// A card that lost its drive in the middle of a job isn't asked until the drive is back. On 2026-12-23, such a card never
/// answered. A drive that was turned off, or was never there, is no reason to worry.
///
/// `drive_first` checks that the drive answers before the card is asked. A card that can't manage that may be stuck, and
/// then it's better left alone. It has to be false while somebody uses the drive: a drive does one thing at a time, so the
/// answer would only come once it's done winding.
pub fn card_temperatures(drive_first: bool) -> Result<crate::Cards> {
    static CARDS: crate::patient::Patient = crate::patient::Patient::new(Duration::from_secs(15), Duration::from_secs(8));
    CARDS.ask(move || ask_cards(drive_first))
}

fn ask_cards(drive_first: bool) -> Result<crate::Cards> {
    let drives = discover()?;
    let ours: Vec<u8> = ports().into_iter().filter(|p| driver_of(*p).to_ascii_lowercase().starts_with("lsi_sas2")).collect();
    let cards = to_ask(&ours, &drives, &lost());
    if cards.is_empty() && !ours.is_empty() {
        return Err(Error::Unsupported("The SAS card lost its tape drive in the middle of a job, so OpenLTO leaves it alone until the drive is back".into()));
    }
    cards.into_iter().map(|(port, drive)| {
        if let (true, Some(drive)) = (drive_first, drive) {
            let mut who = [0u8; 36];
            AdapterDevice::open(&drive.path)?.execute(&[crate::opcode::INQUIRY, 0, 0, 0, 36, 0], Data::In(&mut who), Duration::from_secs(5))?;
            lost().retain(|p| *p != port);
        }
        let adapter = open_adapter(port, GENERIC_READ | GENERIC_WRITE).map_err(|e| if is_denied(&e) { Error::NoRights } else { e })?;
        Ok((format!("Scsi{port}"), crate::card::read(&mut CardLink(adapter))?))
    })
    .collect()
}

struct CardLink(Handle);

impl crate::card::Messenger for CardLink {
    fn send(&mut self, buffer: &mut [u8]) -> Result<()> {
        const HEADER: usize = size_of::<SRB_IO_CONTROL>();
        let head = SRB_IO_CONTROL {
            HeaderLength: HEADER as u32,
            // How LSI's driver recognizes a message for the card's firmware.
            Signature: *b"4.00    ",
            Timeout: 10,
            ControlCode: 0x806D_7069,
            ReturnCode: 0,
            Length: buffer.len() as u32,
        };
        // Whole words, so the driver gets an aligned buffer.
        let mut b = vec![0u64; (HEADER + buffer.len()).div_ceil(8)];
        let p: *mut u8 = b.as_mut_ptr().cast();
        let size = (HEADER + buffer.len()) as u32;
        let mut got = 0u32;
        let ok = unsafe {
            p.cast::<SRB_IO_CONTROL>().write(head);
            std::ptr::copy_nonoverlapping(buffer.as_ptr(), p.add(HEADER), buffer.len());
            let ok = DeviceIoControl(self.0 .0, IOCTL_SCSI_MINIPORT, p.cast(), size, p.cast(), size, &mut got, null_mut());
            std::ptr::copy_nonoverlapping(p.add(HEADER), buffer.as_mut_ptr(), buffer.len());
            ok
        };
        if ok == 0 { Err(os_error()) } else { Ok(()) }
    }
}

/// A drive reached through its adapter.
pub struct AdapterDevice {
    adapter: Handle,
    port: u8,
    bus: u8,
    target: u8,
    unit: u8,
    max_transfer: Option<usize>,
    bounce: Aligned,
}

/// What an adapter's two limits mean in bytes. Zero stands for none. A buffer that doesn't start on a page boundary touches
/// one page more than its size. Ours always do.
fn most(bytes: u32, pages: u32) -> Option<usize> {
    [bytes as usize, (pages as usize).saturating_mul(PAGE)].into_iter().filter(|n| *n > 0).min()
}

#[repr(C)]
struct Request {
    spt: SCSI_PASS_THROUGH_DIRECT,
    sense: [u8; SENSE_LEN],
}

impl AdapterDevice {
    pub fn open(path: &str) -> Result<Self> {
        let [port, bus, target, unit] = parse(path).ok_or_else(|| Error::Unsupported(format!("{path} isn't a tape drive address")))?;
        let adapter = open_adapter(port, GENERIC_READ | GENERIC_WRITE).map_err(|e| if is_denied(&e) { Error::NoRights } else { e })?;
        let mut caps = IO_SCSI_CAPABILITIES::default();
        let mut got = 0u32;
        let size = size_of::<IO_SCSI_CAPABILITIES>() as u32;
        let ok = unsafe {
            DeviceIoControl(adapter.0, IOCTL_SCSI_GET_CAPABILITIES, null(), 0, (&raw mut caps).cast(), size, &mut got, null_mut())
        };
        let max_transfer = if ok != 0 { most(caps.MaximumTransferLength, caps.MaximumPhysicalPages) } else { None };
        Ok(AdapterDevice { adapter, port, bus, target, unit, max_transfer, bounce: Aligned::default() })
    }
}

impl Transport for AdapterDevice {
    fn max_transfer(&self) -> Option<usize> {
        self.max_transfer
    }

    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        if cdb.is_empty() || cdb.len() > 16 {
            return Err(Error::Unsupported("SCSI commands are 1 to 16 bytes long".into()));
        }
        let mut rq = Request { spt: Default::default(), sense: [0; SENSE_LEN] };
        rq.spt.Length = size_of::<SCSI_PASS_THROUGH_DIRECT>() as u16;
        rq.spt.PathId = self.bus;
        rq.spt.TargetId = self.target;
        rq.spt.Lun = self.unit;
        rq.spt.CdbLength = cdb.len() as u8;
        rq.spt.Cdb[..cdb.len()].copy_from_slice(cdb);
        rq.spt.SenseInfoLength = SENSE_LEN as u8;
        rq.spt.SenseInfoOffset = offset_of!(Request, sense) as u32;
        rq.spt.TimeOutValue = timeout.as_secs().clamp(1, u32::MAX as u64) as u32;

        let len = match &data {
            Data::None => 0,
            Data::In(b) => b.len(),
            Data::Out(b) => b.len(),
        };
        if len > self.max_transfer.unwrap_or(usize::MAX).min(u32::MAX as usize) {
            return Err(Error::Unsupported(format!("{len} bytes is more than the adapter can move in one command")));
        }
        rq.spt.DataTransferLength = len as u32;
        let buffer = if len == 0 { null_mut() } else { self.bounce.at_least(len) };
        rq.spt.DataBuffer = buffer.cast();
        rq.spt.DataIn = match &data {
            _ if len == 0 => DATA_NONE,
            Data::Out(b) => {
                unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), buffer, len) };
                DATA_OUT
            }
            _ => {
                // Never hand back bytes left over from an earlier command.
                unsafe { std::ptr::write_bytes(buffer, 0, len) };
                DATA_IN
            }
        };

        let size = size_of::<Request>() as u32;
        let p: *mut c_void = (&raw mut rq).cast();
        let mut got = 0u32;
        let ok = unsafe { DeviceIoControl(self.adapter.0, IOCTL_SCSI_PASS_THROUGH_DIRECT, p, size, p, size, &mut got, null_mut()) };
        // Before anything else, which would change what went wrong.
        let trouble = (ok == 0).then(os_error);
        if cdb[0] == crate::opcode::SECURITY_PROTOCOL_OUT && len > 0 {
            // It had a key in it.
            crate::wipe(unsafe { std::slice::from_raw_parts_mut(buffer, len) });
        }
        if let Some(e) = trouble {
            if works_with_tape(cdb[0]) && !lost().contains(&self.port) {
                lost().push(self.port);
            }
            return Err(e);
        }
        let transferred = (rq.spt.DataTransferLength as usize).min(len);
        if let Data::In(b) = data {
            if transferred > 0 {
                unsafe { std::ptr::copy_nonoverlapping(buffer, b.as_mut_ptr(), transferred) };
            }
        }
        let sense = (rq.spt.ScsiStatus == status::CHECK_CONDITION)
            .then(|| Sense::parse(&rq.sense[..(rq.spt.SenseInfoLength as usize).min(SENSE_LEN)]))
            .flatten();
        Ok(Completion { status: rq.spt.ScsiStatus, transferred, sense })
    }
}

/// A page-aligned buffer that grows when needed.
#[derive(Default)]
struct Aligned {
    pages: Vec<Page>,
}

#[repr(C, align(4096))]
#[derive(Clone, Copy)]
struct Page([u8; PAGE]);

impl Aligned {
    fn at_least(&mut self, len: usize) -> *mut u8 {
        let pages = len.div_ceil(PAGE);
        if self.pages.len() < pages {
            self.pages.resize(pages, Page([0; PAGE]));
        }
        self.pages.as_mut_ptr().cast()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(parse(r"\\.\Scsi9:0:4:0"), Some([9, 0, 4, 0]));
        for bad in [r"\\.\Scsi9:", r"\\.\Scsi9:0:4", r"\\.\Scsi9:0:4:0:1", r"\\.\Scsi9:0:400:0", r"\\.\C:"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn limits() {
        assert_eq!((most(1 << 20, 257), most(1 << 20, 17), most(0, 17), most(1 << 20, 0), most(0, 0)), (Some(1 << 20), Some(17 * PAGE), Some(17 * PAGE), Some(1 << 20), None));
    }

    /// One disk and one tape, as Windows lays them out.
    fn reply() -> Vec<u8> {
        let mut b = vec![0u8; 256];
        b[0] = 1;
        let bus = offset_of!(SCSI_ADAPTER_BUS_INFO, BusData);
        b[bus + offset_of!(SCSI_BUS_DATA, InquiryDataOffset)] = 32;
        for (at, next, target, kind, name) in [(32usize, 128u8, 1u8, 0u8, b"A DISK          "), (128, 0, 4, TAPE, b"Ultrium 6-SCSI  ")] {
            b[at + 1] = target;
            b[at + offset_of!(SCSI_INQUIRY_DATA, NextInquiryDataOffset)] = next;
            let d = at + offset_of!(SCSI_INQUIRY_DATA, InquiryData);
            b[d] = kind;
            b[d + 8..d + 16].copy_from_slice(b"HP      ");
            b[d + 16..d + 32].copy_from_slice(name);
            b[d + 32..d + 36].copy_from_slice(b"35GD");
        }
        b
    }

    #[test]
    fn finds_the_tape_and_skips_the_disk() {
        let mut found = vec![];
        tapes_in(9, &reply(), &mut found);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].path.as_str(), found[0].product.as_str(), found[0].claimed), (r"\\.\Scsi9:0:4:0", "Ultrium 6-SCSI", false));
    }

    #[test]
    fn asks_the_card_without_a_drive_unless_it_was_lost() {
        let mut drives = vec![];
        tapes_in(9, &reply(), &mut drives);
        let ports = |cards: &[u8], drives: &[Found], lost: &[u8]| to_ask(cards, drives, lost).into_iter().map(|(p, d)| (p, d.is_some())).collect::<Vec<_>>();
        // With a drive, only its card.
        assert_eq!(ports(&[8, 9], &drives, &[]), [(9, true)]);
        assert_eq!(ports(&[8, 9], &[], &[]), [(8, false), (9, false)]);
        assert_eq!(ports(&[9], &[], &[9]), []);
        // It's back.
        assert_eq!(ports(&[9], &drives, &[9]), [(9, true)]);
        assert!(works_with_tape(crate::opcode::WRITE_6) && works_with_tape(crate::opcode::LOCATE_16));
        assert!(!works_with_tape(crate::opcode::INQUIRY) && !works_with_tape(crate::opcode::LOG_SENSE));
    }

    #[test]
    fn damaged_replies_never_panic_or_hang() {
        let good = reply();
        for cut in 0..good.len() {
            tapes_in(9, &good[..cut], &mut vec![]);
        }
        tapes_in(9, &[0xFF; 300], &mut vec![]);
    }
}
