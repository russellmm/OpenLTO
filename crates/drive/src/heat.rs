//! Watching the drive's temperature and its warnings during a long job.
//!
//! A drive does one thing at a time, so whoever writes or reads the tape has to ask in between.

use crate::{Alert, LogPage};
use openlto_scsi::{key, opcode, status, Completion, Data, Result, Transport};
use std::time::{Duration, Instant};

/// Time to end the job. HP doesn't say when an LTO-6 drive is too hot. It wants the sensor of an LTO-5 drive below 65 °C, and
/// in its LTO-6 manual, a drive reads 22 °C more than the room after an hour of writing, in a room of up to 35 °C.
pub const TOO_HOT: u64 = 57;

/// Time for more air.
pub const TOO_WARM: u64 = 55;

/// Below this, it isn't the heat that the drive warns about when it raises [`Alert::TEMPERATURE`].
pub const COLD: u64 = 20;

const EVERY: Duration = Duration::from_secs(30);

/// What the drive said about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    /// How warm it is, in °C.
    Degrees(u64),
    /// All its warnings right now, and none if everything is fine.
    Alerts(Vec<Alert>),
}

pub type Tell = Box<dyn FnMut(Heard) + Send>;

/// The pages it asks for. Reading them doesn't change anything, not even the warnings.
const PAGES: [u8; 2] = [0x0D, 0x12];

/// Asks the drive how it is between two blocks, before the first one and every 30 seconds after that. And once more at the
/// end, since some warnings are gone when the tape comes out.
pub struct Watched<T: Transport> {
    link: T,
    tell: Tell,
    every: Duration,
    asked: Option<Instant>,
    /// Not every drive knows all pages.
    silent: [bool; PAGES.len()],
}

impl<T: Transport> Watched<T> {
    pub fn new(link: T, tell: Tell) -> Self {
        Watched { link, tell, every: EVERY, asked: None, silent: [false; PAGES.len()] }
    }

    fn look(&mut self) -> Result<Option<Completion>> {
        for n in 0..PAGES.len() {
            if self.silent[n] {
                continue;
            }
            if let Some(news) = self.ask(n, Duration::from_secs(60))? {
                return Ok(Some(news));
            }
        }
        Ok(None)
    }

    /// A drive reports a block it couldn't write with whatever it's asked next. So if it has news instead of an answer,
    /// that's given back, for whoever sent the command that would have come next. It wasn't sent then. Anything that's only
    /// about the question must never be given back: the block would seem to be written.
    fn ask(&mut self, n: usize, patience: Duration) -> Result<Option<Completion>> {
        let mut page = [0u8; 64];
        let ask = [opcode::LOG_SENSE, 0, 0x40 | PAGES[n], 0, 0, 0, 0, 0, page.len() as u8, 0];
        let c = self.link.execute(&ask, Data::In(&mut page), patience)?;
        if c.sense.is_some_and(|s| s.deferred || s.key == key::UNIT_ATTENTION) {
            return Ok(Some(Completion { transferred: 0, ..c }));
        }
        self.asked = Some(Instant::now());
        match c.sense {
            _ if c.status == status::GOOD => {}
            // It has an answer, and something to add about how it got it.
            Some(s) if s.key == key::RECOVERED_ERROR => {}
            Some(s) if s.key == key::ILLEGAL_REQUEST => {
                self.silent[n] = true;
                return Ok(None);
            }
            // Busy, or something's wrong. The command that comes next will tell.
            _ => return Ok(None),
        }
        let said = LogPage::parse(PAGES[n], &page[..c.transferred.min(page.len())]).ok();
        let heard = said.and_then(|p| if n == 0 { p.degrees().map(Heard::Degrees) } else { p.alerts().map(Heard::Alerts) });
        if let Some(heard) = heard {
            (self.tell)(heard);
        }
        Ok(None)
    }
}

impl<T: Transport> Drop for Watched<T> {
    fn drop(&mut self) {
        // By now, whatever was written is on the tape, or whoever wrote it knows that it isn't.
        if !self.silent[1] && !std::thread::panicking() {
            let _ = self.ask(1, Duration::from_secs(10));
        }
    }
}

impl<T: Transport> Transport for Watched<T> {
    fn max_transfer(&self) -> Option<usize> {
        self.link.max_transfer()
    }

    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        let moves_data = matches!(cdb.first(), Some(&opcode::READ_6 | &opcode::WRITE_6));
        if moves_data && self.silent.contains(&false) && self.asked.is_none_or(|t| t.elapsed() >= self.every) {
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
        let (warm, fine) = (Heard::Degrees, Heard::Alerts(vec![]));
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
        assert_eq!(*heard.lock().unwrap(), [warm(44), fine.clone()]);
        assert_eq!(w.execute(&[opcode::REWIND, 0, 0, 0, 0, 0], Data::None, SOON).unwrap().status, status::GOOD);
        w.every = Duration::ZERO;
        w.link.temperature = 60;
        let mut b = [0u8; 4];
        for expected in [b"abcd", b"efgh"] {
            assert_eq!(w.execute(&[opcode::READ_6, 0, 0, 0, 4, 0], Data::In(&mut b), SOON).unwrap().status, status::GOOD);
            assert_eq!(&b, expected);
        }
        assert_eq!(heard.lock().unwrap()[2..], [warm(60), fine.clone(), warm(60), fine]);
        // A warning that comes at the very end is heard, too, and stays for others who ask.
        heard.lock().unwrap().clear();
        w.link.set_alert(4);
        drop(w);
        assert_eq!(*heard.lock().unwrap(), [Heard::Alerts(vec![Alert(4)])]);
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
        let odd = [(now(key::RECOVERED_ERROR), true), (now(key::HARDWARE_ERROR), true), (late(key::MEDIUM_ERROR), false), (late(key::RECOVERED_ERROR), false), (now(key::NOT_READY), true)];
        // About the temperature, and then about the warnings.
        for (after, (sense, fine)) in odd.into_iter().flat_map(|o| [(0, o), (1, o)]) {
            w.drive().link.link.fail(Fault { opcode: opcode::LOG_SENSE, after, effect: Effect::Refuse(sense) });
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
