//! The temperature of an LSI SAS2 card, such as the SAS2308.
//!
//! The card's own firmware is asked, through its Windows driver, in the "MPI 2" message format LSI uses. Exactly three
//! messages exist here: what are you, how long is IO Unit Page 7, and read it. The page is read-only by definition, and
//! nothing in this file can build a message that changes a setting.

use crate::{Cards, Error, Result, Temperatures};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const FACTS: u8 = 0x03;
const CONFIG: u8 = 0x04;
const ACTION_HEADER: u8 = 0;
const ACTION_READ: u8 = 1;
const PAGE: u8 = 7;
/// Room the driver needs for the message, the card's reply and error details.
const ROOM: usize = 128 + 256;

/// Waits only so long for an answer, and doesn't ask again while a question is still open. On 2026-12-23, a card that had
/// just lost its drive never answered, and whoever asks such a card hangs with it.
pub(crate) struct Patient {
    limit: Duration,
    /// Within this time, the last answer is good enough.
    fresh: Duration,
    last: Mutex<Last>,
}

enum Last {
    Never,
    Known(Instant, Cards),
    /// It hasn't answered yet. If it still does, it can be asked again.
    Open(mpsc::Receiver<Result<Cards>>),
}

impl Patient {
    pub(crate) const fn new(limit: Duration, fresh: Duration) -> Self {
        Patient { limit, fresh, last: Mutex::new(Last::Never) }
    }

    pub(crate) fn ask(&self, question: impl FnOnce() -> Result<Cards> + Send + 'static) -> Result<Cards> {
        let silent = || Error::Unsupported("The SAS card hasn't answered since OpenLTO last asked for its temperature".into());
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        match &*last {
            Last::Known(when, cards) if when.elapsed() < self.fresh => return Ok(cards.clone()),
            Last::Open(hear) if matches!(hear.try_recv(), Err(mpsc::TryRecvError::Empty)) => return Err(silent()),
            _ => {}
        }
        // Windows can't take back a question that the card's driver holds on to, so another thread waits for it.
        let (tell, hear) = mpsc::channel();
        std::thread::spawn(move || drop(tell.send(question())));
        match hear.recv_timeout(self.limit) {
            Ok(answer) => {
                *last = Last::Never;
                let cards = answer?;
                *last = Last::Known(Instant::now(), cards.clone());
                Ok(cards)
            }
            Err(_) => {
                *last = Last::Open(hear);
                Err(silent())
            }
        }
    }
}

/// Carries one message to the card. `buffer` holds the message on the way in and the reply on the way out.
pub(crate) trait Messenger {
    fn send(&mut self, buffer: &mut [u8]) -> Result<()>;
}

