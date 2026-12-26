//! SCSI commands to a tape drive. Everything above this crate works with [`Transport`] and doesn't know whether it's
//! talking to Windows, Linux or a [`virt::VirtualDrive`].

pub mod opcode;
pub mod readonly;
pub mod sense;
pub mod virt;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod mpt;
mod patient;
#[cfg(target_os = "linux")]
mod sensor;
#[cfg(any(windows, test))]
mod card;
#[cfg(windows)]
mod windows;

pub use readonly::ReadOnly;
pub use sense::{key, Sense};

#[cfg(target_os = "linux")]
pub use linux::{discover, SgDevice as Device};
#[cfg(target_os = "linux")]
pub use mpt::{ignore_interrupts, CardChannel};
#[cfg(target_os = "linux")]
pub use sensor::card_temperatures;
#[cfg(windows)]
pub use windows::{card_temperatures, discover, AdapterDevice as Device};

use std::fmt;
use std::time::Duration;

/// How warm a SAS card is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Temperatures {
    /// The SAS chip itself, in °C.
    pub chip: Option<i32>,
    /// A sensor elsewhere on the card, in °C. Most cards have none.
    pub board: Option<i32>,
}

/// A card and what it said. Its name is the one of its port on Windows, such as `Scsi9`, and its PCI address on Linux.
pub type Cards = Vec<(String, Temperatures)>;

/// SCSI status bytes.
pub mod status {
    pub const GOOD: u8 = 0x00;
    pub const CHECK_CONDITION: u8 = 0x02;
    pub const BUSY: u8 = 0x08;
    pub const RESERVATION_CONFLICT: u8 = 0x18;
}

/// The data that goes with a command.
pub enum Data<'a> {
    None,
    In(&'a mut [u8]),
    Out(&'a [u8]),
}

/// What the drive answered. A drive that refuses a command still answers, so that's a `Completion`, not an [`Error`].
#[derive(Debug, Clone, Default)]
pub struct Completion {
    pub status: u8,
    /// Bytes actually moved.
    pub transferred: usize,
    pub sense: Option<Sense>,
}

/// How to reach a drive, and what the system knows about it without asking the drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// `\\.\Scsi9:0:4:0` (port, bus, target, unit) on Windows, `/dev/sg3` on Linux.
    pub path: String,
    pub vendor: String,
    pub product: String,
    pub revision: String,
    /// Windows: a tape driver has claimed the drive, so commands can't go through the adapter.
    pub claimed: bool,
}

#[derive(Debug)]
pub enum Error {
    /// The system couldn't deliver the command.
    Io(std::io::Error),
    /// The drive or its adapter is gone.
    Disconnected,
    /// Another program has it.
    InUse,
    /// The drive is winding its tape for another program, or for one that was closed in the middle of it.
    Winding,
    /// This system lets only some users send commands to the drive.
    NoRights,
    /// Another tape was inserted, or the drive was reset, while the tape was in use.
    TapeChanged,
    /// OpenLTO itself refused to send the command: it isn't on the read-only list.
    NotReadOnly(&'static str),
    /// The drive refused the command and said why.
    Check { opcode: u8, sense: Sense },
    /// A status other than good, with no reason given.
    Status { opcode: u8, status: u8 },
    /// The drive's answer made no sense.
    BadReply(&'static str),
    /// Not possible with this system or this drive.
    Unsupported(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Disconnected => f.write_str("The tape drive is no longer connected"),
            Error::NoRights if cfg!(windows) => f.write_str("Windows needs administrator rights to use the tape drive"),
            Error::NoRights => f.write_str("You don't have permission to use the tape drive. Adding yourself to the tape group usually helps"),
            Error::InUse => f.write_str("Another OpenLTO program is using the tape drive"),
            Error::Winding => f.write_str("The drive is winding the tape right now. That can take a few minutes, so try again when it's done"),
            Error::TapeChanged => f.write_str("The tape was changed or the drive was reset, so OpenLTO stopped"),
            Error::NotReadOnly(what) => write!(f, "Not sent, because it isn't a read-only command: {what}"),
            Error::Check { opcode, sense } => write!(f, "{}: {sense}", opcode::name(*opcode)),
            Error::Status { opcode, status } => match *status {
                status::BUSY => write!(f, "{}: the drive is busy", opcode::name(*opcode)),
                status::RESERVATION_CONFLICT => write!(f, "{}: another computer or program has reserved the drive", opcode::name(*opcode)),
                s => write!(f, "{}: unexpected status {s:02X}h", opcode::name(*opcode)),
            },
            Error::BadReply(what) => write!(f, "The drive sent an answer OpenLTO doesn't understand: {what}"),
            Error::Unsupported(what) => f.write_str(what),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

/// Something that carries SCSI commands to a drive.
pub trait Transport {
    /// Sends one command and waits for the answer. `Err` means the command wasn't delivered or answered.
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion>;

    /// The largest transfer the system allows in one command, if it says.
    fn max_transfer(&self) -> Option<usize> {
        None
    }

    /// Like [`Transport::execute`], but anything other than good status is an error.
    fn run(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<usize> {
        let opcode = cdb.first().copied().unwrap_or(0);
        let done = self.execute(cdb, data, timeout)?;
        match (done.status, done.sense) {
            (status::GOOD, _) => Ok(done.transferred),
            (status::CHECK_CONDITION, Some(sense)) => Err(Error::Check { opcode, sense }),
            (status, _) => Err(Error::Status { opcode, status }),
        }
    }
}

impl<T: Transport + ?Sized> Transport for Box<T> {
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        (**self).execute(cdb, data, timeout)
    }
    fn max_transfer(&self) -> Option<usize> {
        (**self).max_transfer()
    }
}

/// Overwrites a secret that nobody needs anymore. Plain writing could be left out by the compiler, since nobody reads it.
pub fn wipe(bytes: &mut [u8]) {
    for b in bytes {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

/// Text from a fixed-width SCSI field: padding and unprintable bytes removed.
pub fn text(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end].iter().map(|&b| if (0x20..0x7F).contains(&b) { b as char } else { ' ' }).collect::<String>().trim().to_string()
}
