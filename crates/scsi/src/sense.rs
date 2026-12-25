//! Sense data: the drive's explanation when it doesn't answer "good".

use std::fmt;

pub mod key {
    pub const NO_SENSE: u8 = 0x0;
    pub const RECOVERED_ERROR: u8 = 0x1;
    pub const NOT_READY: u8 = 0x2;
    pub const MEDIUM_ERROR: u8 = 0x3;
    pub const HARDWARE_ERROR: u8 = 0x4;
    pub const ILLEGAL_REQUEST: u8 = 0x5;
    pub const UNIT_ATTENTION: u8 = 0x6;
    pub const DATA_PROTECT: u8 = 0x7;
    pub const BLANK_CHECK: u8 = 0x8;
    pub const ABORTED_COMMAND: u8 = 0xB;
    pub const VOLUME_OVERFLOW: u8 = 0xD;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sense {
    pub key: u8,
    pub asc: u8,
    pub ascq: u8,
    pub filemark: bool,
    pub end_of_medium: bool,
    pub wrong_length: bool,
    /// It's about an earlier command, whose data the drive had already accepted.
    pub deferred: bool,
    /// Usually what was asked for minus what was done.
    pub information: Option<i64>,
}

impl Sense {
    pub fn new(key: u8, asc: u8, ascq: u8) -> Self {
        Sense { key, asc, ascq, ..Default::default() }
    }

    pub fn is(&self, key: u8, asc: u8, ascq: u8) -> bool {
        (self.key, self.asc, self.ascq) == (key, asc, ascq)
    }

    pub fn no_medium(&self) -> bool {
        self.key == key::NOT_READY && self.asc == 0x3A
    }

    /// Reads fixed (70h, 71h) or descriptor (72h, 73h) sense data.
    pub fn parse(raw: &[u8]) -> Option<Sense> {
        let at = |i: usize| raw.get(i).copied().unwrap_or(0);
        let flags = |s: &mut Sense, b: u8| {
            s.filemark = b & 0x80 != 0;
            s.end_of_medium = b & 0x40 != 0;
            s.wrong_length = b & 0x20 != 0;
        };
        match raw.first()? & 0x7F {
            0x70 | 0x71 => {
                let mut s = Sense::new(at(2) & 0x0F, at(12), at(13));
                flags(&mut s, at(2));
                s.deferred = at(0) & 0x7F == 0x71;
                if at(0) & 0x80 != 0 && raw.len() >= 7 {
                    s.information = Some(i32::from_be_bytes([at(3), at(4), at(5), at(6)]) as i64);
                }
                Some(s)
            }
            0x72 | 0x73 => {
                let mut s = Sense::new(at(1) & 0x0F, at(2), at(3));
                s.deferred = at(0) & 0x7F == 0x73;
                let mut rest = raw.get(8..raw.len().min(8 + at(7) as usize)).unwrap_or(&[]);
                while let [kind, len, ..] = *rest {
                    let end = (2 + len as usize).min(rest.len());
                    let body = &rest[..end];
                    match kind {
                        0x00 if body.len() >= 12 && body[2] & 0x80 != 0 => {
                            s.information = Some(i64::from_be_bytes(body[4..12].try_into().ok()?));
                        }
                        0x04 if body.len() >= 4 => flags(&mut s, body[3]),
                        _ => {}
                    }
                    rest = &rest[end..];
                }
                Some(s)
            }
            _ => None,
        }
    }

    /// Fixed-format bytes, for the virtual drive.
    pub fn to_fixed(&self) -> [u8; 18] {
        let mut b = [0u8; 18];
        b[0] = 0x70 | self.deferred as u8;
        b[2] = self.key | (self.filemark as u8) << 7 | (self.end_of_medium as u8) << 6 | (self.wrong_length as u8) << 5;
        if let Some(n) = self.information {
            b[0] |= 0x80;
            b[3..7].copy_from_slice(&(n as i32).to_be_bytes());
        }
        b[7] = 10;
        b[12] = self.asc;
        b[13] = self.ascq;
        b
    }
}

impl fmt::Display for Sense {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let known = match (self.key, self.asc, self.ascq) {
            (_, 0x3A, _) => "there's no tape in the drive",
            (_, 0x04, 0x01) => "the drive is getting ready",
            (_, 0x04, _) => "the drive isn't ready",
            (_, 0x28, _) => "a tape was just inserted",
            (_, 0x29, _) => "the drive was just turned on or reset",
            (_, 0x2A, _) => "the drive's settings were changed by another program",
            (_, 0x20, 0x00) => "the drive doesn't support this command",
            (_, 0x24, 0x00) | (_, 0x26, _) => "the drive rejected part of the request",
            (_, 0x27, _) => "the tape is write-protected",
            (_, 0x30, 0x03) => "a cleaning cartridge is loaded",
            (_, 0x30, _) => "this cartridge doesn't work in this drive",
            (_, 0x74, 0x01 | 0x02) => "the tape is encrypted, and the drive doesn't have the key",
            (_, 0x74, 0x03) => "the tape is encrypted with another key",
            (_, 0x74, _) => "the drive had a problem with encryption",
            (key::DATA_PROTECT, ..) => "the drive refused to overwrite the tape",
            (key::BLANK_CHECK, ..) => "end of the recorded data",
            (key::VOLUME_OVERFLOW, ..) => "the tape is full",
            (key::MEDIUM_ERROR, ..) => "the tape couldn't be read or written here",
            (key::HARDWARE_ERROR, ..) => "the drive reported a hardware fault",
            (key::NO_SENSE, 0x00, 0x01) => "filemark reached",
            (key::NO_SENSE, 0x00, 0x02) => "the end of the tape is near",
            _ => "the drive reported a problem",
        };
        write!(f, "{known} (sense {:X}/{:02X}/{:02X})", self.key, self.asc, self.ascq)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_sense_survives_a_round_trip() {
        let s = Sense { filemark: true, information: Some(-3), ..Sense::new(0, 0, 1) };
        assert_eq!(Sense::parse(&s.to_fixed()), Some(s));
    }

    #[test]
    fn descriptor_sense() {
        let mut raw = vec![0x72, 0x08, 0x00, 0x05, 0, 0, 0, 16];
        raw.extend([0x00, 0x0A, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 7]);
        raw.extend([0x04, 0x02, 0x00, 0x40]);
        let s = Sense::parse(&raw).unwrap();
        assert!(s.is(key::BLANK_CHECK, 0, 5) && s.end_of_medium && !s.filemark);
        assert_eq!(s.information, Some(7));
    }

    #[test]
    fn short_or_strange_sense_never_panics() {
        for first in 0..=255u8 {
            for len in 0..24 {
                let mut raw = vec![0xFFu8; len];
                if let Some(b) = raw.first_mut() {
                    *b = first;
                }
                let _ = Sense::parse(&raw);
            }
        }
    }
}
