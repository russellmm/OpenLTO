//! Asking a SAS card for its temperature without ever getting stuck with it.

use crate::{Cards, Error, Result};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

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
        // Nobody can take back a question that the card's driver holds on to, so another thread waits for it.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Temperatures;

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
}
