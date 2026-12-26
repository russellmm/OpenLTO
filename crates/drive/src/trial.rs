//! A full trial of a drive on a tape that may be erased: format it, check the basics, then write a lot of data and read
//! every byte back, watching speed and temperature.

use crate::speed::{redone, rewrites};
use crate::tape::{too_large, Found, Room, Writer, BLOCK_SIZE, SMALL_BLOCK_SIZE};
use crate::{Alert, Attribute, Cartridge, Contents, Drive, LogPage};
use openlto_scsi::{Error, Result, Transport};
use std::time::{Duration, Instant};

pub use crate::heat::TOO_HOT;
/// How a trial that was stopped for the heat says so.
pub const STOPPED_HOT: &str = "Stopped because the drive reached";
/// What the chip calls a tape that a trial was the last to write to.
pub const PROGRAM: &str = "OpenLTO trial";
/// How often to look at the temperature and report progress.
const LOOK: Duration = Duration::from_secs(10);

pub struct Options {
    /// The cartridge that may be erased.
    pub serial: String,
    /// How much to write and read back.
    pub bytes: u64,
}

/// What a trial is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// From here on, what was on the tape is gone.
    Erasing,
    Basics,
    Writing,
    Reading,
    Jumping,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Speed {
    pub average: f64,
    /// Slowest and fastest stretch between two looks, in millions of bytes per second.
    pub slowest: f64,
    pub fastest: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Summary {
    pub drive_protects_data: bool,
    pub write: Speed,
    pub read: Speed,
    pub hottest: u64,
    /// Times the drive ran out of data while writing and had to stop the tape.
    pub stops: Option<u64>,
    pub write_retries: Option<u64>,
    pub read_retries: Option<u64>,
    /// Pieces the drive had to write again, for each data set. A few are normal; many mean dirty heads or a worn tape.
    pub rewrites: Option<f64>,
    /// How it went along the way, about every ten seconds of writing.
    pub steps: Vec<Step>,
    /// Megabytes of tape the data took.
    pub took_mb: Option<u64>,
    /// How often the stronger of the two error corrections was needed, for every 1,000 data sets read back. That's part of
    /// how tapes work, so only the difference between tapes means something.
    pub corrections: Option<f64>,
    /// Data sets the drive had to read more than once.
    pub read_again: Option<u64>,
    /// Warnings that were there before any test data was written, so they aren't about how the test went.
    pub early: Vec<Alert>,
    /// Whether the drive says that all the room this kind of tape is made with is there.
    pub full: Option<bool>,
    /// What it holds and what a new one holds, in bytes.
    pub capacity: Option<(u64, u64)>,
    pub life: Life,
}

/// A stretch of writing.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Step {
    /// Bytes written when it ended.
    pub bytes: u64,
    /// Millions of bytes per second.
    pub speed: f64,
    pub rewrites: Option<f64>,
}

/// What the cartridge's chip remembers about its whole life, in every drive it was in. From before the test data.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Life {
    pub maker: String,
    pub made: String,
    pub loads: Option<u64>,
    pub written_mb: Option<u64>,
    pub read_mb: Option<u64>,
    pub write_retries: Option<u64>,
    pub failed_writes: Option<u64>,
    pub read_retries: Option<u64>,
    pub failed_reads: Option<u64>,
}

