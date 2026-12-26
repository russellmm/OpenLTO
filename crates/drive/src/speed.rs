//! Why is it slow? Measures the cable, the drive's buffer and the tape separately, and reads the drive's own counters.

use crate::tape::{Found, Room, Writer, BLOCK_SIZE};
use crate::trial::{fill, TOO_HOT};
use crate::{Drive, LogPage};
use openlto_scsi::{opcode, Data, Error, Result, Transport};
use std::time::{Duration, Instant};

/// How long each command took.
#[derive(Default)]
struct Times {
    bytes: u64,
    spent: Duration,
    each: Vec<Duration>,
}

impl Times {
    fn add(&mut self, bytes: usize, time: Duration) {
        self.bytes += bytes as u64;
        self.spent += time;
        self.each.push(time);
    }

    fn rate(&self) -> f64 {
        self.bytes as f64 / 1e6 / self.spent.as_secs_f64().max(1e-9)
    }

    fn describe(&mut self) -> String {
        self.each.sort_unstable();
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let at = |share: f64| self.each.get((self.each.len() as f64 * share) as usize).copied().map_or(0.0, ms);
        let long: Vec<_> = self.each.iter().filter(|d| **d >= Duration::from_millis(250)).collect();
        format!(
            "{:.0} MB/s; per command: half under {:.1} ms, 99% under {:.1} ms, longest {:.0} ms; {} pauses over 250 ms, {:.1} s in all",
            self.rate(),
            at(0.5),
            at(0.99),
            self.each.last().copied().map_or(0.0, ms),
            long.len(),
            long.iter().map(|d| d.as_secs_f64()).fold(0.0, |a, b| a + b)
        )
    }
}

/// The counters that tell a bad tape or dirty heads from a slow computer.
struct Counters {
    written: LogPage,
    read: LogPage,
    life: LogPage,
}

fn counters<T: Transport>(d: &mut Drive<T>) -> Result<Counters> {
    Ok(Counters { written: d.log(0x02)?, read: d.log(0x03)?, life: d.log(0x17)? })
}

fn delta(before: &LogPage, after: &LogPage, id: u16) -> String {
    match (before.number(id), after.number(id)) {
        (Some(a), Some(b)) => b.saturating_sub(a).to_string(),
        _ => "?".into(),
    }
}

fn errors(name: &str, before: &LogPage, after: &LogPage) -> String {
    let d = |id| delta(before, after, id);
    format!("{name}: {} data sets, {} redone, {} corrections, {} with retries, {} failed", d(5), d(3), d(4), d(1), d(6))
}

/// While writing, the drive reads back what it just wrote, and writes any piece that came out badly again further along.
/// A tape and heads in good shape need few of these. They cost both speed and room on the tape.
pub(crate) fn redone(before: &LogPage, after: &LogPage) -> Option<f64> {
    let more = |id| Some(after.number(id)?.saturating_sub(before.number(id)?));
    let (pieces, sets) = (more(4)?, more(5)?);
    (sets > 0).then(|| pieces as f64 / sets as f64)
}

pub(crate) fn rewrites(before: &LogPage, after: &LogPage) -> String {
    redone(before, after).map_or("nothing on tape yet".into(), |n| format!("{n:.0} pieces rewritten per data set"))
}

/// How fast the drive's memory comes across, in bytes per second. It doesn't touch the tape, and needs none.
pub fn connection<T: Transport>(d: &mut Drive<T>, time: Duration) -> Result<f64> {
    let size = d.max_transfer().unwrap_or(usize::MAX).min(BLOCK_SIZE);
    // The first ones only wake everything up.
    cable(d, size, time / 4)?;
    Ok(cable(d, size, time)?.rate() * 1e6)
}

/// Room left on the data partition, in MB of 2^20 bytes.
fn room<T: Transport>(d: &mut Drive<T>) -> Result<Option<u64>> {
    Ok(d.log(0x31)?.number(2))
}

fn performance<T: Transport>(d: &mut Drive<T>) -> Result<String> {
    let p = d.log(0x34)?;
    let rate = |id| p.number(id).map_or("?".into(), |n| format!("{:.1}", n as f64 / 10.0));
    let back = p.number(0).map_or("?".into(), |n| n.to_string());
    Ok(format!("drive says: {back} direction changes per 100 MB, {} MB/s arriving, {} possible, {} accepted, {} native", rate(1), rate(2), rate(3), rate(4)))
}

/// Runs every measurement. Adds test data to the end of the tape named by `serial`.
pub fn run<T: Transport>(drive: &mut Drive<T>, serial: &str, each: Duration, say: &mut dyn FnMut(&str), stop: &dyn Fn() -> bool) -> Result<()> {
    let (mut w, _) = Writer::begin(drive, serial)?;
    let d = w.drive();
    let zero = |page| LogPage { page, values: (0..7).map(|i| (i, vec![0])).collect() };
    let now = counters(d)?;
    say("Since this tape was loaded:");
    say(&errors("  Writing", &zero(2), &now.written));
    say(&errors("  Reading", &zero(3), &now.read));
    say(&format!("  {}", performance(d)?));
    match d.log(0x18) {
        Ok(p) => {
            for (port, v) in &p.values {
                // Byte 9 of each port's entry holds the agreed speed.
                let rate = match v.get(9).map(|b| b & 0x0F) {
                    Some(8) => "1.5 Gb/s",
                    Some(9) => "3 Gb/s",
                    Some(10) => "6 Gb/s",
                    _ => "not connected",
                };
                say(&format!("  SAS port {port}: {rate}"));
            }
        }
        Err(Error::Check { sense, .. }) => say(&format!("  SAS ports: {sense}")),
        Err(e) => return Err(e),
    }

    say("Cable: reading the drive's memory, without the tape");
    let most = d.max_transfer().unwrap_or(usize::MAX);
    for size in [64 * 1024, BLOCK_SIZE, 1024 * 1024].into_iter().filter(|s| *s <= most) {
        match cable(d, size, Duration::from_secs(2)) {
            Ok(mut t) => say(&format!("  {} KB at a time: {}", size / 1024, t.describe())),
            Err(Error::Check { sense, .. }) => say(&format!("  {} KB at a time: {sense}", size / 1024)),
            Err(e) => return Err(e),
        }
    }

    w.lock(true)?;
    let result = tape(&mut w, each, say, stop);
    let unlocked = w.lock(false);
    result?;
    unlocked
}

