//! A guard that lets through only commands known to change nothing: no tape movement, no settings, no cleared logs.
//! It lists what's allowed, so a command nobody thought about is refused.

use crate::{opcode::*, Completion, Data, Error, Result, Transport};
use std::time::Duration;

/// Log pages that reading leaves alone. The TapeAlert page (2Eh) isn't here because reading it clears the warnings;
/// page 12h reports the same ones and keeps them. Reading page 11h only resets the drive's note of what this computer has
/// already been told.
const LOG_PAGES: &[u8] = &[0x00, 0x02, 0x03, 0x0C, 0x0D, 0x11, 0x12, 0x14, 0x17, 0x31, 0x3E];

pub struct ReadOnly<T>(T);

impl<T: Transport> ReadOnly<T> {
    pub fn new(inner: T) -> Self {
        ReadOnly(inner)
    }

    /// Past the guard, for a caller with a stricter one of its own.
    pub fn inner(&mut self) -> &mut T {
        &mut self.0
    }

    #[cfg(test)]
    pub(crate) fn into_inner(self) -> T {
        self.0
    }
}

fn check(cdb: &[u8], data: &Data<'_>) -> Result<()> {
    if matches!(data, Data::Out(_)) {
        return Err(Error::NotReadOnly("a command that sends data to the drive"));
    }
    let refuse = |what| Err(Error::NotReadOnly(what));
    let byte = |i: usize| cdb.get(i).copied().unwrap_or(0);
    match byte(0) {
        TEST_UNIT_READY | REQUEST_SENSE | READ_BLOCK_LIMITS | INQUIRY | MODE_SENSE_6 | MODE_SENSE_10 | READ_POSITION
        | REPORT_DENSITY_SUPPORT | READ_ATTRIBUTE => Ok(()),
        LOG_SENSE if byte(1) & 0x01 != 0 => refuse("reading a log and saving it"),
        LOG_SENSE if !LOG_PAGES.contains(&(byte(2) & 0x3F)) || byte(3) != 0 => refuse("a log page that isn't on the safe list"),
        LOG_SENSE => Ok(()),
        other => refuse(name(other)),
    }
}

impl<T: Transport> Transport for ReadOnly<T> {
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        check(cdb, &data)?;
        self.0.execute(cdb, data, timeout)
    }
    fn max_transfer(&self) -> Option<usize> {
        self.0.max_transfer()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Counts what gets through.
    struct Spy(Vec<u8>);
    impl Transport for Spy {
        fn execute(&mut self, cdb: &[u8], _: Data<'_>, _: Duration) -> Result<Completion> {
            self.0.push(cdb[0]);
            Ok(Completion::default())
        }
    }

    #[test]
    fn only_listed_commands_reach_the_drive() {
        let mut t = ReadOnly::new(Spy(vec![]));
        let safe = [0x00, 0x03, 0x05, 0x12, 0x1A, 0x34, 0x44, 0x4D, 0x5A, 0x8C];
        for op in 0..=255u8 {
            let mut cdb = [0u8; 16];
            cdb[0] = op;
            assert_eq!(t.execute(&cdb, Data::None, Duration::ZERO).is_ok(), safe.contains(&op), "command {op:02X}h");
        }
        assert_eq!(t.into_inner().0, safe);
    }

    #[test]
    fn logs_that_change_when_read_are_refused() {
        let mut t = ReadOnly::new(Spy(vec![]));
        let mut log = |b1: u8, b2: u8, b3: u8| t.execute(&[LOG_SENSE, b1, b2, b3, 0, 0, 0, 0, 0, 0], Data::None, Duration::ZERO).is_ok();
        assert!(log(0, 0x40 | 0x12, 0));
        assert!(!log(0, 0x40 | 0x2E, 0), "reading TapeAlert clears it");
        assert!(!log(1, 0x40 | 0x12, 0), "saving parameters");
        assert!(!log(0, 0x40 | 0x12, 1), "unknown subpage");
    }

    #[test]
    fn nothing_can_be_sent_to_the_drive() {
        let mut t = ReadOnly::new(Spy(vec![]));
        assert!(t.execute(&[INQUIRY, 0, 0, 0, 1, 0], Data::Out(&[1]), Duration::ZERO).is_err());
        assert!(t.into_inner().0.is_empty());
    }
}
