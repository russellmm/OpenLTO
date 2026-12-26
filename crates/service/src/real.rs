//! The tape drive, for the window.

use crate::keys::{pretty, Keys};
use crate::{lock, say, Answer};
use openlto_drive::crypt::Block;
use openlto_drive::heat::{Tell, Watched};
use openlto_drive::{status, Alert, Contents, Drive, Need, Report, Severity, State};
use openlto_scsi::{Error, Result, Transport};
use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub type AnyLink = Box<dyn Transport + Send>;
pub type AnyDrive = Drive<AnyLink>;

/// A tape that was just put in takes this long to get ready at most.
const PATIENCE: Duration = Duration::from_secs(150);

/// How to get at the tape drive. The tests have a virtual one.
pub trait Door: Send + Sync {
    /// Nothing if there's no tape drive.
    fn open(&self) -> Result<Option<AnyLink>>;
    /// The tapes that may be changed, if there's a limit.
    fn allowed(&self) -> Result<Option<Vec<String>>> {
        Ok(None)
    }
    /// How warm the SAS card is, in °C, if it can say. `in_use` says that a job has the drive.
    fn card(&self, _in_use: bool) -> Option<i32> {
        None
    }
}

pub struct Computer;

impl Door for Computer {
    fn open(&self) -> Result<Option<AnyLink>> {
        match openlto_bridge::discover()?.first() {
            Some(d) => Ok(Some(Box::new(openlto_bridge::open(&d.path)?))),
            None => Ok(None),
        }
    }
    fn allowed(&self) -> Result<Option<Vec<String>>> {
        openlto_bridge::allowed()
    }
    #[cfg(windows)]
    fn card(&self, in_use: bool) -> Option<i32> {
        openlto_bridge::cards(in_use).ok()?.first()?.1.chip
    }
}

pub struct Real {
    door: Box<dyn Door>,
    /// For tapes that are encrypted.
    pub keys: Keys,
    /// Held while asking the drive something, so that nobody else gets in between. That can take minutes.
    asking: Mutex<()>,
    /// What the drive said last.
    last: Mutex<Value>,
}

/// The tape in the drive, as its chip describes it.
pub struct Loaded {
    pub serial: String,
    pub label: String,
    /// OpenLTO made it an LTFS tape, according to its chip.
    pub ours: bool,
    /// Its chip says that nothing was ever written to it.
    pub blank: bool,
    /// Its chip says that something on it is encrypted.
    pub encrypted: bool,
}

impl Real {
    pub fn new(door: Box<dyn Door>, keys: Keys) -> Real {
        Real { door, keys, asking: Mutex::default(), last: Mutex::new(Value::Null) }
    }

    fn reach(&self, tell: Option<Tell>) -> Answer<AnyDrive> {
        match self.door.open() {
            Ok(Some(l)) => Ok(Drive::new(match tell {
                Some(t) => Box::new(Watched::new(l, t)),
                None => l,
            })),
            Ok(None) => Err("OpenLTO can't find a tape drive. Check that it's turned on and connected.".into()),
            Err(e) => Err(say(e)),
        }
    }

    /// The drive with a tape that's ready to use. `tell` hears how it is while it's writing or reading.
    fn ready(&self, tell: Option<Tell>) -> Answer<(AnyDrive, Loaded)> {
        let _nobody_else = lock(&self.asking);
        let mut d = self.reach(tell)?;
        let begun = Instant::now();
        loop {
            match d.state().map_err(say)? {
                State::Ready => break,
                State::GettingReady if begun.elapsed() < PATIENCE => std::thread::sleep(Duration::from_secs(1)),
                State::GettingReady => return Err("The drive is taking too long to load the tape.".into()),
                State::Empty => return Err("There's no tape in the drive.".into()),
                State::CleaningTape => return Err("There's a cleaning cartridge in the drive.".into()),
                State::Problem(p) => return Err(format!("The drive isn't ready: {p}.")),
            }
        }
        let chip = d.attributes(0).map_err(say)?;
        let ours = chip.iter().any(|a| a.id == 0x0800 && a.text() == "OpenLTO");
        let c = openlto_drive::Cartridge::from_chip(&chip);
        if c.serial.is_empty() {
            return Err("The tape doesn't have a serial number, so OpenLTO can't tell it from others.".into());
        }
        Ok((d, Loaded { serial: c.serial, label: c.label, ours, blank: c.contents == Some(Contents::NeverUsed), encrypted: c.encrypted }))
    }

