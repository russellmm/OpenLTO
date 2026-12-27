//! A pretend LTO-6 drive whose tapes are folders on disk. It follows the HP LTO-6 manual's rules closely enough to build
//! and test everything above it: variable-length blocks, filemarks, partitions, early warning, append-only mode,
//! cartridge memory, and faults on demand.
//!
//! It isn't proof about real hardware. Where the manual doesn't say what the drive does, the code says so.

use crate::{key, opcode::*, status, Completion, Data, Error, Result, Sense, Transport};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

mod pace;

pub const MAX_BLOCK: usize = 0xFF_FFFF;
const MB: u64 = 1 << 20;
const MARK: u8 = 2;
const BLOCK: u8 = 1;
/// An encrypted block. It begins with its key's name and a sum to recognize the key by.
const SEALED: u8 = 3;
const SEAL: usize = 40;
/// Before each record: its kind, then its length.
const RECORD_HEADER: u64 = 5;

#[derive(Clone, Copy)]
struct Record {
    /// Where the data starts in the file.
    at: u64,
    len: u32,
    mark: bool,
    sealed: bool,
}

/// What a program told the drive about encryption.
#[derive(Clone)]
struct Lock {
    name: Vec<u8>,
    secret: [u8; 32],
}

impl Lock {
    /// Not a cipher. It only makes sure that nobody reads a block by accident without the key.
    fn scramble(&self, at: u64, data: &mut [u8]) {
        let mut x = self.sum() ^ at.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        for chunk in data.chunks_mut(8) {
            x = (x ^ x >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9).wrapping_add(1);
            chunk.iter_mut().zip(x.to_le_bytes()).for_each(|(b, k)| *b ^= k);
        }
    }

    fn sum(&self) -> u64 {
        self.secret.iter().fold(0xCBF2_9CE4_8422_2325, |h, b| (h ^ *b as u64).wrapping_mul(0x0100_0000_01B3))
    }
}

struct Partition {
    file: File,
    records: Vec<Record>,
    capacity: u64,
    used: u64,
}

impl Partition {
    fn open(path: &Path, capacity: u64) -> io::Result<Self> {
        let mut file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        let size = file.metadata()?.len();
        let (mut records, mut used, mut at) = (vec![], 0u64, 0u64);
        while at + RECORD_HEADER <= size {
            let mut h = [0u8; RECORD_HEADER as usize];
            file.seek(SeekFrom::Start(at))?;
            file.read_exact(&mut h)?;
            let len = u32::from_le_bytes([h[1], h[2], h[3], h[4]]);
            let end = at + RECORD_HEADER + len as u64;
            if !matches!(h[0], BLOCK | MARK | SEALED) || end > size {
                break;
            }
            records.push(Record { at: at + RECORD_HEADER, len, mark: h[0] == MARK, sealed: h[0] == SEALED });
            used += len as u64;
            at = end;
        }
        // A record cut short by a crash never made it to tape.
        file.set_len(at)?;
        Ok(Partition { file, records, capacity, used })
    }

    fn end(&self) -> u64 {
        self.records.len() as u64
    }

    /// Writing on tape makes everything after that point unreadable.
    fn cut(&mut self, at: u64) -> io::Result<()> {
        if let Some(first) = self.records.get(at as usize) {
            self.file.set_len(first.at - RECORD_HEADER)?;
            self.used -= self.records[at as usize..].iter().map(|r| r.len as u64).sum::<u64>();
            self.records.truncate(at as usize);
        }
        Ok(())
    }

    fn append(&mut self, kind: u8, data: &[u8]) -> io::Result<()> {
        let at = self.records.last().map_or(0, |r| r.at + r.len as u64);
        let mut head = [kind, 0, 0, 0, 0];
        head[1..].copy_from_slice(&(data.len() as u32).to_le_bytes());
        self.file.seek(SeekFrom::Start(at))?;
        self.file.write_all(&head)?;
        self.file.write_all(data)?;
        self.records.push(Record { at: at + RECORD_HEADER, len: data.len() as u32, mark: kind == MARK, sealed: kind == SEALED });
        self.used += data.len() as u64;
        Ok(())
    }

    fn left(&self) -> u64 {
        self.capacity.saturating_sub(self.used)
    }
}

/// A pretend cartridge.
pub struct Tape {
    dir: PathBuf,
    capacity: u64,
    partitions: Vec<Partition>,
    /// Cartridge memory written by programs, by partition and attribute number.
    attributes: BTreeMap<(u8, u16), Vec<u8>>,
    pub serial: String,
    pub write_protected: bool,
    loads: u64,
    /// Goes up when the contents change, so notes on the chip can be told from outdated ones.
    changes: u32,
    /// Somebody may have noted `changes`, so the next change has to count.
    changes_seen: bool,
    /// Something was written, and the tape hasn't moved from there yet.
    open_end: bool,
}

impl Tape {
    /// A blank cartridge in a new folder.
    pub fn create(dir: &Path, serial: &str, capacity: u64) -> io::Result<Tape> {
        fs::create_dir(dir)?;
        let mut tape = Tape {
            dir: dir.into(),
            capacity,
            partitions: vec![],
            attributes: BTreeMap::new(),
            serial: serial.into(),
            write_protected: false,
            loads: 0,
            changes: 0,
            changes_seen: true,
            open_end: false,
        };
        tape.partition(&[capacity])?;
        Ok(tape)
    }

    pub fn open(dir: &Path) -> io::Result<Tape> {
        let bad = |what: &str| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {what}", dir.display()));
        let mut tape = Tape {
            dir: dir.into(),
            capacity: 0,
            partitions: vec![],
            attributes: BTreeMap::new(),
            serial: String::new(),
            write_protected: false,
            loads: 0,
            changes: 0,
            changes_seen: true,
            open_end: false,
        };
        let mut sizes = vec![];
        for line in fs::read_to_string(dir.join("cartridge.txt"))?.lines() {
            let (name, value) = line.split_once('=').ok_or_else(|| bad("damaged cartridge.txt"))?;
            let number = |v: &str| v.parse::<u64>().map_err(|_| bad("damaged number in cartridge.txt"));
            match name {
                "serial" => tape.serial = value.into(),
                "capacity" => tape.capacity = number(value)?,
                "loads" => tape.loads = number(value)?,
                "changes" => tape.changes = number(value)? as u32,
                "write_protected" => tape.write_protected = value == "yes",
                "partition" => sizes.push(number(value)?),
                _ => {
                    let parsed = name.strip_prefix("attribute ").and_then(|n| n.split_once(' ')).and_then(|(p, id)| {
                        let bytes: Option<Vec<u8>> =
                            (0..value.len()).step_by(2).map(|i| u8::from_str_radix(value.get(i..i + 2)?, 16).ok()).collect();
                        Some(((p.parse().ok()?, u16::from_str_radix(id, 16).ok()?), bytes?))
                    });
                    let (id, bytes) = parsed.ok_or_else(|| bad("damaged attribute in cartridge.txt"))?;
                    tape.attributes.insert(id, bytes);
                }
            }
        }
        for (i, size) in sizes.iter().enumerate() {
            tape.partitions.push(Partition::open(&dir.join(format!("partition{i}.dat")), *size)?);
        }
        if tape.partitions.is_empty() {
            return Err(bad("no partitions"));
        }
        Ok(tape)
    }

