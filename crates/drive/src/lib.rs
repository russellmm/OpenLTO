//! Talking to a tape drive: asking it questions, and reading and writing the tape. Only [`tape::Writer`] can change a tape.
//! Layouts are from the HP LTO-6 reference manual, volume 3.

pub mod alerts;
pub mod chip;
pub mod cleaning;
pub mod crypt;
pub mod health;
pub mod heat;
pub mod log;
pub mod report;
pub mod speed;
pub mod tape;
pub mod trial;

pub use alerts::{Alert, Severity};
pub use cleaning::Need;
pub use log::LogPage;
pub use report::{status, Cartridge, Contents, Report};

use openlto_scsi::{key, opcode::*, text, Data, Error, Result, Transport};
use std::time::Duration;

/// Everything asked here is answered from the drive's memory, so a minute is generous.
const TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Identity {
    pub vendor: String,
    pub product: String,
    pub firmware: String,
    pub serial: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Ready,
    Empty,
    GettingReady,
    CleaningTape,
    /// The drive's own words.
    Problem(String),
}

/// A tape generation the drive can handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Density {
    pub code: u8,
    pub name: String,
    pub writable: bool,
    /// Millions of bytes, before compression.
    pub capacity_mb: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub partition: u32,
    pub block: u64,
    pub filemarks: u64,
}

/// One value from the cartridge's memory chip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    pub id: u16,
    /// 0 for binary, 1 for plain ASCII, 2 for text in any language. The drive insists on it when a value is changed.
    pub format: u8,
    pub value: Vec<u8>,
}

pub struct Drive<T> {
    link: T,
    /// The drive said a tape was inserted or the drive was reset since this was last cleared. Anything remembered about
    /// the tape is out of date.
    pub changed: bool,
    /// The tape is where [`tape::Writer`] put it for writing, and nothing has moved it since.
    may_write_here: bool,
    /// The tape is at the end of the data: it was sent there, or something was just written, and nothing has moved it since.
    at_end: bool,
}

impl<T: Transport> Drive<T> {
    pub fn new(link: T) -> Self {
        Drive { link, changed: false, may_write_here: false, at_end: false }
    }

    pub fn max_transfer(&self) -> Option<usize> {
        self.link.max_transfer()
    }

    /// Sends a question. A drive reports news ("a tape was inserted", "I was reset") by failing the next command once,
    /// so those are noted and the question is asked again.
    fn ask(&mut self, cdb: &[u8], reply: &mut [u8]) -> Result<usize> {
        for _ in 0..4 {
            let data = if reply.is_empty() { Data::None } else { Data::In(&mut *reply) };
            match self.link.run(cdb, data, TIMEOUT) {
                Err(Error::Check { sense, .. }) if sense.key == key::UNIT_ATTENTION => {
                    self.changed |= matches!(sense.asc, 0x28 | 0x29);
                }
                other => return other,
            }
        }
        Err(Error::BadReply("it kept reporting that something had changed"))
    }

    fn ask_for(&mut self, cdb: &[u8], len: usize) -> Result<Vec<u8>> {
        let mut b = vec![0; len];
        let n = self.ask(cdb, &mut b)?;
        b.truncate(n);
        Ok(b)
    }

    pub fn identify(&mut self) -> Result<Identity> {
        let b = self.ask_for(&[INQUIRY, 0, 0, 0, 96, 0], 96)?;
        if b.len() < 36 {
            return Err(Error::BadReply("the inquiry data is too short"));
        }
        if b[0] & 0x1F != 1 {
            return Err(Error::Unsupported("This device isn't a tape drive".into()));
        }
        // A drive that won't give its serial number is odd, but usable.
        let serial = match self.ask_for(&[INQUIRY, 1, 0x80, 0, 64, 0], 64) {
            Ok(s) if s.len() > 4 => text(&s[4..s.len().min(4 + s[3] as usize)]),
            Ok(_) | Err(Error::Check { .. }) => String::new(),
            Err(e) => return Err(e),
        };
        Ok(Identity { vendor: text(&b[8..16]), product: text(&b[16..32]), firmware: text(&b[32..36]), serial })
    }

    pub fn state(&mut self) -> Result<State> {
        match self.ask(&[TEST_UNIT_READY, 0, 0, 0, 0, 0], &mut []) {
            Ok(_) => Ok(State::Ready),
            Err(Error::Check { sense, .. }) => Ok(match (sense.key, sense.asc, sense.ascq) {
                _ if sense.no_medium() => State::Empty,
                (_, 0x04, 0x01) => State::GettingReady,
                (_, 0x30, 0x03) => State::CleaningTape,
                _ => State::Problem(sense.to_string()),
            }),
            Err(e) => Err(e),
        }
    }

    /// Smallest and largest block the drive accepts, in bytes.
    pub fn block_limits(&mut self) -> Result<(u32, u32)> {
        let b = self.ask_for(&[READ_BLOCK_LIMITS, 0, 0, 0, 0, 0], 6)?;
        match b[..] {
            [_, h, m, l, a, b] => Ok((u32::from_be_bytes([0, 0, a, b]), u32::from_be_bytes([0, h, m, l]))),
            _ => Err(Error::BadReply("the block limits are too short")),
        }
    }

    /// Tape generations the drive supports, or only the loaded tape's.
    pub fn densities(&mut self, loaded_tape: bool) -> Result<Vec<Density>> {
        let b = self.ask_for(&[REPORT_DENSITY_SUPPORT, loaded_tape as u8, 0, 0, 0, 0, 0, 0x04, 0, 0], 1024)?;
        // It says how long the list is, without these two bytes. Each entry is 52 bytes.
        let end = b.first_chunk::<2>().map_or(0, |n| 2 + u16::from_be_bytes(*n) as usize).min(b.len());
        Ok(b.get(4..end).unwrap_or(&[]).as_chunks::<52>().0.iter().map(|d| Density {
            code: d[0],
            name: text(&d[32..52]),
            writable: d[2] & 0x80 != 0,
            capacity_mb: u32::from_be_bytes([d[12], d[13], d[14], d[15]]),
        }).collect())
    }

