//! Watching the drive's temperature during a long job.
//!
//! A drive does one thing at a time, so whoever writes or reads the tape has to ask in between.

use crate::LogPage;
use openlto_scsi::{key, opcode, status, Completion, Data, Result, Transport};
use std::time::{Duration, Instant};

/// HP's example drive reads 22 °C more than the room after an hour of writing, in a room that may be up to 35 °C.
pub const TOO_HOT: u64 = 57;

const EVERY: Duration = Duration::from_secs(30);

/// Gets the temperature in °C.
pub type Tell = Box<dyn FnMut(u64) + Send>;

/// Asks the drive for its temperature between two blocks, before the first one and every 30 seconds after that.
pub struct Watched<T> {
    link: T,
    tell: Tell,
    every: Duration,
    asked: Option<Instant>,
    /// Not every drive says how warm it is.
    silent: bool,
}

impl<T: Transport> Watched<T> {
    pub fn new(link: T, tell: Tell) -> Self {
        Watched { link, tell, every: EVERY, asked: None, silent: false }
    }

    /// A drive reports a block it couldn't write with whatever it's asked next. So if it has news instead of an answer,
    /// that's given back, for whoever sent the command that would have come next. It wasn't sent then. Anything that's only
    /// about the question must never be given back: the block would seem to be written.
    fn look(&mut self) -> Result<Option<Completion>> {
        let mut page = [0u8; 64];
        let ask = [opcode::LOG_SENSE, 0, 0x40 | 0x0D, 0, 0, 0, 0, 0, page.len() as u8, 0];
        let c = self.link.execute(&ask, Data::In(&mut page), Duration::from_secs(60))?;
        if c.sense.is_some_and(|s| s.deferred || s.key == key::UNIT_ATTENTION) {
            return Ok(Some(Completion { transferred: 0, ..c }));
        }
        self.asked = Some(Instant::now());
        match c.sense {
            _ if c.status == status::GOOD => {}
            // It has an answer, and something to add about how it got it.
            Some(s) if s.key == key::RECOVERED_ERROR => {}
            Some(s) if s.key == key::ILLEGAL_REQUEST => {
                self.silent = true;
                return Ok(None);
            }
            // Busy, or something's wrong. The command that comes next will tell.
            _ => return Ok(None),
        }
        if let Some(t) = LogPage::parse(0x0D, &page[..c.transferred.min(page.len())]).ok().and_then(|p| p.degrees()) {
            (self.tell)(t);
        }
        Ok(None)
    }
}

impl<T: Transport> Transport for Watched<T> {
    fn max_transfer(&self) -> Option<usize> {
        self.link.max_transfer()
    }

    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        let moves_data = matches!(cdb.first(), Some(&opcode::READ_6 | &opcode::WRITE_6));
        if moves_data && !self.silent && self.asked.is_none_or(|t| t.elapsed() >= self.every) {
            if let Some(news) = self.look()? {
                return Ok(news);
            }
        }
        self.link.execute(cdb, data, timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openlto_scsi::virt::{Effect, Fault, Tape, VirtualDrive};
    use openlto_scsi::Sense;
    use std::sync::{Arc, Mutex};

    const SOON: Duration = Duration::from_secs(5);

    #[test]
    fn looks_between_blocks() {
        let dir = std::env::temp_dir().join(format!("openlto-heat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut v = VirtualDrive::new();
        v.insert(Tape::create(&dir, "HEAT", 1_000_000_000).unwrap()).unwrap();
        v.temperature = 44;
        let heard = Arc::new(Mutex::new(vec![]));
        let hear = heard.clone();
        let mut w = Watched::new(v, Box::new(move |t| hear.lock().unwrap().push(t)));
        let write = [opcode::WRITE_6, 0, 0, 0, 4, 0];
        // The news that there's another tape reaches the one who writes, and nothing was written yet.
        let c = w.execute(&write, Data::Out(b"abcd"), SOON).unwrap();
        assert_eq!((c.status, c.transferred, c.sense.unwrap().key), (status::CHECK_CONDITION, 0, key::UNIT_ATTENTION));
        for _ in 0..200 {
            if w.execute(&[opcode::TEST_UNIT_READY, 0, 0, 0, 0, 0], Data::None, SOON).unwrap().status == status::GOOD {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(heard.lock().unwrap().is_empty());
        // Once for both of them, since that's within 30 seconds.
        assert_eq!(w.execute(&write, Data::Out(b"abcd"), SOON).unwrap().status, status::GOOD);
        assert_eq!(w.execute(&write, Data::Out(b"efgh"), SOON).unwrap().status, status::GOOD);
        assert_eq!(*heard.lock().unwrap(), [44]);
        assert_eq!(w.execute(&[opcode::REWIND, 0, 0, 0, 0, 0], Data::None, SOON).unwrap().status, status::GOOD);
        w.every = Duration::ZERO;
        w.link.temperature = 60;
        let mut b = [0u8; 4];
        for expected in [b"abcd", b"efgh"] {
            assert_eq!(w.execute(&[opcode::READ_6, 0, 0, 0, 4, 0], Data::In(&mut b), SOON).unwrap().status, status::GOOD);
            assert_eq!(&b, expected);
        }
        assert_eq!(*heard.lock().unwrap(), [44, 60, 60]);
        drop(w);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Whatever the drive says about its temperature, a block is written, or whoever writes it hears that it wasn't.
    #[test]
    fn an_odd_answer_costs_no_block() {
        let dir = std::env::temp_dir().join(format!("openlto-heat-odd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut v = VirtualDrive::new();
        v.insert(Tape::create(&dir, "HEAT", 1_000_000_000).unwrap()).unwrap();
        let mut w = Watched::new(v, Box::new(|_| {}));
        w.every = Duration::ZERO;
        let mut d = crate::Drive::new(w);
        let (mut w, _) = crate::tape::Writer::begin(&mut d, "HEAT").unwrap();
        w.append_to(0).unwrap();
        let late = |k| Sense { deferred: true, ..Sense::new(k, 0x0C, 0) };
        let now = |k| Sense::new(k, 0x5D, 0);
        let mut written = 0;
        for (sense, fine) in [(now(key::RECOVERED_ERROR), true), (now(key::HARDWARE_ERROR), true), (late(key::MEDIUM_ERROR), false), (late(key::RECOVERED_ERROR), false), (now(key::NOT_READY), true)] {
            w.drive().link.link.fail(Fault { opcode: opcode::LOG_SENSE, after: 0, effect: Effect::Refuse(sense) });
            let said = w.write(b"block");
            assert_eq!(said.is_ok(), fine, "{sense:?}: {said:?}");
            written += fine as u64;
            assert_eq!(w.drive().position().unwrap().block, written, "{sense:?}");
            w.append_to(0).unwrap();
        }
        drop(d);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