fn cable<T: Transport>(d: &mut Drive<T>, size: usize, time: Duration) -> Result<Times> {
    let mut b = vec![0u8; size];
    let n = (size as u32).to_be_bytes();
    let mut t = Times::default();
    let start = Instant::now();
    while start.elapsed() < time {
        let one = Instant::now();
        // Mode 2, buffer 0: plain contents of the main buffer.
        d.must(&[opcode::READ_BUFFER, 2, 0, 0, 0, 0, n[1], n[2], n[3], 0], Data::In(&mut b), Duration::from_secs(60))?;
        t.add(size, one.elapsed());
    }
    Ok(t)
}

fn check<T: Transport>(d: &mut Drive<T>, stop: &dyn Fn() -> bool) -> Result<u64> {
    let now = d.log(0x0D)?.degrees().unwrap_or(0);
    if now >= TOO_HOT {
        return Err(Error::Unsupported(format!("Stopped because the drive reached {now} °C")));
    }
    if stop() {
        return Err(Error::Unsupported("Stopped, as asked".into()));
    }
    Ok(now)
}

fn tape<T: Transport>(w: &mut Writer<'_, T>, each: Duration, say: &mut dyn FnMut(&str), stop: &dyn Fn() -> bool) -> Result<()> {
    let most = w.drive().max_transfer().unwrap_or(usize::MAX);
    for size in [BLOCK_SIZE, 1024 * 1024].into_iter().filter(|s| *s <= most) {
        let one = Instant::now();
        let first = w.append_to(1)?;
        say(&format!("Tape, writing {} KB blocks from block {first}, found in {:.0} s", size / 1024, one.elapsed().as_secs_f64()));
        let room_before = room(w.drive())?;
        let mut step = w.drive().log(0x02)?;
        let before = counters(w.drive())?;
        let (mut all, mut some, mut blocks) = (Times::default(), Times::default(), 0u64);
        let mut b = vec![0u8; size];
        let (start, mut last) = (Instant::now(), Instant::now());
        while start.elapsed() < each {
            fill(&mut b, blocks);
            let one = Instant::now();
            if w.write(&b)? == Room::NearEnd {
                return Err(Error::Unsupported("The tape is full".into()));
            }
            all.add(size, one.elapsed());
            some.add(size, one.elapsed());
            blocks += 1;
            if last.elapsed() >= Duration::from_secs(5) {
                let t = check(w.drive(), stop)?;
                let now = w.drive().log(0x02)?;
                say(&format!("  {:.0} MB/s, {t} °C, {}", some.rate(), rewrites(&step, &now)));
                step = now;
                (some, last) = (Times::default(), Instant::now());
            }
        }
        let one = Instant::now();
        w.filemarks(1)?;
        let flush = one.elapsed();
        let real = all.bytes as f64 / 1e6 / start.elapsed().as_secs_f64();
        say(&format!("  {}", all.describe()));
        say(&format!("  {:.1} GB, {real:.0} MB/s with the last {:.1} s of emptying the buffer", all.bytes as f64 / 1e9, flush.as_secs_f64()));
        let after = counters(w.drive())?;
        say(&format!("  {}", errors("Tape", &before.written, &after.written)));
        say(&format!("  Stops: {}. Retries: {}", delta(&before.life, &after.life, 5), delta(&before.life, &after.life, 3)));
        say(&format!("  {}", performance(w.drive())?));
        if let (Some(a), Some(b)) = (room_before, room(w.drive())?) {
            say(&format!("  {} MB of data took {} MB of tape", all.bytes >> 20, a.saturating_sub(b)));
        }

        let one = Instant::now();
        w.drive().locate(1, first)?;
        say(&format!("  Reading it back, after {:.0} s of winding", one.elapsed().as_secs_f64()));
        let before = counters(w.drive())?;
        let (mut all, mut expected) = (Times::default(), vec![0u8; size]);
        let start = Instant::now();
        for i in 0..blocks {
            if start.elapsed() >= each {
                break;
            }
            let one = Instant::now();
            let found = w.drive().read(&mut b)?;
            all.add(size, one.elapsed());
            fill(&mut expected, i);
            if found != Found::Block(size) || b != expected {
                return Err(Error::Unsupported(format!("Block {} came back different", first + i)));
            }
        }
        check(w.drive(), stop)?;
        let after = counters(w.drive())?;
        say(&format!("  {}", all.describe()));
        say(&format!("  {}", errors("Tape", &before.read, &after.read)));
    }
    w.drive().rewind()
}
