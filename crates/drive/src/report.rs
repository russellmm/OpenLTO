//! One look at the drive and its tape, put together from every question the drive can answer.

use crate::chip::{self, Volume};
use crate::cleaning::RATED_USES;
use crate::{Alert, Attribute, Density, Drive, Identity, LogPage, Need, Position, Severity, State};
use openlto_scsi::{Error, Result, Transport};
use std::fmt;

/// What's on the tape, judging only by its memory chip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Contents {
    Ltfs(Volume),
    /// Nothing was ever written to this cartridge.
    NeverUsed,
    /// Written by something that didn't leave its name, or left a name that isn't LTFS. Somebody's data until proven
    /// otherwise.
    Unknown { program: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Cartridge {
    pub serial: String,
    pub maker: String,
    pub made: String,
    pub barcode: String,
    pub label: String,
    pub generation: String,
    pub worm: Option<bool>,
    /// It cleans the drive and can't hold data.
    pub cleaning: bool,
    pub write_protected: Option<bool>,
    pub loads: Option<u64>,
    /// The drive it was in before this one: maker and serial number.
    pub previous_drive: String,
    /// Megabytes over the cartridge's whole life.
    pub written_mb: Option<u64>,
    pub read_mb: Option<u64>,
    /// Each partition: megabytes left, megabytes in total.
    pub partitions: Vec<(u64, u64)>,
    pub contents: Option<Contents>,
    /// It was too hot in a drive at some point. Its chip keeps that for good.
    pub was_too_hot: Option<bool>,
    /// Something on it is encrypted. The chip may only know that after the tape was taken out.
    pub encrypted: bool,
    pub position: Option<Position>,
}

#[derive(Debug, Clone)]
pub struct Report {
    pub identity: Identity,
    pub state: State,
    pub max_transfer: Option<usize>,
    pub block_limits: Option<(u32, u32)>,
    pub densities: Vec<Density>,
    pub temperature: Option<u64>,
    /// Whether it compresses what's written.
    pub compression: Option<bool>,
    pub alerts: Option<Vec<Alert>>,
    pub loads: Option<u64>,
    pub cleanings: Option<u64>,
    pub power_on_hours: Option<u64>,
    pub tape_hours: Option<u64>,
    pub tape_hours_since_cleaning: Option<u64>,
    pub cleaning_need: Option<Need>,
    /// How often the last cleaning cartridge was used.
    pub cleaning_cartridge_uses: Option<u64>,
    pub hard_write_errors: Option<u64>,
    pub hard_read_errors: Option<u64>,
    /// The drive was hotter than it should be at some point. It keeps that for good.
    pub was_too_hot: Option<bool>,
    /// How many hours it had been on when that happened last.
    pub too_hot_at_hours: Option<u64>,
    pub cartridge: Option<Cartridge>,
    /// Questions the drive wouldn't answer.
    pub refused: Vec<String>,
}

/// Asks the drive everything. A question it refuses is noted and skipped; losing the drive ends the report.
pub fn status<T: Transport>(drive: &mut Drive<T>) -> Result<Report> {
    let identity = drive.identify()?;
    let state = drive.state()?;
    let mut refused = vec![];
    let mut keep = |what: &str, e: Error| match e {
        e @ (Error::Disconnected | Error::Io(_) | Error::NotReadOnly(_)) => Err(e),
        e => {
            refused.push(format!("{what}: {e}"));
            Ok(())
        }
    };
    macro_rules! ask {
        ($what:expr, $question:expr) => {
            match $question {
                Ok(v) => Some(v),
                Err(e) => {
                    keep($what, e)?;
                    None
                }
            }
        };
    }

    let block_limits = ask!("Block sizes", drive.block_limits());
    let densities = ask!("Supported tapes", drive.densities(false)).unwrap_or_default();
    let temperature = ask!("Temperature", drive.log(0x0D)).and_then(|p| p.degrees());
    let compression = ask!("Compression", drive.compression());
    let alerts = ask!("Warnings", drive.alerts());
    let cleaning_need = ask!("Whether it needs cleaning", drive.cleaning_need());
    let cleaning_cartridge_uses = ask!("Cleaning cartridge uses", drive.cleaning_cartridge_uses()).flatten();
    let device = ask!("Drive history", drive.log(0x14)).unwrap_or(LogPage { page: 0x14, values: vec![] });

    let mut cartridge = None;
    if !matches!(state, State::Empty) {
        // The chip answers even for a tape that's still loading or is a cleaning cartridge.
        if let Some(chip) = ask!("Cartridge memory", drive.attributes(0)) {
            let mut c = Cartridge::from_chip(&chip);
            if state == State::Ready {
                c.write_protected = ask!("Write protection", drive.write_protected());
                c.position = ask!("Position", drive.position());
                if let Some(d) = ask!("Tape type", drive.densities(true)) {
                    c.generation = d.first().map(|d| d.name.clone()).unwrap_or_default();
                }
                if let Some(p) = ask!("Tape history", drive.log(0x17)) {
                    c.worm = p.number(0x81).map(|n| n != 0);
                    c.was_too_hot = p.number(0x82).map(|n| n != 0);
                }
                if let Some(p) = ask!("Tape capacity", drive.log(0x31)) {
                    c.partitions = [(1, 3), (2, 4), (5, 7), (6, 8)]
                        .into_iter()
                        .filter_map(|(left, total)| Some((p.number(left)?, p.number(total)?)))
                        .filter(|&(_, total)| total > 0)
                        .collect();
                }
                // LTFS always has two partitions. With only one, another program has written over it, and the notes on the
                // chip are about something that's gone.
                if c.partitions.len() == 1 && matches!(c.contents, Some(Contents::Ltfs(_))) {
                    (c.contents, c.label) = (Some(Contents::Unknown { program: String::new() }), String::new());
                }
                // Each partition has its own note about its index. The first one came with the rest of the chip.
                if let Some(Contents::Ltfs(volume)) = &mut c.contents {
                    for p in 1..c.partitions.len() as u8 {
                        let note = ask!("LTFS index note", drive.attributes(p));
                        volume.indexes.push(note.as_deref().and_then(chip::index));
                    }
                }
            }
            cartridge = Some(c);
        }
    }

    Ok(Report {
        identity,
        state,
        max_transfer: drive.max_transfer(),
        block_limits,
        densities,
        temperature,
        compression,
        alerts,
        loads: device.number(0x00),
        cleanings: device.number(0x01),
        power_on_hours: device.number(0x02),
        tape_hours: device.number(0x03),
        tape_hours_since_cleaning: device.number(0x08),
        cleaning_need,
        cleaning_cartridge_uses,
        hard_write_errors: device.number(0x0E),
        hard_read_errors: device.number(0x0F),
        was_too_hot: device.number(0x81).map(|n| n != 0),
        too_hot_at_hours: device.number(0x06).filter(|h| *h > 0),
        cartridge,
        refused,
    })
}

/// Whether a tape has all the room it's made with. `room` is in megabytes as the drive counts them (2^20 bytes), `made_with`
/// in millions of bytes.
pub(crate) fn is_full(room: u64, made_with: u32) -> bool {
    room as f64 * 1.048576 >= made_with as f64 * 0.995
}

impl Report {
    /// Millions of bytes a new tape of the loaded kind holds. From the list of everything the drive supports: asked about the
    /// loaded tape alone, the owner's drive seems to give another number (2026-12-24, not looked into).
    pub fn made_with(&self) -> Option<u32> {
        let kind = &self.cartridge.as_ref()?.generation;
        self.densities.iter().find(|d| !d.name.is_empty() && d.name == *kind).map(|d| d.capacity_mb)
    }

    /// Warning 49 although the tape has its full capacity: how much it holds, and how much a new one does, in bytes.
    pub fn false_capacity_warning(&self) -> Option<(u64, u64)> {
        let holds: u64 = self.cartridge.as_ref()?.partitions.iter().map(|p| p.1).sum();
        let new = self.made_with()?;
        (is_full(holds, new) && self.alerts.as_ref()?.iter().any(|a| a.0 == Alert::LESS_ROOM)).then_some((holds << 20, new as u64 * 1_000_000))
    }

    /// The drive's warnings: how serious, what, and what to do.
    ///
    /// Warning 49 is left out if the tape has its full capacity: then there's nothing to do about it. HP's manual only calls it "Diminished Native Capacity". On the owner's drive, all three
    /// tapes got it that were formatted and written on 2026-12-24 or the day before, one of them with nothing written twice,
    /// and all had their full room by the drive's own count.
    pub fn warnings(&self) -> Option<Vec<(Severity, &'static str, &'static str)>> {
        let room = self.cartridge.as_ref().map_or(0, |c| c.partitions.iter().map(|p| p.1).sum());
        let full = self.made_with().is_some_and(|m| is_full(room, m));
        Some(self.alerts.as_ref()?.iter().filter(|a| a.0 != Alert::LESS_ROOM || !full).map(|a| (a.severity(), a.meaning(), a.what_to_do())).collect())
    }
}

impl Cartridge {
    pub fn from_chip(chip: &[Attribute]) -> Self {
        let find = |id: u16| chip.iter().find(|a| a.id == id);
        let text = |id| find(id).map(Attribute::text).unwrap_or_default();
        let number = |id| find(id).and_then(Attribute::number).filter(|&n| n != u64::MAX);
        let program = [text(0x0800), text(0x0801)].join(" ").trim().to_string();
        let written_mb = number(0x0220);
        let cleaning = number(0x0408) == Some(1);
        let contents = if cleaning {
            None
        } else if text(0x0801).contains("LTFS") {
            Some(Contents::Ltfs(Volume { version: text(0x080B), program: [&text(0x0800), &text(0x0802)].map(|s| s.as_str()).join(" ").trim().into(), indexes: vec![chip::index(chip)] }))
        } else if written_mb == Some(0) && program.is_empty() {
            Some(Contents::NeverUsed)
        } else {
            Some(Contents::Unknown { program })
        };
        Cartridge {
            serial: text(0x0401),
            maker: text(0x0400),
            made: date(&text(0x0406)),
            barcode: text(0x0806),
            label: text(0x0803),
            loads: number(0x0003),
            previous_drive: text(0x020B).split_whitespace().collect::<Vec<_>>().join(" "),
            written_mb,
            read_mb: number(0x0221),
            contents,
            cleaning,
            // The place of the first encrypted block. All ones is "none", and one less "not known".
            encrypted: find(0x0224).and_then(Attribute::number).is_some_and(|n| n < u64::MAX - 1),
            ..Default::default()
        }
    }
}

/// `20160618` as `2016-06-18`.
fn date(s: &str) -> String {
    match (s.get(..4), s.get(4..6), s.get(6..)) {
        (Some(y), Some(m), Some(d)) if s.len() == 8 && s.bytes().all(|b| b.is_ascii_digit()) => format!("{y}-{m}-{d}"),
        _ => s.into(),
    }
}

/// Megabytes (2^20 bytes, as the drive counts them) as decimal gigabytes or terabytes, as tapes are sold.
fn size(mb: u64) -> String {
    let gb = mb as f64 * 1.048576 / 1000.0;
    if gb >= 1000.0 {
        format!("{:.2} TB", gb / 1000.0)
    } else {
        format!("{gb:.1} GB")
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn line(f: &mut fmt::Formatter<'_>, name: &str, value: impl fmt::Display) -> fmt::Result {
            writeln!(f, "  {name:<24}{value}")
        }
        fn number(f: &mut fmt::Formatter<'_>, name: &str, value: Option<u64>, unit: &str) -> fmt::Result {
            value.map_or(Ok(()), |n| line(f, name, format!("{n}{unit}")))
        }
        let id = &self.identity;
        writeln!(f, "Drive")?;
        line(f, "Model", format!("{} {}", id.vendor, id.product))?;
        line(f, "Firmware", &id.firmware)?;
        line(f, "Serial number", &id.serial)?;
        line(f, "Status", match &self.state {
            State::Ready => "Ready",
            State::Empty => "No tape in the drive",
            State::GettingReady => "Getting ready",
            State::CleaningTape => "Cleaning cartridge in the drive",
            State::Problem(p) => p,
        })?;
        number(f, "Temperature", self.temperature, " °C")?;
        if let Some(on) = self.compression {
            line(f, "Compression", if on { "On" } else { "Off" })?;
        }
        if let Some(hot) = self.was_too_hot {
            let ago = self.too_hot_at_hours.zip(self.power_on_hours).map(|(then, now)| format!(", last {} power-on hours ago", now.saturating_sub(then)));
            line(f, "Ever too hot", if hot { format!("Yes{}", ago.unwrap_or_default()) } else { "No".into() })?;
        }
        number(f, "Tapes loaded", self.loads, "")?;
        number(f, "Power-on time", self.power_on_hours, " hours")?;
        number(f, "Tape running time", self.tape_hours, " hours")?;
        number(f, "Cleanings", self.cleanings, "")?;
        number(f, "Since last cleaning", self.tape_hours_since_cleaning, " hours of tape")?;
        if let Some(need) = self.cleaning_need {
            line(f, "Needs cleaning", match need {
                Need::No => "No",
                Need::Due => "Yes, soon",
                Need::Now => "Yes, before the next job",
            })?;
        }
        if let Some(n) = self.cleaning_cartridge_uses {
            line(f, "Cleaning cartridge", format!("used {n} of about {RATED_USES} times"))?;
        }
        number(f, "Failed writes", self.hard_write_errors, "")?;
        number(f, "Failed reads", self.hard_read_errors, "")?;
        if let Some((min, max)) = self.block_limits {
            line(f, "Block sizes", format!("{min} to {max} bytes"))?;
        }
        if let Some(n) = self.max_transfer {
            line(f, "Largest transfer", format!("{} KB", n / 1024))?;
        }
        for d in &self.densities {
            line(f, &format!("Supports {:02X}h", d.code), format!("{} ({} GB, {})", d.name, d.capacity_mb / 1000, if d.writable { "read and write" } else { "read only" }))?;
        }
        match self.warnings().as_deref() {
            Some([]) => line(f, "Warnings", "None")?,
            Some(all) => {
                for (severity, meaning, what_to_do) in all {
                    let kind = match severity {
                        Severity::Critical => "Critical",
                        Severity::Warning => "Warning",
                        Severity::Information => "Note",
                    };
                    line(f, kind, format!("{meaning} {what_to_do}"))?;
                }
            }
            None => {}
        }
        if let Some(c) = &self.cartridge {
            writeln!(f, "\nCartridge")?;
            for (name, value) in [("Type", &c.generation), ("Serial number", &c.serial), ("Maker", &c.maker), ("Made", &c.made), ("Barcode", &c.barcode), ("Label", &c.label)] {
                if !value.is_empty() {
                    line(f, name, value)?;
                }
            }
            if c.cleaning {
                line(f, "Kind", "Cleaning cartridge")?;
            }
            match &c.contents {
                Some(Contents::Ltfs(v)) => {
                    line(f, "Contents", format!("LTFS {}", v.version))?;
                    if !v.program.is_empty() {
                        line(f, "Formatted by", &v.program)?;
                    }
                    line(f, "State", match (v.looks_freshly_formatted(), v.closed_properly()) {
                        (true, _) => "Closed properly. It looks freshly formatted, with no files",
                        (_, true) => "Closed properly",
                        _ => "May not have been closed properly. The tape itself has to be checked",
                    })?;
                }
                Some(Contents::NeverUsed) => line(f, "Contents", "Never used")?,
                Some(Contents::Unknown { program }) if program.is_empty() => line(f, "Contents", "Unknown: treated as somebody's data")?,
                Some(Contents::Unknown { program }) => line(f, "Contents", format!("Not LTFS. Written by {program}"))?,
                None => {}
            }
            if let Some(p) = c.write_protected {
                line(f, "Write-protected", if p { "Yes" } else { "No" })?;
            }
            if let Some(w) = c.worm {
                line(f, "Write-once", if w { "Yes" } else { "No" })?;
            }
            if let Some(hot) = c.was_too_hot {
                line(f, "Ever too hot", if hot { "Yes" } else { "No" })?;
            }
            number(f, "Times loaded", c.loads, "")?;
            if !c.previous_drive.is_empty() {
                line(f, "Previous drive", &c.previous_drive)?;
            }
            if let Some(mb) = c.written_mb {
                line(f, "Written, lifetime", size(mb))?;
            }
            if let Some(mb) = c.read_mb {
                line(f, "Read, lifetime", size(mb))?;
            }
            for (i, (left, total)) in c.partitions.iter().enumerate() {
                line(f, &format!("Partition {i}"), format!("{} free of {}", size(*left), size(*total)))?;
            }
            if let Some(p) = c.position {
                line(f, "Position", format!("partition {}, block {}", p.partition, p.block))?;
            }
        }
        if !self.refused.is_empty() {
            writeln!(f, "\nNot available")?;
            for r in &self.refused {
                writeln!(f, "  {r}")?;
            }
        }
        Ok(())
    }
}
