//! Cleaning the drive. The drive does the work by itself: put a cleaning cartridge in, and it cleans its heads and gives
//! the cartridge back, within about five minutes. OpenLTO's part is to say when it's needed, follow along, and tell
//! whether it worked. Everything here only reads.

use crate::{report::Report, Alert, Drive, State};
use openlto_scsi::{Error, Result, Transport};

/// HP rates its Ultrium Universal cleaning cartridges for this many uses.
pub const RATED_USES: u64 = 50;

const NEEDS_CLEANING_NOW: Alert = Alert(20);
const DUE_FOR_CLEANING: Alert = Alert(21);
const USED_UP: Alert = Alert(22);
const WRONG_CARTRIDGE: Alert = Alert(23);
/// The drive's activity code for "cleaning in progress".
const CLEANING: u64 = 0x01;
/// The drive's counters can trail the cartridge coming out, so wait this many looks before calling it a failure.
const PATIENCE: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    No,
    /// The drive has asked for a cleaning. It still works.
    Due,
    /// The drive may fail until it's cleaned.
    Now,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    WaitingForCartridge,
    Loading,
    Cleaning,
    Done(Outcome),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The drive counted a finished cleaning. `uses` is how often this cartridge has been used, if the drive knows.
    Cleaned { uses: Option<u64> },
    UsedUp,
    WrongCartridge,
    /// A tape that isn't for cleaning was inserted.
    DataTape,
    /// The cartridge came out and no cleaning was counted.
    NotCleaned,
}

impl<T: Transport> Drive<T> {
    /// What the drive is doing right now, as its own activity code.
    fn activity(&mut self) -> Result<u64> {
        let page = self.log(0x11)?;
        let status = page.number(0).ok_or(Error::BadReply("its current activity is missing"))?;
        // Four bytes; the third is the activity.
        Ok(status >> 8 & 0xFF)
    }

    pub fn is_cleaning(&mut self) -> Result<bool> {
        Ok(self.activity()? == CLEANING)
    }

    pub fn cleaning_need(&mut self) -> Result<Need> {
        let alerts = self.alerts()?;
        if alerts.contains(&NEEDS_CLEANING_NOW) {
            return Ok(Need::Now);
        }
        // This one is remembered even when the drive is switched off; the warnings above aren't.
        let asked = self.log(0x0C)?.number(0x0100).is_some_and(|n| n != 0);
        Ok(if asked || alerts.contains(&DUE_FOR_CLEANING) { Need::Due } else { Need::No })
    }

    /// How many times the last cleaning cartridge has been used.
    pub fn cleaning_cartridge_uses(&mut self) -> Result<Option<u64>> {
        Ok(self.log(0x3E)?.number(3))
    }
}

/// Follows one cleaning, from before the cartridge goes in until the drive is done with it.
pub struct Watch {
    cleanings: u64,
    loads: u64,
    alerts: Vec<Alert>,
    seen: bool,
    empty_looks: u32,
}

impl Watch {
    pub fn start<T: Transport>(drive: &mut Drive<T>) -> Result<Watch> {
        let history = drive.log(0x14)?;
        Ok(Watch {
            // Without this counter there's no telling a good cleaning from a failed one.
            cleanings: history.number(1).ok_or_else(|| Error::Unsupported("This drive doesn't count its cleanings".into()))?,
            loads: history.number(0).unwrap_or(0),
            alerts: drive.alerts()?,
            seen: false,
            empty_looks: 0,
        })
    }