/// Data that can't be compressed and is different in every block, so a block in the wrong place is noticed.
pub(crate) fn fill(buffer: &mut [u8], seed: u64) {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03;
    for chunk in buffer.chunks_mut(8) {
        // SplitMix64.
        x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = x;
        z = (z ^ z >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        chunk.copy_from_slice(&(z ^ z >> 31).to_le_bytes()[..chunk.len()]);
    }
}

fn wrong(what: &str) -> Error {
    Error::Unsupported(format!("The trial failed: {what}"))
}

struct Written {
    speed: Speed,
    rewrites: Option<f64>,
    steps: Vec<Step>,
    took_mb: Option<u64>,
}

struct Trial<'a, 'b, T: Transport> {
    w: Writer<'a, T>,
    say: &'b mut dyn FnMut(&str),
    /// Hears the stage, and the bytes that are done in it.
    at: &'b mut dyn FnMut(Stage, u64),
    stop: &'b dyn Fn() -> bool,
    hottest: u64,
    buffer: Vec<u8>,
    expected: Vec<u8>,
    /// The most the adapter moves at once.
    most: usize,
    /// How large the blocks of the long part are.
    block: usize,
}

/// Runs the trial. **Erases the tape** named in the options and no other.
pub fn run<T: Transport>(drive: &mut Drive<T>, options: &Options, say: &mut dyn FnMut(&str), at: &mut dyn FnMut(Stage, u64), stop: &dyn Fn() -> bool) -> Result<Summary> {
    let most = drive.max_transfer().unwrap_or(usize::MAX).min(2 * BLOCK_SIZE);
    if most < SMALL_BLOCK_SIZE {
        return Err(Error::Unsupported(format!("{}. Nothing was changed on the tape", too_large(SMALL_BLOCK_SIZE))));
    }
    // The usual size if it gets through, and the small one otherwise.
    let block = if most < BLOCK_SIZE { SMALL_BLOCK_SIZE } else { BLOCK_SIZE };
    let (w, before) = Writer::begin(drive, &options.serial)?;
    say(&format!("Erasing and testing tape {}", options.serial));
    if let Some(crate::Cartridge { contents: Some(Contents::Ltfs(v)), .. }) = &before.cartridge {
        say(&format!("It held an LTFS volume formatted by {}", v.program));
    }
    let mut t = Trial { w, say, at, stop, hottest: 0, buffer: vec![0; most], expected: vec![0; most], most, block };
    t.w.lock(true)?;
    let result = t.all(options, before.cartridge.as_ref(), before.made_with());
    // Whatever happened, the eject button has to work again.
    let unlocked = t.w.lock(false);
    let summary = result?;
    unlocked?;
    Ok(summary)
}

impl<T: Transport> Trial<'_, '_, T> {
    fn all(&mut self, options: &Options, tape: Option<&Cartridge>, made_with: Option<u32>) -> Result<Summary> {
        self.look()?;
        (self.say)("Formatting. This takes a few minutes");
        let start = Instant::now();
        (self.at)(Stage::Erasing, 0);
        self.w.format_for_ltfs()?;
        (self.say)(&format!("Formatted in {} seconds", start.elapsed().as_secs()));
        // Some warnings come up from formatting alone.
        let early = self.w.drive().alerts().unwrap_or_default();
        (self.at)(Stage::Basics, 0);
        let room = self.partitions()?;
        let full = made_with.map(|m| crate::report::is_full(room, m));
        let codes: Vec<_> = early.iter().map(|a| a.0.to_string()).collect();
        (self.say)(&format!(
            "Room: {:.0} GB. A new tape of this kind has {}. Warnings right after formatting: {}",
            room as f64 * 1.048576 / 1000.0,
            made_with.map_or("?".into(), |m| format!("{} GB", m / 1000)),
            if codes.is_empty() { "none".into() } else { codes.join(", ") }
        ));
        self.name_tape()?;
        self.basics()?;
        (self.say)("Basics: blocks of every size, filemarks, positioning and both partitions work");
        let drive_protects_data = self.protection()?;

        let before = self.w.drive().log(0x17)?;
        let blocks = options.bytes.div_ceil(self.block as u64).max(1);
        let written = self.write_many(blocks)?;
        let between = self.w.drive().log(0x17)?;
        let first = self.w.drive().log(0x03)?;
        let read = self.read_many(blocks)?;
        let last = self.w.drive().log(0x03)?;
        (self.at)(Stage::Jumping, 0);
        self.random_places(blocks)?;
        let after = self.w.drive().log(0x17)?;
        let more = |a: &LogPage, b: &LogPage, id| Some(b.number(id)?.saturating_sub(a.number(id)?));
        self.w.drive().rewind()?;
        let sets = more(&first, &last, 5).filter(|&n| n > 0);
        let corrections = more(&first, &last, 4).zip(sets).map(|(n, sets)| n as f64 * 1000.0 / sets as f64);
        let life = Life {
            maker: tape.map(|t| t.maker.clone()).unwrap_or_default(),
            made: tape.map(|t| t.made.clone()).unwrap_or_default(),
            loads: tape.and_then(|t| t.loads),
            written_mb: tape.and_then(|t| t.written_mb),
            read_mb: tape.and_then(|t| t.read_mb),
            write_retries: before.number(0x03),
            failed_writes: before.number(0x04),
            read_retries: before.number(0x08),
            failed_reads: before.number(0x09),
        };
        if let (Some(n), Some(again)) = (corrections, more(&first, &last, 3)) {
            (self.say)(&format!("Reading back needed {n:.1} stronger corrections per 1,000 data sets, and {again} data sets were read more than once"));
        }
        let ever = |n: Option<u64>| n.map_or("?".into(), |n| n.to_string());
        (self.say)(&format!(
            "The tape's whole life before this: loaded {} times, {} MB written, {} MB read. Writing: {} retries, {} failures. Reading: {} retries, {} failures",
            ever(life.loads), ever(life.written_mb), ever(life.read_mb), ever(life.write_retries), ever(life.failed_writes), ever(life.read_retries), ever(life.failed_reads)
        ));
        Ok(Summary {
            drive_protects_data,
            write: written.speed,
            read,
            hottest: self.hottest,
            stops: more(&before, &between, 0x05),
            write_retries: more(&before, &between, 0x03),
            read_retries: more(&between, &after, 0x08),
            rewrites: written.rewrites,
            steps: written.steps,
            took_mb: written.took_mb,
            corrections,
            read_again: sets.and(more(&first, &last, 3)),
            early,
            full,
            capacity: made_with.map(|m| (room << 20, m as u64 * 1_000_000)),
            life,
        })
    }

    /// Checks the temperature, and whether somebody wants to stop.
    fn look(&mut self) -> Result<u64> {
        if (self.stop)() {
            return Err(Error::Unsupported("Stopped, as asked".into()));
        }
        let now = self.w.drive().log(0x0D)?.degrees().unwrap_or(0);
        self.hottest = self.hottest.max(now);
        if now >= TOO_HOT {
            return Err(Error::Unsupported(format!("{STOPPED_HOT} {now} °C. Let it cool down and improve the airflow")));
        }
        Ok(now)
    }

    /// Returns the size of the whole tape, in megabytes.
    fn partitions(&mut self) -> Result<u64> {
        let p = self.w.drive().log(0x31)?;
        let (index, data) = (p.number(3).unwrap_or(0), p.number(4).unwrap_or(0));
        if index == 0 || data <= index {
            return Err(wrong("the tape wasn't split into a small and a large partition"));
        }
        (self.say)(&format!("Partitions: {index} MB and {data} MB"));
        // Formatting can take no time at all, so see for yourself that nothing is left.
        for partition in [1, 0] {
            self.w.drive().locate(partition, 0)?;
            self.expect(Found::EndOfData)?;
        }
        (self.say)("Both partitions are empty");
        Ok(index + data)
    }

    /// Replaces what the last program left on the chip, so nothing takes this for the volume it used to be.
    fn name_tape(&mut self) -> Result<()> {
        for partition in 0..2 {
            let mut left: Vec<_> = self.w.drive().attributes(partition)?.into_iter().filter(|a| (0x0800..0x0C00).contains(&a.id)).collect();
            if left.is_empty() {
                continue;
            }
            (self.say)(&format!("Formatting left {} old notes on the chip for partition {partition}. Removing them", left.len()));
            left.iter_mut().for_each(|a| a.value.clear());
            self.w.set_chip(partition, &left)?;
            if self.w.drive().attributes(partition)?.iter().any(|a| (0x0800..0x0C00).contains(&a.id) && !a.value.is_empty()) {
                return Err(wrong("old notes stayed on the chip"));
            }
        }
        self.w.set_chip(0, &[
            Attribute::ascii(0x0800, "OPENLTO", 8),
            Attribute::ascii(0x0801, PROGRAM, 32),
            Attribute::ascii(0x0802, env!("CARGO_PKG_VERSION"), 8),
        ])?;
        let chip = self.w.drive().attributes(0)?;
        if !chip.iter().any(|a| a.id == 0x0801 && a.text() == PROGRAM) {
            return Err(wrong("the chip didn't keep the tape's new name"));
        }
        Ok(())
    }

    fn put(&mut self, seed: u64, len: usize) -> Result<Room> {
        fill(&mut self.expected[..len], seed);
        self.w.write(&self.expected[..len])
    }

    /// Reads one block and compares every byte.
    fn check(&mut self, seed: u64, len: usize) -> Result<()> {
        match self.w.drive().read(&mut self.buffer)? {
            Found::Block(n) if n == len => {}
            other => return Err(wrong(&format!("expected a block of {len} bytes and found {other:?}"))),
        }
        fill(&mut self.expected[..len], seed);
        if self.buffer[..len] != self.expected[..len] {
            return Err(wrong(&format!("block {seed} came back different")));
        }
        Ok(())
    }

    fn expect(&mut self, what: Found) -> Result<()> {
        let found = self.w.drive().read(&mut self.buffer)?;
        if found == what { Ok(()) } else { Err(wrong(&format!("expected {what:?} and found {found:?}"))) }
    }

    fn at(&mut self, partition: u32, block: u64) -> Result<()> {
        let p = self.w.drive().position()?;
        if (p.partition, p.block) == (partition, block) { Ok(()) } else { Err(wrong(&format!("expected to be at {partition}/{block}, not {}/{}", p.partition, p.block))) }
    }

    fn basics(&mut self) -> Result<()> {
        // Partition 0: three blocks, a mark, three blocks, a mark.
        let sizes = [1, 511, 4096, 65_536, self.block, self.most.min(1_000_000)];
        self.w.append_to(0)?;
        for (i, len) in sizes.into_iter().enumerate() {
            self.put(i as u64, len)?;
            if i % 3 == 2 {
                self.w.filemarks(1)?;
            }
        }
        self.at(0, 8)?;
        self.w.append_to(1)?;
        self.put(100, 777)?;
        self.w.filemarks(1)?;

        self.w.drive().locate(0, 0)?;
        for (i, len) in sizes.into_iter().enumerate() {
            self.check(i as u64, len)?;
            if i % 3 == 2 {
                self.expect(Found::Filemark)?;
            }
        }
        self.expect(Found::EndOfData)?;
        self.w.drive().locate(0, 5)?;
        self.check(4, sizes[4])?;
        self.w.drive().rewind()?;
        self.w.drive().space_filemarks(1)?;
        self.at(0, 4)?;
        self.w.drive().space_filemarks(-1)?;
        self.at(0, 3)?;
        self.w.drive().to_end_of_data()?;
        self.at(0, 8)?;
        self.w.drive().locate(1, 0)?;
        self.check(100, 777)?;
        self.expect(Found::Filemark)
    }

    /// Turns on the drive's own overwrite protection, if it has any, and tries to break it.
    fn protection(&mut self) -> Result<bool> {
        if !self.w.drive().can_protect_data()? {
            (self.say)("Overwrite protection: this drive can't do it, so OpenLTO has to");
            return Ok(false);
        }
        self.w.protect_data()?;
        self.w.overwrite_from(0, 1)?;
        match self.put(999, 100) {
            Err(Error::Check { sense, .. }) => (self.say)(&format!("Overwrite protection: the drive refused, {sense}")),
            Err(e) => return Err(e),
            Ok(_) => return Err(wrong("the drive overwrote data it was told to protect")),
        }
        self.w.drive().locate(0, 1)?;
        self.check(1, 511)?;
        Ok(true)
    }

    fn write_many(&mut self, blocks: u64) -> Result<Written> {
        if self.w.append_to(1)? != 2 {
            return Err(wrong("the data doesn't end where it should"));
        }
        let first = self.w.drive().log(0x02)?;
        let room = self.w.drive().log(0x31)?.number(2);
        let (mut step, mut steps, mut took_mb) = (first.clone(), vec![], None);
        let mut pace = Pace::new("Writing", blocks, self.block);
        for i in 0..blocks {
            if self.put(1000 + i, self.block)? == Room::NearEnd {
                return Err(wrong("the tape is too small for this much data"));
            }
            (self.at)(Stage::Writing, (i + 1) * self.block as u64);
            if pace.due() {
                let t = self.look()?;
                let now = self.w.drive().log(0x02)?;
                (self.say)(&format!("{}, {}", pace.report(i + 1, t), rewrites(&step, &now)));
                steps.push(Step { bytes: (i + 1) * self.block as u64, speed: pace.speeds.last().copied().unwrap_or(0.0), rewrites: redone(&step, &now) });
                step = now;
            }
        }
        // The time counts until the last byte is really on tape.
        self.w.filemarks(1)?;
        let t = self.look()?;
        let (line, speed) = pace.finish(t);
        (self.say)(&line);
        let last = self.w.drive().log(0x02)?;
        let left = self.w.drive().log(0x31)?.number(2);
        if let (Some(a), Some(b)) = (room, left) {
            let data = (blocks * self.block as u64) >> 20;
            took_mb = Some(a.saturating_sub(b));
            (self.say)(&format!("{} on average. {data} MB of data took {} MB of tape", rewrites(&first, &last), a.saturating_sub(b)));
        }
        Ok(Written { speed, rewrites: redone(&first, &last), steps, took_mb })
    }

    fn read_many(&mut self, blocks: u64) -> Result<Speed> {
        self.w.drive().locate(1, 2)?;
        let mut pace = Pace::new("Reading and comparing", blocks, self.block);
        for i in 0..blocks {
            self.check(1000 + i, self.block)?;
            (self.at)(Stage::Reading, (i + 1) * self.block as u64);
            if pace.due() {
                let t = self.look()?;
                (self.say)(&pace.report(i + 1, t));
            }
        }
        self.expect(Found::Filemark)?;
        self.expect(Found::EndOfData)?;
        let t = self.look()?;
        let (line, speed) = pace.finish(t);
        (self.say)(&line);
        Ok(speed)
    }

    fn random_places(&mut self, blocks: u64) -> Result<()> {
        let mut slowest = Duration::ZERO;
        for n in 1..=5u64 {
            // Spread over the data, and never two in a row.
            let i = (n * 2_654_435_761) % blocks;
            let start = Instant::now();
            self.w.drive().locate(1, 2 + i)?;
            self.check(1000 + i, self.block)?;
            slowest = slowest.max(start.elapsed());
        }
        (self.say)(&format!("Jumping to 5 scattered blocks: all correct, {:.0} seconds at most", slowest.as_secs_f64()));
        Ok(())
    }
}

struct Pace {
    what: &'static str,
    blocks: u64,
    block: usize,
    start: Instant,
    last: Instant,
    last_done: u64,
    speeds: Vec<f64>,
}

fn mb_per_second(bytes: f64, time: Duration) -> f64 {
    bytes / 1e6 / time.as_secs_f64().max(1e-9)
}

impl Pace {
    fn new(what: &'static str, blocks: u64, block: usize) -> Self {
        let now = Instant::now();
        Pace { what, blocks, block, start: now, last: now, last_done: 0, speeds: vec![] }
    }

    fn due(&self) -> bool {
        self.last.elapsed() >= LOOK
    }

    fn report(&mut self, done: u64, temperature: u64) -> String {
        let now = Instant::now();
        let speed = mb_per_second((done - self.last_done) as f64 * self.block as f64, now - self.last);
        self.speeds.push(speed);
        (self.last, self.last_done) = (now, done);
        format!("{}: {:.1} of {:.1} GB, {speed:.0} MB/s, {temperature} °C", self.what, done as f64 * self.block as f64 / 1e9, self.blocks as f64 * self.block as f64 / 1e9)
    }

    fn finish(self, temperature: u64) -> (String, Speed) {
        let average = mb_per_second(self.blocks as f64 * self.block as f64, self.start.elapsed());
        // The first stretch fills the drive's buffer at the speed of the cable, which says nothing about the tape.
        let steady = self.speeds.get(1..).unwrap_or_default();
        let slowest = steady.iter().copied().reduce(f64::min).unwrap_or(average);
        let fastest = steady.iter().copied().reduce(f64::max).unwrap_or(average);
        let line = format!("{} finished: {average:.0} MB/s on average, {slowest:.0} to {fastest:.0} along the way, {temperature} °C", self.what);
        (line, Speed { average, slowest, fastest })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_data_differs_by_block_and_repeats_exactly() {
        let (mut a, mut b, mut c) = ([0u8; 1003], [0u8; 1003], [0u8; 1003]);
        fill(&mut a, 7);
        fill(&mut b, 7);
        fill(&mut c, 8);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(a[1000..].iter().any(|&b| b != 0), "the odd bytes at the end are filled too");
    }
}