    /// Gives the drive the tape's key, if it has one. Other tapes don't notice anything of this.
    pub fn unlock(&self, d: &mut AnyDrive, t: &Loaded) -> Answer<()> {
        let known = self.keys.of_tape(&t.serial);
        if known.is_none() && !t.encrypted {
            return Ok(());
        }
        if let Some((_, k)) = known.and_then(|id| self.keys.by_name(&format!("OpenLTO {id}"))) {
            return d.use_key(Some(&k)).map_err(say);
        }
        // The tape itself says which one it needs.
        d.locate(0, 0).map_err(say)?;
        match d.next_block().map_err(say)? {
            Block::Encrypted { key, .. } => match self.keys.by_name(&key) {
                Some((id, k)) => {
                    d.use_key(Some(&k)).map_err(say)?;
                    self.keys.note(&t.serial, Some(&id))
                }
                None => Err(match key.strip_prefix("OpenLTO ") {
                    Some(id) => format!("This tape is encrypted with the key {}, which isn't on this computer. Add it in Settings, and try again.", pretty(id)),
                    None => "Another program encrypted this tape, so OpenLTO can't read it.".into(),
                }),
            },
            _ => Ok(()),
        }
    }

    /// The drive, if it holds this tape, ready to read and write it.
    pub fn with(&self, serial: &str, name: &str, tell: Option<Tell>) -> Answer<AnyDrive> {
        let (mut d, t) = self.with_locked(serial, name, tell)?;
        self.unlock(&mut d, &t)?;
        Ok(d)
    }

    /// Without the tape's key, for erasing it. That takes no key.
    pub fn with_locked(&self, serial: &str, name: &str, tell: Option<Tell>) -> Answer<(AnyDrive, Loaded)> {
        match self.ready(tell) {
            Ok((d, t)) if t.serial == serial => Ok((d, t)),
            Ok(_) => Err(format!("There's a different tape in the drive. Put in \"{name}\" and try again.")),
            Err(e) if e.starts_with("There's no tape") => Err(format!("Put the tape \"{name}\" in the drive and try again.")),
            Err(e) => Err(e),
        }
    }

    /// Whether this tape is in the drive and ready.
    pub fn holds(&self, serial: &str) -> bool {
        let now = self.look(false, None);
        now["state"] == "ready" && now["tape"]["serial"] == serial
    }

    /// Complains if the tape in the drive can't be written to.
    pub fn may_write(&self, serial: &str, name: &str) -> Answer<()> {
        let now = self.look(false, None);
        let t = &now["tape"];
        if now["state"] != "ready" || t["serial"] != serial {
            return Err(format!("Put the tape \"{name}\" in the drive and try again."));
        }
        if t["write_protected"] == true {
            return Err(format!("\"{name}\" is write-protected. Eject it, slide the tab on the cartridge, and put it back in."));
        }
        if t["changeable"] == false {
            return Err(format!("OpenLTO's drive helper was started without permission to change \"{name}\"."));
        }
        Ok(())
    }

    /// The drive with whatever tape it holds.
    pub fn whatever(&self) -> Answer<(AnyDrive, Loaded)> {
        self.ready(None)
    }

    /// How the drive is, and how fast it's connected, in bytes per second. Only reads, and doesn't need a tape.
    pub fn check(&self) -> Answer<(Report, Option<f64>)> {
        let _nobody_else = lock(&self.asking);
        let mut d = self.reach(None)?;
        let report = status(&mut d).map_err(say)?;
        // Not in the middle of loading or cleaning.
        let quiet = matches!(report.state, State::Ready | State::Empty);
        let speed = if quiet { openlto_drive::speed::connection(&mut d, Duration::from_secs(1)) } else { Ok(0.0) };
        match speed {
            Err(e @ (Error::Disconnected | Error::Io(_))) => Err(say(e)),
            speed => Ok((report, speed.ok().filter(|s| *s > 0.0))),
        }
    }

    /// How warm the SAS card is, in °C.
    pub fn card(&self) -> Option<i32> {
        self.door.card(false)
    }

    pub fn eject(&self) -> Answer<()> {
        let _nobody_else = lock(&self.asking);
        self.reach(None)?.eject().map_err(say)
    }