    fn save(&self) -> io::Result<()> {
        let mut s = format!(
            "serial={}\ncapacity={}\nloads={}\nchanges={}\nwrite_protected={}\n",
            self.serial,
            self.capacity,
            self.loads,
            self.changes,
            if self.write_protected { "yes" } else { "no" }
        );
        for p in &self.partitions {
            s += &format!("partition={}\n", p.capacity);
        }
        for ((p, id), v) in &self.attributes {
            s += &format!("attribute {p} {id:04X}={}\n", v.iter().map(|b| format!("{b:02X}")).collect::<String>());
        }
        fs::write(self.dir.join("cartridge.txt"), s)
    }

    /// The contents are about to change.
    fn change(&mut self) -> io::Result<()> {
        if std::mem::take(&mut self.changes_seen) {
            self.changes += 1;
            self.save()?;
        }
        Ok(())
    }

    /// The tape is about to move. The real drive ends what was written first, and that counts as a change of its own
    /// (measured on 2026-12-23).
    fn leave(&mut self) -> io::Result<()> {
        if std::mem::take(&mut self.open_end) {
            self.changes_seen = true;
            self.change()?;
        }
        Ok(())
    }

    /// Erases everything and divides the tape again.
    fn partition(&mut self, sizes: &[u64]) -> io::Result<()> {
        for i in 0..self.partitions.len() {
            fs::remove_file(self.dir.join(format!("partition{i}.dat")))?;
        }
        self.partitions.clear();
        // The notes stay, as on the real drive, unless their partition is gone.
        self.attributes.retain(|(p, _), _| (*p as usize) < sizes.len());
        for (i, size) in sizes.iter().enumerate() {
            self.partitions.push(Partition::open(&self.dir.join(format!("partition{i}.dat")), *size)?);
        }
        self.save()
    }
}

/// A pretend cleaning cartridge. It goes in, works for a while, and comes back out by itself.
pub struct CleaningCartridge {
    pub uses: u32,
    pub limit: u32,
    /// The drive recognizes it as an LTO Ultrium Universal cleaning cartridge.
    pub right_kind: bool,
    /// How many times the drive can be asked what it's doing before it's done.
    pub looks: u32,
}

/// Something that goes wrong on purpose.
pub struct Fault {
    /// The command it happens to.
    pub opcode: u8,
    /// How many of those commands work first.
    pub after: usize,
    pub effect: Effect,
}

pub enum Effect {
    /// The drive answers with this and does nothing.
    Refuse(Sense),
    /// The cable is pulled: this and every later command fails.
    Unplug,
}

pub struct VirtualDrive {
    tape: Option<Tape>,
    ready: bool,
    partition: u8,
    block: u64,
    attention: Option<Sense>,
    append_only: bool,
    /// The one place append-only mode has been told to allow a write.
    overwrite_at: Option<(u8, u64)>,
    format_allowed: bool,
    new_partitions: Option<Vec<u64>>,
    removal_prevented: bool,
    connected: bool,
    faults: Vec<Fault>,
    /// Some LTO-6 drives can't be told to refuse overwriting.
    pub can_be_append_only: bool,
    cleaner: Option<CleaningCartridge>,
    cleaner_uses: Option<u32>,
    pub cleanings: u32,
    loads: u32,
    /// TapeAlert flags; flag 1 is the highest bit.
    pub alerts: u64,
    /// Pieces it says it wrote twice for each data set, to play a worn tape.
    pub rewrites: u32,
    /// Stronger corrections it says it needed for every 1,000 data sets read, and data sets it couldn't write or read.
    pub corrections: u64,
    pub failed: u16,
    /// How often it says it had to try again, writing and reading.
    pub retries: [u32; 2],
    read_bytes: u64,
    /// Bytes it was given, and the part it says was left after compressing. It doesn't really compress.
    given: u64,
    pub squeeze: f64,
    pub temperature: u8,
    /// It says that it was too hot once, and that the tape was.
    pub was_too_hot: bool,
    pub tape_was_too_hot: bool,
    pace: Option<pace::Pace>,
    /// The key it has. Everything written now is encrypted with it.
    crypt: Option<Lock>,
    /// Older drives and some others can't encrypt.
    pub can_encrypt: bool,
}

/// What a command did: bytes moved, or the drive's objection.
type Answer = std::result::Result<usize, Failure>;

enum Failure {
    /// Sense data, with the bytes that moved anyway.
    Sense(Sense, usize),
    Disk(io::Error),
}

impl From<Sense> for Failure {
    fn from(s: Sense) -> Self {
        Failure::Sense(s, 0)
    }
}

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Failure::Disk(e)
    }
}

fn bad_field() -> Failure {
    Sense::new(key::ILLEGAL_REQUEST, 0x24, 0x00).into()
}

/// Hands over as much as was asked for, as a real drive does.
fn reply(data: Data<'_>, allocation: usize, bytes: &[u8]) -> Answer {
    let Data::In(out) = data else { return if allocation == 0 { Ok(0) } else { Err(bad_field()) } };
    let n = bytes.len().min(allocation).min(out.len());
    out[..n].copy_from_slice(&bytes[..n]);
    Ok(n)
}

/// Binary, ASCII or text, for the entries programs may write.
fn attribute_format(id: u16) -> u8 {
    match id {
        0x0805 | 0x080A | 0x080C | 0x0820 | 0x0821 | 0x1623 => 0,
        0x0803 | 0x0807..=0x0809 => 2,
        _ => 1,
    }
}

