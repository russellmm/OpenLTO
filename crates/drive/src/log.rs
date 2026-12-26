//! Log pages: numbered values the drive keeps about itself and the loaded tape.

use crate::{big_endian, Alert};
use openlto_scsi::{text, Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogPage {
    pub page: u8,
    pub values: Vec<(u16, Vec<u8>)>,
}

impl LogPage {
    pub fn parse(page: u8, b: &[u8]) -> Result<LogPage> {
        let Some(&[code, _, h, l]) = b.first_chunk::<4>() else { return Err(Error::BadReply("the log is too short")) };
        if code & 0x3F != page {
            return Err(Error::BadReply("it sent a different log than the one asked for"));
        }
        let end = (4 + u16::from_be_bytes([h, l]) as usize).min(b.len());
        let mut rest = &b[4..end];
        let mut values = vec![];
        while let Some(&[h, l, _, len]) = rest.first_chunk::<4>() {
            let Some(value) = rest.get(4..4 + len as usize) else { break };
            values.push((u16::from_be_bytes([h, l]), value.to_vec()));
            rest = &rest[4 + len as usize..];
        }
        Ok(LogPage { page, values })
    }

    fn get(&self, code: u16) -> Option<&[u8]> {
        self.values.iter().find(|(c, _)| *c == code).map(|(_, v)| v.as_slice())
    }

    /// A counter. All bits set means the drive doesn't know.
    pub fn number(&self, code: u16) -> Option<u64> {
        let v = self.get(code)?;
        if v.iter().all(|&b| b == 0xFF) {
            return None;
        }
        big_endian(v)
    }

    /// From the temperature page: °C, in the second of two bytes. FFh there means that the drive can't tell.
    pub fn degrees(&self) -> Option<u64> {
        match self.get(0)? {
            [_, 0xFF] => None,
            [_, t] => Some(*t as u64),
            _ => None,
        }
    }

    /// From the page with the warnings: one bit for each, the first one in front.
    pub fn alerts(&self) -> Option<Vec<Alert>> {
        let flags = u64::from_be_bytes(self.get(0)?.try_into().ok()?);
        Some((1..=64).filter(|n| flags >> (64 - n) & 1 == 1).map(Alert).collect())
    }

    pub fn text(&self, code: u16) -> Option<String> {
        self.get(code).map(text).filter(|s| !s.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values() {
        let b = [0x14, 0, 0, 18, 0, 0, 3, 4, 0, 0, 1, 2, 0, 8, 3, 2, 0xFF, 0xFF, 0, 0x40, 3, 0];
        let p = LogPage::parse(0x14, &b).unwrap();
        assert_eq!((p.number(0), p.number(8), p.number(9), p.text(0x40)), (Some(258), None, None, None));
    }

    #[test]
    fn degrees() {
        let page = |t: u8| LogPage::parse(0x0D, &[0x0D, 0, 0, 6, 0, 0, 3, 2, 0, t]).unwrap().degrees();
        assert_eq!((page(44), page(0xFF)), (Some(44), None));
        assert_eq!(LogPage::parse(0x0D, &[0x0D, 0, 0, 0]).unwrap().degrees(), None);
    }

    #[test]
    fn alerts() {
        let page = |flags: &[u8]| LogPage::parse(0x12, &[&[0x12, 0, 0, 4 + flags.len() as u8, 0, 0, 3, flags.len() as u8], flags].concat()).unwrap().alerts();
        assert_eq!(page(&[0; 8]), Some(vec![]));
        assert_eq!(page(&[0x80, 0, 0, 0, 0x10, 0, 0, 1]), Some(vec![Alert(1), Alert(36), Alert(64)]));
        assert_eq!(page(&[0; 4]), None);
    }

    #[test]
    fn damaged_logs_never_panic() {
        let b = [0x14, 0, 0, 12, 0, 0, 3, 4, 0, 0, 1, 2, 0, 1, 3, 200];
        for cut in 0..b.len() {
            let _ = LogPage::parse(0x14, &b[..cut]);
        }
        assert!(LogPage::parse(0x17, &b).is_err());
    }
}