    /// How the drive is, for the window. While a job has it (`in_use`), this is what it said before that, except for the
    /// temperature, if the job knows it (`degrees`).
    pub fn look(&self, in_use: bool, degrees: Option<u64>) -> Value {
        if in_use {
            let mut last = lock(&self.last);
            if last.is_object() {
                last["in_use"] = json!(true);
                if last["model"].is_string() {
                    last["card"] = json!(self.door.card(true));
                    if degrees.is_some() {
                        last["temperature"] = json!(degrees);
                    }
                    last["live"] = json!(degrees.is_some());
                }
            }
            return last.clone();
        }
        let _nobody_else = lock(&self.asking);
        let now = match self.door.open() {
            Ok(None) => json!({ "state": "none", "card": self.door.card(false) }),
            Err(e @ (Error::InUse | Error::Winding)) => json!({ "state": "busy", "winding": matches!(e, Error::Winding), "card": self.door.card(true) }),
            Err(Error::NoRights) => json!({ "state": "rights" }),
            Err(e) => json!({ "state": "trouble", "text": say(e) }),
            Ok(Some(l)) => match status(&mut Drive::new(l)) {
                Ok(r) => {
                    let mut d = describe(&r, self.door.allowed().unwrap_or_default(), &self.keys);
                    d["card"] = json!(self.door.card(false));
                    d
                }
                Err(e) => json!({ "state": "trouble", "text": say(e) }),
            },
        };
        lock(&self.last).clone_from(&now);
        now
    }
}

/// One of the drive's warnings, for the window.
pub fn warning(a: Alert) -> Value {
    in_words((a.severity(), a.meaning(), a.what_to_do()))
}

fn in_words((severity, what, advice): (Severity, &str, &str)) -> Value {
    let level = match severity {
        Severity::Information => "plain",
        Severity::Warning => "warn",
        Severity::Critical => "bad",
    };
    let [what, advice] = [what, advice].map(|t| t.replace('\'', "’"));
    json!({ "level": level, "what": what, "advice": advice })
}

fn describe(r: &Report, allowed: Option<Vec<String>>, keys: &Keys) -> Value {
    let (state, text) = match &r.state {
        State::Ready => ("ready", String::new()),
        State::Empty => ("empty", String::new()),
        State::GettingReady => ("loading", String::new()),
        State::CleaningTape => ("cleaning", String::new()),
        State::Problem(p) => ("problem", say(p)),
    };
    let alerts: Vec<Value> = r.warnings().into_iter().flatten().map(in_words).collect();
    let tape = r.cartridge.as_ref().filter(|c| !c.cleaning && !c.serial.is_empty()).map(|c| {
        let key = keys.of_tape(&c.serial);
        let (kind, program) = match &c.contents {
            Some(Contents::Ltfs(_)) => ("ltfs", String::new()),
            Some(Contents::NeverUsed) => ("blank", String::new()),
            // The chip has the maker's name in front of it.
            Some(Contents::Unknown { program }) if program.ends_with(openlto_drive::trial::PROGRAM) => ("test", String::new()),
            Some(Contents::Unknown { program }) => ("other", program.clone()),
            None => ("other", String::new()),
        };
        // The last partition holds the files.
        let (free, total) = c.partitions.last().map_or((0, 0), |p| (p.0 << 20, p.1 << 20));
        json!({
            "serial": c.serial, "label": c.label, "type": c.generation, "kind": kind, "program": program,
            "write_protected": c.write_protected, "worm": c.worm, "free": free, "total": total, "loads": c.loads,
            "encrypted": c.encrypted || key.is_some(), "key": key, "has_key": key.as_ref().is_some_and(|k| keys.has(k)),
            "changeable": allowed.as_ref().is_none_or(|a| a.contains(&c.serial)),
        })
    });
    json!({
        "state": state, "text": text, "in_use": false,
        "model": format!("{} {}", r.identity.vendor, r.identity.product), "firmware": r.identity.firmware, "serial": r.identity.serial,
        "temperature": r.temperature,
        "cleaning": r.cleaning_need.map(|n| match n { Need::No => "no", Need::Due => "due", Need::Now => "now" }),
        "cleanings": r.cleanings, "loads": r.loads, "hours": r.tape_hours, "power_hours": r.power_on_hours, "hours_since_cleaning": r.tape_hours_since_cleaning,
        "failed_writes": r.hard_write_errors, "failed_reads": r.hard_read_errors,
        "was_too_hot": r.was_too_hot, "too_hot_ago": r.power_on_hours.zip(r.too_hot_at_hours).map(|(now, then)| now.saturating_sub(then)),
        "alerts": alerts, "tape": tape,
    })
}