fn be(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |n, &b| n << 8 | b as u64)
}

impl Default for VirtualDrive {
    fn default() -> Self {
        VirtualDrive {
            tape: None,
            ready: false,
            partition: 0,
            block: 0,
            attention: Some(Sense::new(key::UNIT_ATTENTION, 0x29, 0x00)),
            append_only: false,
            overwrite_at: None,
            format_allowed: false,
            new_partitions: None,
            removal_prevented: false,
            connected: true,
            faults: vec![],
            can_be_append_only: true,
            cleaner: None,
            cleaner_uses: None,
            cleanings: 3,
            loads: 120,
            alerts: 0,
            rewrites: 0,
            corrections: 0,
            failed: 0,
            retries: [0; 2],
            read_bytes: 0,
            given: 0,
            squeeze: 1.0,
            temperature: 34,
            was_too_hot: false,
            tape_was_too_hot: false,
            pace: None,
            crypt: None,
            can_encrypt: true,
        }
    }
}

impl VirtualDrive {
    /// A drive that was just switched on, with no tape in it.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, mut tape: Tape) -> io::Result<()> {
        tape.loads += 1;
        tape.changes_seen = true;
        tape.save()?;
        self.tape = Some(tape);
        self.loads += 1;
        self.load();
        Ok(())
    }

    /// Loading a cartridge clears what the last one was blamed for. Seen on the real drive for flag 11 (cleaning
    /// cartridge); assumed for the two that go with it.
    fn forget_last_cartridge(&mut self) {
        self.alerts &= !(1 << (64 - 11) | 1 << (64 - 22) | 1 << (64 - 23));
    }

    fn load(&mut self) {
        self.forget_last_cartridge();
        (self.ready, self.partition, self.block) = (true, 0, 0);
        (self.append_only, self.overwrite_at, self.format_allowed, self.new_partitions) = (false, None, false, None);
        self.attention = Some(Sense::new(key::UNIT_ATTENTION, 0x28, 0x00));
    }

    /// Puts in a cleaning cartridge. How the real drive answers while one is inside is from the manual's descriptions,
    /// not yet from watching it.
    pub fn insert_cleaner(&mut self, cartridge: CleaningCartridge) {
        assert!(self.tape.is_none(), "there's a tape in the drive");
        self.loads += 1;
        self.forget_last_cartridge();
        self.cleaner = Some(cartridge);
        self.set_alert(11);
    }

    /// Raises a TapeAlert warning, 1 to 64.
    pub fn set_alert(&mut self, flag: u8) {
        self.alerts |= 1 << (64 - flag);
    }

    /// Cleaning moves on each time somebody asks the drive what it's doing.
    fn clean(&mut self) -> bool {
        let Some(c) = &mut self.cleaner else { return false };
        let refused = if !c.right_kind {
            Some(23)
        } else if c.uses >= c.limit {
            Some(22)
        } else {
            None
        };
        if refused.is_none() && c.looks > 0 {
            c.looks -= 1;
            return true;
        }
        if let Some(flag) = refused {
            self.set_alert(flag);
        } else {
            self.cleaner_uses = Some(c.uses + 1);
            self.cleanings += 1;
            // Cleaned, so the drive no longer asks for it.
            self.alerts &= !(1 << (64 - 20) | 1 << (64 - 21));
        }
        self.cleaner = None;
        false
    }

    /// Takes as long for everything as a real LTO-6 drive, or a number of times less.
    pub fn at_real_speed(&mut self, faster: f64) {
        self.pace = Some(pace::Pace::new(faster));
    }

    /// The partition, and bytes from its start.
    fn place(&self) -> pace::At {
        let p = self.tape.as_ref().and_then(|t| t.partitions.get(self.partition as usize));
        let bytes = p.and_then(|p| self.block.checked_sub(1).and_then(|b| p.records.get(b as usize))).map_or(0, |r| r.at + r.len as u64);
        (self.partition, bytes)
    }

    /// Takes the tape out by hand.
    pub fn take(&mut self) -> Option<Tape> {
        self.ready = false;
        self.crypt = None;
        self.tape.take()
    }

    pub fn fail(&mut self, fault: Fault) {
        self.faults.push(fault);
    }

    pub fn reconnect(&mut self) {
        self.connected = true;
        self.attention = Some(Sense::new(key::UNIT_ATTENTION, 0x29, 0x00));
    }

    fn loaded(&mut self) -> std::result::Result<&mut Tape, Failure> {
        if self.cleaner.is_some() {
            return Err(Sense::new(key::NOT_READY, 0x30, 0x03).into());
        }
        let no_tape = Sense::new(key::NOT_READY, 0x3A, 0x00);
        if !self.ready {
            return Err(no_tape.into());
        }
        self.tape.as_mut().ok_or(no_tape.into())
    }

    fn here(&mut self) -> std::result::Result<&mut Partition, Failure> {
        let p = self.partition as usize;
        Ok(&mut self.loaded()?.partitions[p])
    }

    /// Everything that has to be true before the tape may change at the current position.
    fn may_write(&mut self) -> std::result::Result<(), Failure> {
        if self.loaded()?.write_protected {
            return Err(Sense::new(key::DATA_PROTECT, 0x27, 0x00).into());
        }
        let end = self.here()?.end();
        let here = (self.partition, self.block);
        if self.append_only && self.block != end && self.overwrite_at != Some(here) {
            // The manual doesn't give the exact sense code. Phase 1 checks it on the real drive.
            return Err(Sense::new(key::DATA_PROTECT, 0x30, 0x0C).into());
        }
        self.overwrite_at = None;
        self.loaded()?.change()?;
        Ok(())
    }

    fn write(&mut self, cdb: &[u8], data: Data<'_>) -> Answer {
        let len = be(&cdb[2..5]) as usize;
        let Data::Out(bytes) = data else { return if len == 0 { Ok(0) } else { Err(bad_field()) } };
        if cdb[1] & 1 != 0 || len != bytes.len() {
            return Err(bad_field());
        }
        if len == 0 {
            return Ok(0);
        }
        self.may_write()?;
        let at = self.block;
        let lock = self.crypt.clone();
        let p = self.here()?;
        p.cut(at)?;
        if p.left() < len as u64 {
            let full = Sense { end_of_medium: true, information: Some(len as i64), ..Sense::new(key::VOLUME_OVERFLOW, 0x00, 0x02) };
            return Err(full.into());
        }
        match &lock {
            None => p.append(BLOCK, bytes)?,
            Some(k) => {
                let mut b = k.name.clone();
                b.resize(32, 0);
                b.extend(k.sum().to_le_bytes());
                b.extend(bytes);
                k.scramble(at, &mut b[SEAL..]);
                p.append(SEALED, &b)?;
            }
        }
        let near_end = p.left() < p.capacity / 50;
        self.given += len as u64;
        // Where the first encrypted block is. What was cut off doesn't count anymore.
        let first = (self.partition, 0x0224);
        let t = self.loaded()?;
        let known = t.attributes.get(&first).map(|v| be(v));
        let now = known.filter(|k| *k < at).or(lock.is_some().then_some(at));
        if now != known {
            match now {
                Some(n) => drop(t.attributes.insert(first, n.to_be_bytes().to_vec())),
                None => drop(t.attributes.remove(&first)),
            }
            t.save()?;
        }
        self.block += 1;
        self.loaded()?.open_end = true;
        if near_end {
            // The block is on tape. This is only a warning.
            return Err(Failure::Sense(Sense { end_of_medium: true, ..Sense::new(key::NO_SENSE, 0x00, 0x02) }, len));
        }
        Ok(len)
    }

    fn read(&mut self, cdb: &[u8], data: Data<'_>) -> Answer {
        let asked = be(&cdb[2..5]) as usize;
        let ignore_length = cdb[1] & 2 != 0;
        if cdb[1] & 1 != 0 {
            return Err(bad_field());
        }
        let at = self.block as usize;
        let lock = self.crypt.clone();
        let p = self.here()?;
        if asked == 0 {
            return Ok(0);
        }
        let Data::In(out) = data else { return Err(bad_field()) };
        let Some(&r) = p.records.get(at) else {
            return Err(Sense { information: Some(asked as i64), ..Sense::new(key::BLANK_CHECK, 0x00, 0x05) }.into());
        };
        if r.mark {
            self.block += 1;
            return Err(Sense { filemark: true, information: Some(asked as i64), ..Sense::new(key::NO_SENSE, 0x00, 0x01) }.into());
        }
        let mut len = r.len as usize;
        p.file.seek(SeekFrom::Start(r.at))?;
        if r.sealed {
            let mut seal = [0u8; SEAL];
            p.file.read_exact(&mut seal)?;
            let sum = u64::from_le_bytes(seal[32..].try_into().unwrap_or_default());
            match &lock {
                None => return Err(Sense::new(key::DATA_PROTECT, 0x74, 0x01).into()),
                Some(k) if k.sum() != sum => return Err(Sense::new(key::DATA_PROTECT, 0x74, 0x03).into()),
                Some(_) => len -= SEAL,
            }
        }
        let n = len.min(asked).min(out.len());
        p.file.read_exact(&mut out[..n])?;
        if let Some(k) = lock.filter(|_| r.sealed) {
            k.scramble(at as u64, &mut out[..n]);
        }
        self.block += 1;
        self.read_bytes += n as u64;
        let difference = asked as i64 - len as i64;
        if difference != 0 && !ignore_length {
            return Err(Failure::Sense(Sense { wrong_length: true, information: Some(difference), ..Default::default() }, n));
        }
        Ok(n)
    }

    fn write_filemarks(&mut self, cdb: &[u8]) -> Answer {
        let count = be(&cdb[2..5]);
        self.loaded()?;
        // Zero marks means "finish writing what's in the buffer".
        if count == 0 {
            return Ok(0);
        }
        self.may_write()?;
        let at = self.block;
        let p = self.here()?;
        p.cut(at)?;
        for _ in 0..count {
            p.append(MARK, &[])?;
        }
        self.block += count;
        self.loaded()?.open_end = true;
        Ok(0)
    }

    fn space(&mut self, code: u8, count: i64) -> Answer {
        let start = self.block;
        self.loaded()?.leave()?;
        let p = self.here()?;
        let end = p.end();
        let mut at = start;
        let mut left = count.unsigned_abs();
        let mut stop = None;
        match code {
            3 => at = end,
            0 | 1 => {
                while left > 0 {
                    let next = if count > 0 { p.records.get(at as usize) } else { at.checked_sub(1).map(|i| &p.records[i as usize]) };
                    let Some(r) = next else {
                        stop = Some(if count > 0 {
                            Sense::new(key::BLANK_CHECK, 0x00, 0x05)
                        } else {
                            Sense { end_of_medium: true, ..Sense::new(key::NO_SENSE, 0x00, 0x04) }
                        });
                        break;
                    };
                    let mark = r.mark;
                    at = if count > 0 { at + 1 } else { at - 1 };
                    if mark == (code == 1) {
                        left -= 1;
                    } else if mark {
                        stop = Some(Sense { filemark: true, ..Sense::new(key::NO_SENSE, 0x00, 0x01) });
                        break;
                    }
                }
            }
            _ => return Err(bad_field()),
        }
        self.block = at;
        match stop {
            Some(s) => Err(Sense { information: Some(left as i64), ..s }.into()),
            None => Ok(0),
        }
    }

    fn locate(&mut self, partition: Option<u8>, block: u64) -> Answer {
        let target = partition.unwrap_or(self.partition);
        let tape = self.loaded()?;
        tape.leave()?;
        let Some(p) = tape.partitions.get(target as usize) else { return Err(bad_field()) };
        let end = p.end();
        self.partition = target;
        self.block = block.min(end);
        if block > end {
            return Err(Sense::new(key::BLANK_CHECK, 0x00, 0x05).into());
        }
        Ok(0)
    }

    fn format(&mut self, cdb: &[u8]) -> Answer {
        if (self.partition, self.block) != (0, 0) {
            self.loaded()?;
            return Err(Sense::new(key::ILLEGAL_REQUEST, 0x3B, 0x0C).into());
        }
        if self.append_only && !self.format_allowed {
            self.loaded()?;
            return Err(Sense::new(key::DATA_PROTECT, 0x30, 0x0C).into());
        }
        let wanted = self.new_partitions.clone();
        let tape = self.loaded()?;
        if tape.write_protected {
            return Err(Sense::new(key::DATA_PROTECT, 0x27, 0x00).into());
        }
        let sizes = match cdb[2] & 0x0F {
            0 => vec![tape.capacity],
            1 | 2 => wanted.unwrap_or_else(|| vec![tape.capacity]),
            _ => return Err(bad_field()),
        };
        // Code 1 on a tape that's already divided this way keeps everything on it, as the real drive does.
        let same = tape.partitions.iter().map(|p| p.capacity).eq(sizes.iter().copied());
        if cdb[2] & 0x0F != 1 || !same {
            tape.changes_seen = true;
            tape.change()?;
            tape.partition(&sizes)?;
            tape.attributes.retain(|(_, id), _| *id != 0x0224);
            tape.save()?;
        }
        self.format_allowed = false;
        Ok(0)
    }

    fn allow_overwrite(&mut self, cdb: &[u8]) -> Answer {
        self.loaded()?;
        let place = (cdb[3], be(&cdb[4..12]));
        match cdb[2] & 0x0F {
            0 => (self.overwrite_at, self.format_allowed) = (None, false),
            1 if place == (self.partition, self.block) => self.overwrite_at = Some(place),
            2 => self.format_allowed = true,
            _ => return Err(bad_field()),
        }
        Ok(0)
    }

    fn mode_sense(&mut self, cdb: &[u8], data: Data<'_>) -> Answer {
        let protected = self.tape.as_ref().is_some_and(|t| self.ready && t.write_protected);
        let mut b = vec![0, 0, 0, 0x10 | (protected as u8) << 7, 0, 0, 0, 0];
        if cdb[1] & 0x08 == 0 {
            b[7] = 8;
            b.extend([0x5A, 0, 0, 0, 0, 0, 0, 0]);
        }
        let which_can_change = cdb[2] >> 6 == 1;
        match (cdb[2] & 0x3F, cdb[3]) {
            (0x00, 0) => {}
            (0x10, 1) if which_can_change => {
                let mut page = [0u8; 32];
                page[..6].copy_from_slice(&[0x50, 0x01, 0, 0x1C, 0, (self.can_be_append_only as u8) * 0xF0]);
                b.extend(page);
            }
            (0x0F, 0) => b.extend([0x0F, 14, 0xC0, 0x80, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0]),
            (0x10, 1) => {
                let mut page = [0u8; 32];
                page[..6].copy_from_slice(&[0x50, 0x01, 0, 0x1C, 0, (self.append_only as u8) << 4 | 2]);
                b.extend(page);
            }
            (0x11, 0) => {
                let sizes: Vec<u64> = self.loaded()?.partitions.iter().map(|p| p.capacity).collect();
                b.extend([0x11, 14, 3, sizes.len() as u8 - 1, 0x3C, 3, 9, 0]);
                b.extend((0..4).flat_map(|i| (sizes.get(i).map_or(0, |s| s / 1_000_000_000).min(0xFFFF) as u16).to_be_bytes()));
            }
            _ => return Err(bad_field()),
        }
        let len = (b.len() - 2) as u16;
        b[..2].copy_from_slice(&len.to_be_bytes());
        reply(data, be(&cdb[7..9]) as usize, &b)
    }

    fn mode_select(&mut self, data: Data<'_>) -> Answer {
        let bad_list = || Failure::from(Sense::new(key::ILLEGAL_REQUEST, 0x26, 0x00));
        let Data::Out(b) = data else { return Ok(0) };
        if b.len() < 8 {
            return Err(bad_list());
        }
        let mut page = b.get(8 + be(&b[6..8]) as usize..).ok_or_else(bad_list)?;
        while !page.is_empty() {
            let (code, long) = (page[0] & 0x3F, page[0] & 0x40 != 0);
            let head = if long { 4 } else { 2 };
            let len = page.get(if long { 2..4 } else { 1..2 }).map(be).ok_or_else(bad_list)? as usize;
            let body = page.get(head..head + len).ok_or_else(bad_list)?;
            match (code, long) {
                (0x10, true) if page[1] == 1 && len >= 2 => {
                    let on = body[1] >> 4 == 1;
                    if on && !self.can_be_append_only {
                        return Err(bad_list());
                    }
                    self.append_only = on;
                }
                (0x0F, false) => {}
                (0x11, false) if len >= 6 => {
                    let count = body[1] as usize + 1;
                    let unit = 10u64.checked_pow((body[4] & 0x0F) as u32).ok_or_else(bad_list)?;
                    let capacity = self.loaded()?.capacity;
                    let asked: Vec<u64> = body[6..].as_chunks::<2>().0.iter().take(count).map(|b| be(b)).collect();
                    if count > 4 || asked.len() != count || asked.iter().filter(|&&s| s == 0xFFFF).count() > 1 {
                        return Err(bad_list());
                    }
                    let fixed: u64 = asked.iter().filter(|&&s| s != 0xFFFF).map(|s| s.saturating_mul(unit)).fold(0, u64::saturating_add);
                    let rest = capacity.checked_sub(fixed).ok_or_else(bad_list)?;
                    self.new_partitions = Some(asked.iter().map(|&s| if s == 0xFFFF { rest } else { s * unit }).collect());
                }
                _ => return Err(bad_list()),
            }
            page = &page[head + len..];
        }
        Ok(b.len())
    }

    fn log_sense(&mut self, cdb: &[u8], data: Data<'_>) -> Answer {
        let page = cdb[2] & 0x3F;
        let cleaning = page == 0x11 && self.clean();
        let mut b: Vec<u8> = vec![];
        let mut add = |code: u16, value: &[u8]| {
            b.extend(code.to_be_bytes());
            b.extend([0x03, value.len() as u8]);
            b.extend(value);
        };
        let tape = if self.ready { self.tape.as_ref() } else { None };
        match page {
            0x00 => b = vec![0x00, 0x02, 0x03, 0x0C, 0x0D, 0x11, 0x12, 0x14, 0x17, 0x2E, 0x31, 0x34, 0x3E],
            0x0C => {
                add(0x0000, &self.given.to_be_bytes());
                add(0x0001, &((self.given as f64 * self.squeeze) as u64).to_be_bytes());
                add(0x0100, &(self.alerts >> (64 - 21) & 1).to_be_bytes());
            }
            0x11 => add(0, &[0, 0, cleaning as u8, 0]),
            0x02 => {
                let sets = tape.map_or(0, |t| t.partitions.iter().map(|p| p.used).sum::<u64>() / 2_472_960) as u32;
                (0..7).for_each(|i| add(i, &[0, 0, 0, 0, sets * self.rewrites, sets, 0][i as usize].to_be_bytes()));
            }
            0x03 => {
                let sets = self.read_bytes / 2_472_960;
                [0, 0, 0, 0, sets * self.corrections / 1000, sets, 0].iter().enumerate().for_each(|(i, n)| add(i as u16, &(*n as u32).to_be_bytes()));
            }
            0x34 => [0u16, 1600, 1600, 1600, 1600].iter().enumerate().for_each(|(i, n)| add(i as u16, &n.to_be_bytes())),
            0x3E => add(3, &self.cleaner_uses.unwrap_or(u32::MAX).to_be_bytes()),
            0x0D => {
                add(0, &[0, self.temperature]);
                add(1, &[0, 0xFF]);
            }
            0x12 => add(0, &self.alerts.to_be_bytes()),
            0x14 => {
                for (code, value) in [(0u16, self.loads), (1, self.cleanings), (2, 9000), (3, 400), (8, 12), (0x0C, 80), (0x0E, 0), (0x0F, 0)] {
                    add(code, &value.to_be_bytes());
                }
                add(0x06, &if self.was_too_hot { 8000u32 } else { 0 }.to_be_bytes());
                add(0x40, b"VIRTUAL001");
                add(0x81, &(self.was_too_hot as u16).to_be_bytes());
            }
            0x17 => {
                if let Some(t) = tape {
                    let written = t.partitions.iter().map(|p| p.used).sum::<u64>() / 1_000_000;
                    add(0x00, &[1]);
                    add(0x01, &(t.loads as u32).to_be_bytes());
                    add(0x03, &self.retries[0].to_be_bytes());
                    add(0x04, &self.failed.to_be_bytes());
                    add(0x08, &self.retries[1].to_be_bytes());
                    add(0x09, &0u16.to_be_bytes());
                    add(0x10, &written.to_be_bytes());
                    add(0x40, format!("{:32}", t.serial).as_bytes());
                    add(0x43, b"OPENLTO ");
                    add(0x80, &[t.write_protected as u8]);
                    add(0x81, &[0]);
                    add(0x82, &[self.tape_was_too_hot as u8]);
                } else {
                    add(0x00, &[0]);
                }
            }
            0x2E => {
                for flag in 0..64 {
                    add(flag + 1, &[(self.alerts >> (63 - flag) & 1) as u8]);
                }
                self.alerts = 0;
            }
            0x31 => {
                let parts = tape.map_or(&[][..], |t| &t.partitions);
                for (i, codes) in [(1u16, 3u16), (2, 4), (5, 7), (6, 8)].iter().enumerate() {
                    let (left, total) = parts.get(i).map_or((0, 0), |p| (p.left() / MB, p.capacity / MB));
                    add(codes.0, &(left as u32).to_be_bytes());
                    add(codes.1, &(total as u32).to_be_bytes());
                }
            }
            _ => return Err(bad_field()),
        }
        let mut out = vec![page, 0];
        out.extend((b.len() as u16).to_be_bytes());
        out.extend(b);
        reply(data, be(&cdb[7..9]) as usize, &out)
    }

    fn read_attribute(&mut self, cdb: &[u8], data: Data<'_>) -> Answer {
        // The chip can be read as soon as a cartridge is in the drive, threaded or not.
        if let Some(c) = &self.cleaner {
            let mut b = vec![0, 0, 0, 13, 0x04, 0x08, 0x80, 0, 1, 1, 0x04, 0x09, 0x80, 0, 2];
            b.extend((c.limit as u16).to_be_bytes());
            return reply(data, be(&cdb[10..14]) as usize, &b);
        }
        let tape = self.tape.as_mut().ok_or(Sense::new(key::NOT_READY, 0x3A, 0x00))?;
        tape.changes_seen = true;
        let number = cdb[7];
        let p = tape.partitions.get(number as usize).ok_or_else(bad_field)?;
        let padded = |s: &str, n: usize| format!("{s:n$}").into_bytes();
        let mut all: BTreeMap<u16, (u8, Vec<u8>)> = BTreeMap::new();
        for (id, format, value) in [
            (0x0000, 0, (p.left() / MB).to_be_bytes().to_vec()),
            (0x0001, 0, (p.capacity / MB).to_be_bytes().to_vec()),
            (0x0003, 0, tape.loads.to_be_bytes().to_vec()),
            (0x0005, 1, padded("LTO-CVE", 8)),
            (0x0006, 0, vec![0x5A]),
            (0x0009, 0, tape.changes.to_be_bytes().to_vec()),
            (0x0400, 1, padded("OPENLTO", 8)),
            (0x0401, 1, padded(&tape.serial, 32)),
            (0x0402, 0, 846u32.to_be_bytes().to_vec()),
            (0x0405, 0, vec![0x5A]),
            (0x0406, 1, padded("20261223", 8)),
            (0x0408, 0, vec![0]),
        ] {
            all.insert(id, (0x80 | format, value));
        }
        for ((part, id), v) in &tape.attributes {
            if *part == number {
                all.insert(*id, (attribute_format(*id), v.clone()));
            }
        }
        let first = be(&cdb[8..10]) as u16;
        let mut b = vec![0u8; 4];
        match cdb[1] & 0x1F {
            0 => {
                if !all.contains_key(&first) && first != 0 {
                    return Err(bad_field());
                }
                for (id, (flags, v)) in all.range(first..) {
                    b.extend(id.to_be_bytes());
                    b.push(*flags);
                    b.extend((v.len() as u16).to_be_bytes());
                    b.extend(v);
                }
            }
            1 => b.extend(all.range(first..).flat_map(|(id, _)| id.to_be_bytes())),
            3 => b.extend([0, tape.partitions.len() as u8]),
            _ => return Err(bad_field()),
        }
        let len = (b.len() - 4) as u32;
        b[..4].copy_from_slice(&len.to_be_bytes());
        reply(data, be(&cdb[10..14]) as usize, &b)
    }

    fn write_attribute(&mut self, cdb: &[u8], data: Data<'_>) -> Answer {
        let Data::Out(b) = data else { return Ok(0) };
        let bad_list = || Failure::from(Sense::new(key::ILLEGAL_REQUEST, 0x26, 0x00));
        let number = cdb[7];
        let tape = self.loaded()?;
        if number as usize >= tape.partitions.len() {
            return Err(bad_field());
        }
        let mut rest = b.get(4..).ok_or_else(bad_list)?;
        let mut new = vec![];
        while !rest.is_empty() {
            let head = rest.get(..5).ok_or_else(bad_list)?;
            let (id, len) = (be(&head[..2]) as u16, be(&head[3..5]) as usize);
            let value = rest.get(5..5 + len).ok_or_else(bad_list)?;
            // The real drive refuses an entry whose format isn't the standard one, even to remove it.
            if !((0x0800..0x0C00).contains(&id) || id == 0x1623) || head[2] & 3 != attribute_format(id) {
                return Err(bad_list());
            }
            new.push((id, value.to_vec()));
            rest = &rest[5 + len..];
        }
        for (id, value) in new {
            // Writing an empty value deletes it.
            if value.is_empty() {
                tape.attributes.remove(&(number, id));
            } else {
                tape.attributes.insert((number, id), value);
            }
        }
        tape.save()?;
        Ok(b.len())
    }

    fn inquiry(&self, cdb: &[u8], data: Data<'_>) -> Answer {
        let b = match (cdb[1] & 1, cdb[2]) {
            (0, 0) => {
                let mut b = vec![0u8; 36];
                b[..5].copy_from_slice(&[0x01, 0x80, 0x06, 0x02, 31]);
                b[8..36].copy_from_slice(b"OPENLTO Virtual LTO-6   0001");
                b
            }
            (1, 0x00) => vec![1, 0x00, 0, 2, 0x00, 0x80],
            (1, 0x80) => [&[1, 0x80, 0, 10][..], b"VIRTUAL001"].concat(),
            _ => return Err(bad_field()),
        };
        reply(data, be(&cdb[3..5]) as usize, &b)
    }

    fn about_encryption(&mut self, cdb: &[u8], data: Data<'_>) -> Answer {
        let page = be(&cdb[2..4]) as u16;
        let mut b = match page {
            0x10 => {
                let mut b = vec![0u8; 40];
                // Set by programs, and by this computer. Then the one algorithm, from byte 16 on.
                (b[0], b[16], b[19]) = (0x09, 1, 0x14);
                (b[20], b[21], b[26], b[27]) = (0x80 | 0x20 | 0x10 | 2 << 2 | 2, 2 << 6, 0, 0x20);
                b[36..40].copy_from_slice(&[0, 1, 0, 0x14]);
                b
            }
            0x20 => {
                let mut b = vec![0u8; 20];
                if let Some(k) = &self.crypt {
                    (b[1], b[2], b[3], b[9]) = (2, 3, 1, 2);
                    b.extend([0, 0, 0, k.name.len() as u8]);
                    b.extend(&k.name);
                }
                b
            }
            0x21 => {
                let (at, lock) = (self.block, self.crypt.clone());
                let p = self.here()?;
                let r = p.records.get(at as usize).copied();
                let mut b = vec![0u8; 12];
                b[..8].copy_from_slice(&at.to_be_bytes());
                b[8] = match r {
                    None => 1,
                    Some(r) if r.mark => 2,
                    Some(r) if !r.sealed => 3,
                    Some(r) => {
                        let mut seal = [0u8; SEAL];
                        p.file.seek(SeekFrom::Start(r.at))?;
                        p.file.read_exact(&mut seal)?;
                        let name: Vec<u8> = seal[..32].iter().copied().take_while(|c| *c != 0).collect();
                        (b[9], b[11]) = (1, 2);
                        b.extend([0, 1, 0, name.len() as u8]);
                        b.extend(name);
                        if lock.is_some_and(|k| k.sum().to_le_bytes() == seal[32..]) { 5 } else { 6 }
                    }
                };
                b
            }
            _ => return Err(bad_field()),
        };
        let mut out = page.to_be_bytes().to_vec();
        out.extend((b.len() as u16).to_be_bytes());
        out.append(&mut b);
        reply(data, be(&cdb[6..10]) as usize, &out)
    }

    fn set_encryption(&mut self, cdb: &[u8], data: Data<'_>) -> Answer {
        let Data::Out(b) = data else { return Err(bad_field()) };
        let bad_list = || Failure::from(Sense::new(key::ILLEGAL_REQUEST, 0x26, 0x00));
        if be(&cdb[2..4]) != 0x10 || be(&cdb[6..10]) as usize != b.len() || b.len() < 20 || b[..2] != [0, 0x10] || be(&b[2..4]) as usize != b.len() - 4 || b[8] != 1 || b[9] != 0 {
            return Err(bad_list());
        }
        // Forgetting the key along with the tape takes a tape.
        if b[5] & 4 != 0 && self.tape.is_none() {
            return Err(bad_field());
        }
        let length = be(&b[18..20]) as usize;
        self.crypt = match (b[6], b[7]) {
            (0, 0) => None,
            (2, 2 | 3) if length == 32 && b.len() >= 52 => {
                let mut secret = [0u8; 32];
                secret.copy_from_slice(&b[20..52]);
                let name = match b.get(52..56) {
                    Some(d) if d[0] == 0 && d[3] <= 32 => b.get(56..56 + d[3] as usize).ok_or_else(bad_list)?.to_vec(),
                    Some(_) => return Err(bad_list()),
                    None => vec![],
                };
                Some(Lock { name, secret })
            }
            _ => return Err(bad_list()),
        };
        Ok(b.len())
    }

    fn read_position(&mut self, cdb: &[u8], data: Data<'_>) -> Answer {
        let (part, block) = (self.partition, self.block);
        let p = self.here()?;
        let marks = p.records[..block as usize].iter().filter(|r| r.mark).count() as u64;
        let begin = (block == 0) as u8;
        let mut b = [0u8; 32];
        match cdb[1] & 0x1F {
            0 => {
                b[0] = begin << 7 | 0x30;
                b[1] = part;
                let short = (block.min(u32::MAX as u64) as u32).to_be_bytes();
                b[4..8].copy_from_slice(&short);
                b[8..12].copy_from_slice(&short);
                reply(data, 20, &b[..20])
            }
            6 => {
                b[0] = begin << 7;
                b[7] = part;
                b[8..16].copy_from_slice(&block.to_be_bytes());
                b[16..24].copy_from_slice(&marks.to_be_bytes());
                reply(data, 32, &b)
            }
            _ => Err(bad_field()),
        }
    }

    fn report_density(&self, cdb: &[u8], data: Data<'_>) -> Answer {
        if cdb[1] & 1 != 0 && !self.ready {
            return Err(Sense::new(key::NOT_READY, 0x3A, 0x00).into());
        }
        let mut b = vec![0u8; 4];
        for (code, name, mb, default) in [(0x58u8, "U-516", 1_500_000u32, 0u8), (0x5A, "U-616", 2_500_000, 1)] {
            if cdb[1] & 1 != 0 && default == 0 {
                continue;
            }
            b.extend([code, code, 0x80 | default << 5, 0, 0]);
            b.extend(15142u32.to_be_bytes()[1..].iter());
            b.extend(127u16.to_be_bytes());
            b.extend(2176u16.to_be_bytes());
            b.extend(mb.to_be_bytes());
            b.extend(format!("{:8}{name:8}{:20}", "LTO-CVE", "Virtual tape").bytes());
        }
        let len = (b.len() - 2) as u16;
        b[..2].copy_from_slice(&len.to_be_bytes());
        reply(data, be(&cdb[7..9]) as usize, &b)
    }

    fn command(&mut self, cdb: &[u8], data: Data<'_>) -> Answer {
        match cdb[0] {
            TEST_UNIT_READY => self.loaded().map(|_| 0),
            INQUIRY => self.inquiry(cdb, data),
            READ_BLOCK_LIMITS => reply(data, 6, &[0, 0xFF, 0xFF, 0xFF, 0, 1]),
            REPORT_DENSITY_SUPPORT => self.report_density(cdb, data),
            MODE_SENSE_10 => self.mode_sense(cdb, data),
            MODE_SELECT_10 => self.mode_select(data),
            LOG_SENSE => self.log_sense(cdb, data),
            READ_ATTRIBUTE => self.read_attribute(cdb, data),
            WRITE_ATTRIBUTE => self.write_attribute(cdb, data),
            READ_BUFFER if cdb[1] == 2 && cdb[2] == 0 => {
                let n = be(&cdb[6..9]) as usize;
                reply(data, n, &vec![0; n])
            }
            READ_POSITION => self.read_position(cdb, data),
            SECURITY_PROTOCOL_IN if self.can_encrypt && cdb[1] == 0x20 => self.about_encryption(cdb, data),
            SECURITY_PROTOCOL_OUT if self.can_encrypt && cdb[1] == 0x20 => self.set_encryption(cdb, data),
            READ_6 => self.read(cdb, data),
            WRITE_6 => self.write(cdb, data),
            WRITE_FILEMARKS_6 => self.write_filemarks(cdb),
            SPACE_6 => self.space(cdb[1] & 0x0F, ((be(&cdb[2..5]) as i32) << 8 >> 8) as i64),
            SPACE_16 => self.space(cdb[1] & 0x0F, be(&cdb[4..12]) as i64),
            LOCATE_10 => self.locate((cdb[1] & 2 != 0).then_some(cdb[8]), be(&cdb[3..7])),
            LOCATE_16 => self.locate((cdb[1] & 2 != 0).then_some(cdb[3]), be(&cdb[4..12])),
            REWIND => {
                self.loaded()?.leave()?;
                self.block = 0;
                Ok(0)
            }
            ERASE => {
                self.may_write()?;
                let at = self.block;
                self.here()?.cut(at)?;
                Ok(0)
            }
            FORMAT_MEDIUM => self.format(cdb),
            ALLOW_OVERWRITE => self.allow_overwrite(cdb),
            PREVENT_ALLOW_REMOVAL => {
                self.removal_prevented = cdb[4] & 1 != 0;
                Ok(0)
            }
            LOAD_UNLOAD if cdb[4] & 1 != 0 => {
                if self.tape.is_none() {
                    return Err(Sense::new(key::NOT_READY, 0x3A, 0x00).into());
                }
                if let Some(t) = &mut self.tape {
                    t.leave()?;
                }
                self.load();
                self.attention = None;
                Ok(0)
            }
            LOAD_UNLOAD => {
                if self.removal_prevented {
                    return Err(Sense::new(key::ILLEGAL_REQUEST, 0x53, 0x02).into());
                }
                if let Some(t) = &mut self.tape {
                    t.leave()?;
                }
                self.ready = false;
                self.crypt = None;
                Ok(0)
            }
            _ => Err(Sense::new(key::ILLEGAL_REQUEST, 0x20, 0x00).into()),
        }
    }

    /// The fault due for this command, if any.
    fn fault(&mut self, opcode: u8) -> Option<Effect> {
        let i = self.faults.iter().position(|f| f.opcode == opcode)?;
        if self.faults[i].after == 0 {
            return Some(self.faults.remove(i).effect);
        }
        self.faults[i].after -= 1;
        None
    }
}