/// A message with the short preamble the driver expects: flags, the message's length in words, and how much to read.
fn exchange(link: &mut dyn Messenger, message: &[u8], read: usize) -> Result<Vec<u8>> {
    let mut b = vec![0u8; 8 + ROOM + read];
    b[2..4].copy_from_slice(&((message.len() / 4) as u16).to_le_bytes());
    b[4..8].copy_from_slice(&(read as u32).to_le_bytes());
    b[8..8 + message.len()].copy_from_slice(message);
    link.send(&mut b)?;
    let status = u16_at(&b, 14) & 0x7FFF;
    if b[3] != message[3] {
        return Err(Error::Unsupported("The SAS card didn't answer the question".into()));
    }
    if status != 0 {
        return Err(Error::Unsupported(format!("The SAS card can't report its temperature (status {status:04X})")));
    }
    Ok(b)
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

pub(crate) fn read(link: &mut dyn Messenger) -> Result<Temperatures> {
    let odd = |what| Err(Error::Unsupported(format!("The SAS card gave an unexpected answer: {what}")));
    let mut facts = [0u8; 12];
    facts[3] = FACTS;
    let r = exchange(link, &facts, 0)?;
    if r[1] != 2 {
        return odd("it uses a different message format");
    }
    // Data comes after the reply, whose size the card decides.
    let data = r[0x36] as usize * 4;
    if !(24..=128).contains(&data) {
        return odd("reply size");
    }

    let mut ask = [0u8; 28];
    (ask[0], ask[3], ask[22]) = (ACTION_HEADER, CONFIG, PAGE);
    let r = exchange(link, &ask, 0)?;
    // Version, length in words, number, type. The type's upper half says whether the page can be written.
    let header: [u8; 4] = r[20..24].try_into().unwrap_or_default();
    let size = header[1] as usize * 4;
    if header[2] != PAGE || header[3] & 0x0F != 0 || !(20..=256).contains(&size) {
        return odd("page layout");
    }

    ask[0] = ACTION_READ;
    ask[20..24].copy_from_slice(&header);
    let r = exchange(link, &ask, size)?;
    let page = &r[data..data + size];
    if page[2] != PAGE {
        return odd("wrong page");
    }
    let celsius = |at: usize| {
        let value = u16_at(page.get(at..at + 3)?, 0) as i16 as i32;
        match page[at + 2] {
            1 => Some((value - 32) * 5 / 9),
            2 => Some(value),
            _ => None,
        }
    };
    Ok(Temperatures { chip: celsius(16), board: celsius(20) })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers like a SAS2308, and notes every message.
    struct Card {
        seen: Vec<Vec<u8>>,
        units: u8,
        status: u16,
        version: u8,
    }

    impl Messenger for Card {
        fn send(&mut self, b: &mut [u8]) -> Result<()> {
            assert_eq!(u16_at(b, 0), 0, "never sends data to the card");
            let words = u16_at(b, 2) as usize;
            let m = b[8..8 + words * 4].to_vec();
            b.fill(0);
            b[3] = m[3];
            match (m[3], m[0]) {
                (FACTS, _) => (b[1], b[0x36]) = (self.version, 32),
                (CONFIG, action) => {
                    b[14..16].copy_from_slice(&self.status.to_le_bytes());
                    b[20..24].copy_from_slice(&[2, 6, 7, 0]);
                    if action == ACTION_READ {
                        b[128..132].copy_from_slice(&[2, 6, 7, 0]);
                        b[144..147].copy_from_slice(&[61, 0, self.units]);
                    }
                }
                other => panic!("unexpected message {other:?}"),
            }
            self.seen.push(m);
            Ok(())
        }
    }

    fn card() -> Card {
        Card { seen: vec![], units: 2, status: 0, version: 2 }
    }

    #[test]
    fn reads_the_chip_and_only_ever_asks() {
        let mut c = card();
        assert_eq!(read(&mut c).unwrap(), Temperatures { chip: Some(61), board: None });
        assert_eq!(c.seen.len(), 3);
        assert!(c.seen.iter().all(|m| m[3] == FACTS || m[3] == CONFIG && m[0] <= ACTION_READ));
    }

    #[test]
    fn other_units_and_missing_sensors() {
        assert_eq!(read(&mut Card { units: 1, ..card() }).unwrap().chip, Some(16));
        assert_eq!(read(&mut Card { units: 0, ..card() }).unwrap().chip, None);
    }

    #[test]
    fn waits_only_so_long_and_asks_one_thing_at_a_time() {
        let card = || Ok(vec![("Scsi9".to_string(), Temperatures { chip: Some(61), board: None })]);
        let p = Patient::new(Duration::from_millis(50), Duration::from_secs(60));
        assert_eq!(p.ask(card).unwrap()[0].1.chip, Some(61));
        assert_eq!(p.ask(|| panic!("the last answer is still good")).unwrap().len(), 1);

        let p = Patient::new(Duration::from_millis(50), Duration::ZERO);
        // An error is an answer too, so it can be asked again.
        assert!(p.ask(|| Err(Error::NoRights)).is_err());
        assert!(p.ask(card).is_ok());
        let begun = Instant::now();
        assert!(p.ask(|| { std::thread::sleep(Duration::from_millis(400)); Ok(vec![]) }).unwrap_err().to_string().contains("hasn't answered"));
        assert!(p.ask(|| panic!("the first question is still open")).is_err());
        assert!(begun.elapsed() < Duration::from_millis(350));
        // It answered after all.
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(p.ask(card).unwrap().len(), 1);
    }

    #[test]
    fn stops_at_the_first_surprise() {
        let mut old = Card { version: 1, ..card() };
        assert!(read(&mut old).is_err());
        assert_eq!(old.seen.len(), 1);
        let mut refuses = Card { status: 0x22, ..card() };
        assert!(read(&mut refuses).is_err());
        assert_eq!(refuses.seen.len(), 2);
    }
}