    /// Looks at the drive once. Call it every second or two until it returns [`Step::Done`].
    pub fn look<T: Transport>(&mut self, drive: &mut Drive<T>) -> Result<Step> {
        let cleaning = drive.is_cleaning()?;
        let state = drive.state()?;
        let alerts = drive.alerts()?;
        let history = drive.log(0x14)?;

        if cleaning {
            (self.seen, self.empty_looks) = (true, 0);
            return Ok(Step::Cleaning);
        }
        if history.number(1).is_some_and(|n| n > self.cleanings) {
            // The count is nice to have. A drive that won't give it was still cleaned.
            let uses = match drive.cleaning_cartridge_uses() {
                Err(e @ (Error::Disconnected | Error::Io(_))) => return Err(e),
                other => other.unwrap_or(None),
            };
            return Ok(Step::Done(Outcome::Cleaned { uses }));
        }
        // Warnings stay on until another cartridge goes in, so only new ones are about this one.
        self.alerts.retain(|a| alerts.contains(a));
        let new = |a: Alert| alerts.contains(&a) && !self.alerts.contains(&a);
        if new(USED_UP) {
            return Ok(Step::Done(Outcome::UsedUp));
        }
        if new(WRONG_CARTRIDGE) {
            return Ok(Step::Done(Outcome::WrongCartridge));
        }
        match state {
            State::Ready => Ok(Step::Done(Outcome::DataTape)),
            State::CleaningTape => {
                self.seen = true;
                Ok(Step::Loading)
            }
            State::GettingReady => Ok(Step::Loading),
            // A rejected cartridge can come and go between two looks. The load counter gives it away.
            _ if self.seen || history.number(0).is_some_and(|n| n > self.loads) => {
                self.empty_looks += 1;
                Ok(if self.empty_looks >= PATIENCE { Step::Done(Outcome::NotCleaned) } else { Step::Loading })
            }
            _ => Ok(Step::WaitingForCartridge),
        }
    }
}

impl Outcome {
    pub fn message(self) -> String {
        match self {
            Outcome::Cleaned { uses: Some(n) } if n >= RATED_USES => {
                format!("The drive is clean. This cleaning cartridge has been used {n} times and is rated for {RATED_USES}, so replace it.")
            }
            Outcome::Cleaned { uses: Some(1) } => format!("The drive is clean. This was the cleaning cartridge's first use of about {RATED_USES}."),
            Outcome::Cleaned { uses: Some(n) } => format!("The drive is clean. This cleaning cartridge has been used {n} of about {RATED_USES} times."),
            Outcome::Cleaned { uses: None } => "The drive is clean.".into(),
            Outcome::UsedUp => "The drive wasn't cleaned because this cleaning cartridge is used up. Throw it away and try a new one.".into(),
            Outcome::WrongCartridge => "The drive wasn't cleaned because it can't use this cartridge. Use an LTO Ultrium Universal cleaning cartridge.".into(),
            Outcome::DataTape => "That's a data tape, not a cleaning cartridge. Nothing was changed on it.".into(),
            Outcome::NotCleaned => "The cartridge came out, but the drive didn't finish a cleaning. The cartridge may be used up. Try a new one.".into(),
        }
    }

    pub fn is_clean(self) -> bool {
        matches!(self, Outcome::Cleaned { .. })
    }
}

/// The check every job has to pass before it may write to a tape: why it can't, if it can't.
pub fn why_not_write(report: &Report) -> Option<String> {
    // The state comes first: it's known even when the cartridge's memory chip can't be read.
    match &report.state {
        State::Ready => {}
        State::Empty => return Some("There's no tape in the drive.".into()),
        State::CleaningTape => return Some("There's a cleaning cartridge in the drive.".into()),
        State::GettingReady => return Some("The drive is still getting ready.".into()),
        State::Problem(p) => return Some(format!("The drive isn't ready: {p}.")),
    }
    let Some(tape) = &report.cartridge else { return Some("The tape's memory chip can't be read.".into()) };
    if tape.cleaning {
        return Some("There's a cleaning cartridge in the drive.".into());
    }
    match report.cleaning_need {
        Some(Need::Now) => return Some("The drive needs cleaning first. Insert a cleaning cartridge.".into()),
        // Not knowing is no reason to trust the drive with a backup.
        None => return Some("The drive didn't say whether it needs cleaning.".into()),
        Some(Need::No | Need::Due) => {}
    }
    match tape.write_protected {
        Some(false) => None,
        Some(true) => Some("The tape is write-protected.".into()),
        None => Some("The drive didn't say whether the tape is write-protected.".into()),
    }
}
