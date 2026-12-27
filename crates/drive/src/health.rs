//! What a job was like for a tape: the drive's error counters before and after it.

use crate::speed::redone;
use crate::{Cartridge, Drive, LogPage};
use openlto_scsi::Transport;

/// What the drive had counted at some point. It only reads the drive's memory, and what the drive won't say is left out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counters {
    writing: Option<LogPage>,
    reading: Option<LogPage>,
    tape: Option<LogPage>,
    device: Option<LogPage>,
}

/// What happened in between. Nothing where the drive didn't say.
#[derive(Debug, Clone, Default)]
pub struct Wear {
    /// Data sets written and read.
    pub sets_written: u64,
    pub sets_read: u64,
    /// Pieces written twice for each data set, out of 192.
    pub rewrites: Option<f64>,
    pub write_retries: Option<u64>,
    pub read_retries: Option<u64>,
    /// Data sets read more than once.
    pub read_again: Option<u64>,
    /// Stronger corrections for every 1,000 data sets read.
    pub corrections: Option<f64>,
    /// Data that couldn't be written or read at all.
    pub failed: Option<u64>,
    /// From the tape's chip, over its whole life. The chip may only count this job when the tape comes out.
    pub loads: Option<u64>,
    pub written_mb: Option<u64>,
    pub read_mb: Option<u64>,
    /// Bytes it was given to write, and what was left of them after compressing. With the tape's lists of files.
    pub given: Option<u64>,
    pub left: Option<u64>,
    /// The tape was too hot in a drive at some point.
    pub was_too_hot: Option<bool>,
}

impl Counters {
    /// The pages that tell how it's going during a job.
    pub(crate) const LIVE: [u8; 3] = [0x02, 0x03, 0x17];

    pub(crate) fn keep(&mut self, page: LogPage) {
        match page.page {
            0x02 => self.writing = Some(page),
            0x03 => self.reading = Some(page),
            0x17 => self.tape = Some(page),
            0x0C => self.device = Some(page),
            _ => {}
        }
    }

    /// What happened from here until `now`, without what only the tape's chip knows.
    pub fn until(&self, now: &Counters) -> Option<Wear> {
        let more = |a: &Option<LogPage>, b: &Option<LogPage>, id| Some(b.as_ref()?.number(id)?.saturating_sub(a.as_ref()?.number(id)?));
        let write = |id| more(&self.writing, &now.writing, id);
        let read = |id| more(&self.reading, &now.reading, id);
        let tape = |id| more(&self.tape, &now.tape, id);
        let device = |id| more(&self.device, &now.device, id);
        now.writing.as_ref()?;
        let sets_read = read(5).unwrap_or(0);
        Some(Wear {
            sets_written: write(5).unwrap_or(0),
            sets_read,
            rewrites: self.writing.as_ref().zip(now.writing.as_ref()).and_then(|(a, b)| redone(a, b)),
            write_retries: tape(0x03),
            read_retries: tape(0x08),
            read_again: read(3).filter(|_| sets_read > 0),
            corrections: read(4).filter(|_| sets_read > 0).map(|n| n as f64 * 1000.0 / sets_read as f64),
            failed: match (tape(0x04), tape(0x09)) {
                (None, None) => None,
                (w, r) => Some(w.unwrap_or(0) + r.unwrap_or(0)),
            },
            given: device(0),
            left: device(1),
            was_too_hot: now.tape.as_ref().and_then(|t| t.number(0x82)).map(|n| n != 0),
            ..Wear::default()
        })
    }
}

pub fn counters<T: Transport>(d: &mut Drive<T>) -> Counters {
    // A drive that's gone doesn't answer the other questions either.
    let Ok(writing) = d.log(0x02) else { return Counters::default() };
    Counters { writing: Some(writing), reading: d.log(0x03).ok(), tape: d.log(0x17).ok(), device: d.log(0x0C).ok() }
}

pub fn since<T: Transport>(d: &mut Drive<T>, before: &Counters) -> Option<Wear> {
    let wear = before.until(&counters(d))?;
    let chip = d.attributes(0).map(|c| Cartridge::from_chip(&c)).unwrap_or_default();
    Some(Wear { loads: chip.loads, written_mb: chip.written_mb, read_mb: chip.read_mb, ..wear })
}