    pub fn write_protected(&mut self) -> Result<bool> {
        // Page 0Fh (compression) is asked for because every LTO drive has it. Only the header matters here.
        let b = self.ask_for(&[MODE_SENSE_10, 0x08, 0x0F, 0, 0, 0, 0, 0, 64, 0], 64)?;
        b.get(3).map(|b| b & 0x80 != 0).ok_or(Error::BadReply("the mode data is too short"))
    }

    /// Whether the drive compresses what's written.
    pub fn compression(&mut self) -> Result<bool> {
        let b = self.ask_for(&[MODE_SENSE_10, 0x08, 0x0F, 0, 0, 0, 0, 0, 64, 0], 64)?;
        match b.get(8..11) {
            Some([page, _, how]) if page & 0x3F == 0x0F => Ok(how & 0x80 != 0),
            _ => Err(Error::BadReply("the compression page is missing")),
        }
    }

    pub fn position(&mut self) -> Result<Position> {
        let b = self.ask_for(&[READ_POSITION, 0x06, 0, 0, 0, 0, 0, 0, 0, 0], 32)?;
        if b.len() < 24 {
            return Err(Error::BadReply("the position is too short"));
        }
        if b[0] & 0x0C != 0 {
            return Err(Error::BadReply("the drive doesn't know where the tape is"));
        }
        let n = |i: usize| u64::from_be_bytes(b[i..i + 8].try_into().unwrap());
        Ok(Position { partition: u32::from_be_bytes([b[4], b[5], b[6], b[7]]), block: n(8), filemarks: n(16) })
    }

    pub fn log(&mut self, page: u8) -> Result<LogPage> {
        let len = 0x2000u16;
        let [h, l] = len.to_be_bytes();
        // 40h asks for the current totals.
        let b = self.ask_for(&[LOG_SENSE, 0, 0x40 | page, 0, 0, 0, 0, h, l, 0], len as usize)?;
        LogPage::parse(page, &b)
    }

    /// Warnings the drive has raised. Uses the page that leaves them in place, not the one that clears them.
    pub fn alerts(&mut self) -> Result<Vec<Alert>> {
        let flags = self.log(0x12)?.number(0).ok_or(Error::BadReply("the warnings are missing"))?;
        Ok((1..=64).filter(|n| flags >> (64 - n) & 1 == 1).map(Alert).collect())
    }

    /// The number on the chip that goes up when something is written. It's asked for by its own name, because that's what
    /// obliges a drive to give the next write a new number (LTFS specification, section 10.1).
    ///
    /// Winding away after writing raises it once more, since the drive only then marks the end of the data.
    pub fn change_counter(&mut self) -> Result<Vec<u8>> {
        let len = 64u32;
        let mut cdb = [0u8; 16];
        (cdb[0], cdb[9]) = (READ_ATTRIBUTE, 0x09);
        cdb[10..14].copy_from_slice(&len.to_be_bytes());
        let b = self.ask_for(&cdb, len as usize)?;
        Ok(parse_attributes(&b).into_iter().find(|a| a.id == 0x0009).map(|a| a.value).unwrap_or_default())
    }

    /// Everything on the cartridge's memory chip for one partition.
    pub fn attributes(&mut self, partition: u8) -> Result<Vec<Attribute>> {
        let len = 0x4000u32;
        let mut cdb = [0u8; 16];
        (cdb[0], cdb[7]) = (READ_ATTRIBUTE, partition);
        cdb[10..14].copy_from_slice(&len.to_be_bytes());
        let b = self.ask_for(&cdb, len as usize)?;
        Ok(parse_attributes(&b))
    }
}

/// The entries in the answer to a question about the cartridge's chip.
pub fn parse_attributes(b: &[u8]) -> Vec<Attribute> {
    let Some(head) = b.first_chunk::<4>() else { return vec![] };
    let end = (u32::from_be_bytes(*head) as usize).saturating_add(4).min(b.len());
    let mut rest = &b[4..end];
    let mut found = vec![];
    while let Some(&[i, d, flags, h, l]) = rest.first_chunk::<5>() {
        let len = u16::from_be_bytes([h, l]) as usize;
        let Some(value) = rest.get(5..5 + len) else { break };
        found.push(Attribute { id: u16::from_be_bytes([i, d]), format: flags & 3, value: value.to_vec() });
        rest = &rest[5 + len..];
    }
    found
}

impl Attribute {
    pub fn text(&self) -> String {
        text(&self.value)
    }

    pub fn number(&self) -> Option<u64> {
        big_endian(&self.value)
    }
}

/// A number of 1 to 8 bytes.
fn big_endian(b: &[u8]) -> Option<u64> {
    (1..=8).contains(&b.len()).then(|| b.iter().fold(0, |n, &b| n << 8 | b as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damaged_attributes_never_panic() {
        let mut good = vec![0, 0, 0, 13, 0x04, 0x01, 0x81, 0, 3];
        good.extend(b"abc");
        good.extend([0x00, 0x03, 0x80, 0, 0]);
        assert_eq!(parse_attributes(&good).len(), 2);
        assert_eq!(parse_attributes(&good)[0].text(), "abc");
        for cut in 0..good.len() {
            parse_attributes(&good[..cut]);
        }
        parse_attributes(&[0xFF; 100]);
    }
}