impl Transport for VirtualDrive {
    fn max_transfer(&self) -> Option<usize> {
        Some(1 << 20)
    }

    fn execute(&mut self, cdb: &[u8], data: Data<'_>, _: Duration) -> Result<Completion> {
        let mut full = [0u8; 16];
        full.get_mut(..cdb.len()).ok_or_else(|| Error::Unsupported("SCSI commands are 1 to 16 bytes long".into()))?.copy_from_slice(cdb);
        if !self.connected {
            return Err(Error::Disconnected);
        }
        let refused = |sense, transferred| Ok(Completion { status: status::CHECK_CONDITION, transferred, sense: Some(sense) });
        match self.fault(full[0]) {
            Some(Effect::Unplug) => {
                self.connected = false;
                return Err(Error::Disconnected);
            }
            Some(Effect::Refuse(sense)) => return refused(sense, 0),
            None => {}
        }
        if full[0] == REQUEST_SENSE {
            let sense = self.attention.take().unwrap_or_default().to_fixed();
            let n = reply(data, full[4] as usize, &sense).unwrap_or(0);
            return Ok(Completion { transferred: n, ..Default::default() });
        }
        if full[0] != INQUIRY {
            if let Some(sense) = self.attention.take() {
                return refused(sense, 0);
            }
        }
        let from = self.place();
        let result = self.command(&full, data);
        if self.pace.is_some() {
            let (to, moved) = (self.place(), match &result {
                Ok(n) | Err(Failure::Sense(_, n)) => *n,
                Err(Failure::Disk(_)) => 0,
            });
            if let Some(p) = &mut self.pace {
                p.take(full[0], moved, full[1] & 1 == 0, from, to);
            }
        }
        match result {
            Ok(transferred) => Ok(Completion { transferred, ..Default::default() }),
            Err(Failure::Sense(sense, transferred)) => refused(sense, transferred),
            Err(Failure::Disk(e)) => Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests;
