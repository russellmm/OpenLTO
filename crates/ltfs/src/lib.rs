//! LTFS, the open tape format, written from the SNIA specification version 2.4. Any LTFS program can read what this
//! writes. Section numbers in this crate refer to that document.
//!
//! A volume has two partitions: a small one for the index (the list of files) and a large one for the files. The index
//! is written again after every session, and older ones stay on the tape.

pub mod index;
pub mod label;
pub mod name;
pub mod time;
pub mod volume;
pub mod write;
mod xml;

pub use index::{Dir, Entry, File, Index, Xattr};
pub use time::Time;
pub use volume::{Reader, State, Volume};
pub use write::{format, format_with, name_on_chip, Session, Source, ON_CHIP};

use std::fmt;

/// The version written on new tapes (section 2.1).
pub const VERSION: &str = "2.4.0";

#[derive(Debug)]
pub enum Error {
    Drive(openlto_scsi::Error),
    /// Not an LTFS tape, as far as can be told.
    NotLtfs(String),
    /// LTFS, but something in it is wrong.
    Damaged(String),
    /// One file can't be read, for this reason. The others may be fine.
    Unreadable(String),
    /// Something this tape or the format doesn't allow.
    Refused(String),
    /// The file being backed up couldn't be read, or the restored one couldn't be written.
    File(std::io::Error),
    /// The tape is full. What was being added isn't on it.
    Full,
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Drive(e) => write!(f, "{e}"),
            Error::NotLtfs(why) => write!(f, "This isn't an LTFS tape: {why}"),
            Error::Damaged(what) => write!(f, "The tape's list of files is damaged: {what}"),
            Error::Unreadable(what) => f.write_str(what),
            Error::Refused(why) => f.write_str(why),
            Error::File(e) => write!(f, "{e}"),
            Error::Full => f.write_str("The tape is full"),
        }
    }
}

impl std::error::Error for Error {}

impl From<openlto_scsi::Error> for Error {
    fn from(e: openlto_scsi::Error) -> Self {
        Error::Drive(e)
    }
}

pub(crate) fn damaged<T>(what: impl Into<String>) -> Result<T> {
    Err(Error::Damaged(what.into()))
}

/// Who wrote it, in the form section 7.2 recommends.
pub(crate) fn creator() -> String {
    let platform = if cfg!(windows) { "Windows" } else { "Linux" };
    format!("OpenLTO {} - {platform} - openlto", env!("CARGO_PKG_VERSION"))
}

pub(crate) fn is_uuid(s: &str) -> bool {
    s.len() == 36 && s.bytes().enumerate().all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() })
}
