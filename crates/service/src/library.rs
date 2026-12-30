//! What OpenLTO remembers: the tapes it knows and the files on them, the backups that were set up, and what happened.
//!
//! The files on each tape are kept in `books`, as the same list the tape itself holds. So a lost one can be read back from
//! its tape.

use crate::online::Online;
use crate::{disk, lock, say, Answer, Wanted};
use openlto_drive::heat::Tell;
use openlto_drive::tape::{Writer, BLOCK_SIZE, SMALL_BLOCK_SIZE};
use openlto_drive::{report::status, Drive};
use crate::health::{self, Health, Point};
use crate::room::Room;
use crate::real::{AnyDrive, Real};
use crate::schedule::When;
use crate::snapshot::Snapshots;
use openlto_engine::backup::{ORIGIN, RESULT, TOP};
use openlto_engine::choose::Amount;
use openlto_engine::history::{based_on, newest, Damaged, Folder, Kept};
use openlto_engine::uranium::open_any;
use openlto_engine::web::is_address;
use openlto_engine::shrink::Packed;
use openlto_engine::{Base, History};
use openlto_ltfs::{name, Dir, Entry, Index, State, Time, Volume};
use openlto_scsi::virt::{Tape, VirtualDrive};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The index partition of a virtual tape takes this much of it.
const FOR_INDEX: u64 = 1_000_000_000;
/// Left alone on the disk that holds the practice tapes.
const KEEP_FREE: u64 = 2_000_000_000;
const MOST_ACTIVITY: usize = 500;
pub const MOST_PROBLEMS: usize = 1000;
const MOST_SHOWN: usize = 1000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnownTape {
    pub serial: String,
    pub name: String,
    pub capacity: u64,
    pub free: u64,
    pub used: Amounts,
    pub made: i64,
    pub written: Option<i64>,
    /// The last backup to it was cut off.
    pub cut_off: bool,
    /// A real one, and not a folder that acts like one.
    #[serde(default)]
    pub real: bool,
    /// Where somebody keeps it, such as a shelf or a safe, in their own words.
    #[serde(default)]
    pub kept: String,
    #[serde(default)]
    pub notes: String,
    /// The program that wrote it in a format of its own, if it did. OpenLTO only reads from such a tape.
    #[serde(default)]
    pub program: String,
    /// The number of its key, if it's encrypted. `Keys` knows, and this is only for showing it.
    #[serde(default, skip_deserializing)]
    pub key: String,
    /// Somebody gave it another name, and the list of files on the tape itself still has the old one. It gets the new one
    /// with the next backup.
    #[serde(default)]
    pub renamed: bool,
}

impl KnownTape {
    /// The name to write on the tape with the next list of files.
    pub fn new_name(&self) -> Option<String> {
        self.renamed.then(|| self.name.clone())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Amounts {
    pub files: u64,
    pub bytes: u64,
}

impl From<Amount> for Amounts {
    fn from(a: Amount) -> Self {
        Amounts { files: a.files, bytes: a.bytes }
    }
}

/// A backup somebody set up, to run again.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KnownJob {
    pub name: String,
    pub wanted: Wanted,
    pub tape: String,
    /// The tape for a second copy of the same files. Empty if there's only one.
    #[serde(default)]
    pub second: String,
    pub check: bool,
    /// Write everything each time, and not only what's new or changed.
    #[serde(default)]
    pub everything: bool,
    /// When it starts by itself.
    #[serde(default)]
    pub when: When,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Record {
    pub id: u64,
    pub kind: String,
    pub name: String,
    pub tape: String,
    pub tape_name: String,
    /// The first record of the same run. The two copies of a backup have one each. 0 in records from before that.
    #[serde(default)]
    pub pass: u64,
    /// The names of all its tapes, if it took more than one.
    #[serde(default)]
    pub tapes: Vec<String>,
    pub started: i64,
    pub ended: Option<i64>,
    pub done: Amounts,
    /// The bytes of tape that those files took, if the drive counted them.
    #[serde(default)]
    pub took: Option<u64>,
    /// good, warn, bad or run.
    pub result: String,
    pub text: String,
    /// Where a backup is on its tape.
    pub folder: String,
    /// Every file was read back and matched.
    pub checked: bool,
    /// For a check: it only read what one backup still needed, and has the name of that. Or what the whole tape still needed.
    #[serde(default)]
    pub part: bool,
    /// For a backup: where files of it are that weren't read back yet, or files from earlier that it builds on.
    #[serde(default)]
    pub unproven: Vec<OnTape>,
    /// For a check or a restore: files that could be read, but have no checksum to compare them with.
    #[serde(default)]
    pub unknown: u64,
    /// For a backup that only wrote what's new or changed: how much was still the same.
    #[serde(default)]
    pub unchanged: Option<Amounts>,
    /// For a backup: files that came from a snapshot, because another program was using them.
    #[serde(default)]
    pub frozen: u64,
    pub problem_count: usize,
    pub problems: Vec<Trouble>,
    /// What the drive warned about, by number. It wasn't about anything OpenLTO found wrong with the files.
    #[serde(default)]
    pub alerts: Vec<u8>,
    /// For a test of the drive that got to its end.
    #[serde(default)]
    pub tested: Option<Tested>,
}

/// What a backup has on one tape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnTape {
    pub tape: String,
    pub folder: String,
}

/// What a test of the drive measured. Speeds are in bytes per second.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Tested {
    pub write: f64,
    pub read: f64,
    pub hottest: u64,
    pub rewrites: Option<f64>,
    pub write_retries: Option<u64>,
    pub read_retries: Option<u64>,
    /// What the drive warned about at the end, about itself or the tape.
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Slowest and fastest stretch, without starting and stopping.
    #[serde(default)]
    pub write_range: Option<(f64, f64)>,
    #[serde(default)]
    pub read_range: Option<(f64, f64)>,
    /// Along the way: bytes written so far, bytes per second, pieces written twice per data set.
    #[serde(default)]
    pub steps: Vec<(u64, f64, Option<f64>)>,
    /// Bytes of tape that the data took.
    #[serde(default)]
    pub took: Option<u64>,
    /// Stronger corrections needed for every 1,000 data sets read.
    #[serde(default)]
    pub corrections: Option<f64>,
    /// Data sets read more than once.
    #[serde(default)]
    pub read_again: Option<u64>,
    /// The drive has marked the tape as holding less, although all of its room is there.
    #[serde(default)]
    pub marked: bool,
    /// What it holds and what a new one holds, in bytes.
    #[serde(default)]
    pub capacity: Option<(u64, u64)>,
    // The tape's whole life, from its chip.
    #[serde(default)]
    pub maker: String,
    #[serde(default)]
    pub made: String,
    #[serde(default)]
    pub loads: Option<u64>,
    #[serde(default)]
    pub life_written: Option<u64>,
    #[serde(default)]
    pub life_read: Option<u64>,
    #[serde(default)]
    pub life_write_retries: Option<u64>,
    #[serde(default)]
    pub failed_writes: Option<u64>,
    #[serde(default)]
    pub life_read_retries: Option<u64>,
    #[serde(default)]
    pub failed_reads: Option<u64>,
}

/// Results of backups that nothing is wrong with, except that somebody may want to check the tape. The window knows them.
pub const NOT_VERIFIED: &str = "Backed up, not verified";
pub const NOT_ALL_VERIFIED: &str = "Only the new files are verified";
pub const NOTHING_NEW_NOT_VERIFIED: &str = "Nothing has changed, not verified";
pub const NOT_ALL_COMPARED: &str = "No errors, but not all verified";
pub const CHECK_STOPPED: &str = "Stopped before everything was verified";
/// The tape for the second copy wasn't there. The window knows this one too.
pub const PUT_OFF: &str = "Second copy not made yet";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Trouble {
    pub path: String,
    pub what: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub check: bool,
    /// Make a snapshot for files that other programs have open.
    pub snapshots: bool,
    /// light, dark or system.
    pub theme: String,
    /// Practice tapes take as long as real ones.
    pub real_speed: bool,
    /// Months that a tape may go without being read before somebody is reminded. 0 for no reminders.
    pub remind: u32,
    /// OpenLTO starts when somebody signs in.
    pub sign_in: bool,
    /// Started that way, it stays out of the way until somebody opens it.
    pub minimized: bool,
    /// OpenLTO goes on running when its window is closed.
    pub background: bool,
    /// Small pictures of photos and videos.
    pub previews: bool,
    /// How wide somebody made the columns of each list, in pixels.
    pub columns: BTreeMap<String, BTreeMap<String, u32>>,
    /// How large the blocks of a tape are that's made ready from now on, in KB: 512 or 256.
    pub block_kb: u32,
    /// Linux: use blocks of 512 KB also where the system only moves 256 KB at once.
    pub large_blocks: bool,
}

impl Settings {
    /// Up to 1.3.14, `background` was all three of these. An older version that shares this data still writes only that.
    fn read(text: &str) -> serde_json::Result<Self> {
        let mut saved: serde_json::Value = serde_json::from_str(text)?;
        if let Some(all) = saved.as_object_mut() {
            let before = all.get("background").cloned().unwrap_or(false.into());
            for name in ["sign_in", "minimized"] {
                all.entry(name).or_insert_with(|| before.clone());
            }
        }
        serde_json::from_value(saved)
    }

    /// In bytes. Anything but the small size means the usual one.
    pub fn block(&self) -> usize {
        if self.block_kb as usize * 1024 == SMALL_BLOCK_SIZE { SMALL_BLOCK_SIZE } else { BLOCK_SIZE }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings { check: true, snapshots: true, theme: "system".into(), real_speed: true, remind: 12, sign_in: false, minimized: false, background: false, previews: true, columns: BTreeMap::new(), block_kb: 512, large_blocks: false }
    }
}

/// What one run of a backup wrote to one tape.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    /// Its folder on the tape.
    pub folder: String,
    pub verified: bool,
}

pub struct Library {
    folder: PathBuf,
    /// This computer's own, for what only means something here.
    own: PathBuf,
    pub real: Real,
    pub online: Online,
    tapes: Mutex<Vec<KnownTape>>,
    jobs: Mutex<Vec<KnownJob>>,
    activity: Mutex<Vec<Record>>,
    settings: Mutex<Settings>,
    health: Mutex<Health>,
    books: Mutex<HashMap<String, Arc<Index>>>,
    /// Files that didn't read back right, by the LTFS volume they're on. The next backup writes them again.
    damaged: Mutex<BTreeMap<String, BTreeSet<String>>>,
    /// The backup somebody is looking through, as a whole: its tape and folder.
    whole: Mutex<Option<(String, String, Arc<History>)>>,
}

pub fn now() -> i64 {
    Time::now().seconds
}

pub fn size_of(d: &Dir) -> Amount {
    d.entries.values().fold(Amount::default(), |a, e| {
        let more = match e {
            Entry::Dir(d) => size_of(d),
            Entry::File(f) => Amount { files: 1, bytes: f.length },
        };
        Amount { files: a.files + more.files, bytes: a.bytes + more.bytes }
    })
}

/// What a tape's file is called. The serial number comes from the chip on the cartridge, and somebody could have put
/// anything there, such as the way to another folder. Real ones only have letters and digits, and stay as they are.
fn file_name(serial: &str) -> String {
    let mut name = String::new();
    for (i, b) in serial.bytes().enumerate() {
        if b.is_ascii_alphanumeric() || i > 0 && matches!(b, b'-' | b'_') {
            name.push(b as char);
        } else {
            name.push_str(&format!("%{b:02X}"));
        }
    }
    // To Windows, a few names are devices.
    if openlto_engine::paths::windows_name(&name) != name { format!("%{name}") } else { name }
}

/// Lists of files are long and full of repetition. This much effort makes them about a tenth of the size.
const EFFORT: u32 = 6;

fn pack(text: &str) -> io::Result<Vec<u8>> {
    let mut z = flate2::write::GzEncoder::new(Vec::with_capacity(text.len() / 8), flate2::Compression::new(EFFORT));
    z.write_all(text.as_bytes())?;
    z.finish()
}

/// Fails if anything about it is damaged: the format has a checksum of its own.
fn unpack(packed: &[u8]) -> io::Result<String> {
    let mut text = String::new();
    flate2::read::GzDecoder::new(packed).read_to_string(&mut text)?;
    Ok(text)
}

fn store(path: &Path, text: &str) -> io::Result<()> {
    disk::replace(path, text, disk::For::Anybody)
}

impl KnownJob {
    /// The system it was set up on, if that isn't this one: its folders aren't here then. Windows and Linux can use the same
    /// data, and their paths look different.
    pub fn elsewhere(&self) -> Option<&'static str> {
        // What's on the internet is there for both.
        let mut own = self.wanted.include.iter().filter(|p| !is_address(p)).peekable();
        let any = own.peek().is_some();
        let windows = own.any(|p| p.starts_with(r"\") || p.get(1..3) == Some(r":\"));
        (any && windows != cfg!(windows)).then_some(if windows { "Windows" } else { "Linux" })
    }
}

impl Library {
    pub fn open(folder: &Path, own: &Path, real: Real) -> io::Result<Library> {
        fs::create_dir_all(folder.join("tapes"))?;
        fs::create_dir_all(folder.join("books"))?;
        fn load<T: DeserializeOwned + Default>(path: PathBuf) -> io::Result<T> {
            load_by(path, |s| serde_json::from_str(s))
        }
        fn load_by<T: Default>(path: PathBuf, read: impl Fn(&str) -> serde_json::Result<T>) -> io::Result<T> {
            match fs::read_to_string(&path) {
                Ok(s) => match read(&s) {
                    Ok(v) => Ok(v),
                    Err(_) => {
                        // Keep it for a closer look, rather than write over it.
                        fs::rename(&path, path.with_extension("damaged"))?;
                        Ok(T::default())
                    }
                },
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
                Err(e) => Err(e),
            }
        }
        let l = Library {
            folder: std::path::absolute(folder)?,
            own: std::path::absolute(own)?,
            real,
            online: Online::open(folder),
            tapes: Mutex::new(load(folder.join("tapes.json"))?),
            jobs: Mutex::new(load(folder.join("jobs.json"))?),
            activity: Mutex::new(load(folder.join("activity.json"))?),
            settings: Mutex::new(load_by(folder.join("settings.json"), Settings::read)?),
            books: Mutex::default(),
            health: Mutex::new(load(folder.join("health.json"))?),
            damaged: Mutex::new(load(folder.join("damaged.json"))?),
            whole: Mutex::default(),
        };
        openlto_bridge::allow_large_blocks(l.settings().large_blocks);
        l.pack_old_books();
        l.after_a_crash();
        // What's left behind is looked up now, and not once a job may have written down something of its own.
        let (snapshots, copies) = (crate::snapshot::left_behind(&l.own), crate::job::copy::left_behind(&l.own));
        std::thread::spawn(move || {
            snapshots();
            copies();
        });
        // Tests and checks from before these numbers were kept. The history forgets them some day.
        let old: Vec<(String, Point)> = lock(&l.activity).iter().filter_map(|r| Some((r.tape.clone(), Point::from_record(r)?))).collect();
        let known: BTreeSet<String> = lock(&l.tapes).iter().filter(|t| t.real).map(|t| t.serial.clone()).collect();
        let mut new = false;
        old.into_iter().filter(|(t, _)| known.contains(t)).for_each(|(t, p)| new |= health::add_old(&mut lock(&l.health), &t, p));
        if new {
            let _ = l.save("health.json", &*lock(&l.health));
        }
        Ok(l)
    }

    /* ---------- how the tapes do over time ---------- */

    pub fn health(&self) -> Health {
        lock(&self.health).clone()
    }

    pub fn keep_health(&self, tape: &str, p: Point) {
        let mut all = lock(&self.health);
        health::add(&mut all, tape, p);
        // It isn't worth ending a backup for.
        let _ = self.save("health.json", &*all);
    }

    /// Something that's still "running" when OpenLTO starts was cut off.
    fn after_a_crash(&self) {
        let mut cut = vec![];
        // These used to be green.
        for r in lock(&self.activity).iter_mut().filter(|r| r.text == NOT_VERIFIED) {
            r.result = "warn".into();
        }
        // The first tests took a mark on the tape for wear. See `Report::warnings`. An LTO-6 tape is made with 2.5 TB.
        let full: BTreeSet<String> = lock(&self.tapes).iter().filter(|t| t.real && t.capacity >= 2_500_000_000_000).map(|t| t.serial.clone()).collect();
        for r in lock(&self.activity).iter_mut() {
            let Some(t) = &mut r.tested else { continue };
            let before = t.warnings.len();
            t.warnings.retain(|w| !w.starts_with("This tape has lost some of its capacity.") && !(full.contains(&r.tape) && (w.starts_with("This tape holds less than it was made for.") || w.starts_with("This tape holds less than it should."))));
            t.marked |= t.warnings.len() < before;
            if t.marked && t.warnings.is_empty() && r.text == "Passed, with a warning" {
                (r.result, r.text) = ("good".into(), "Passed".into());
            }
        }
        for r in lock(&self.activity).iter_mut().filter(|r| r.result == "run") {
            (r.result, r.text, r.ended) = ("bad".into(), "Cut off: OpenLTO was closed".into(), Some(r.started));
            if r.kind == "backup" {
                cut.push(r.tape.clone());
            }
        }
        for serial in &cut {
            // Winding a real tape because OpenLTO was started would be a surprise. The next backup looks at it anyway.
            if let Some(t) = lock(&self.tapes).iter_mut().find(|t| t.serial == *serial && t.real) {
                t.cut_off = true;
                continue;
            }
            self.refresh(serial);
        }
        if !cut.is_empty() {
            self.save_activity();
        }
    }

    /// Where OpenLTO keeps what only means something on this computer.
    pub fn own_folder(&self) -> &Path {
        &self.own
    }

    /// For files that other programs have open, if somebody wants them that way.
    pub fn snapshots(&self) -> Option<Arc<dyn openlto_engine::Frozen>> {
        (cfg!(windows) && self.settings().snapshots).then(|| Arc::new(Snapshots::new(&self.own)) as _)
    }

    fn book_file(&self, serial: &str) -> PathBuf {
        self.folder.join("books").join(format!("{}.xml.gz", file_name(serial)))
    }

    /// Before 1.0.14, they weren't compressed.
    fn old_book_file(&self, serial: &str) -> PathBuf {
        self.book_file(serial).with_extension("")
    }

    fn read_book(&self, serial: &str) -> Option<Index> {
        let text = match fs::read(self.book_file(serial)) {
            Ok(packed) => unpack(&packed),
            // It couldn't be compressed yet.
            Err(_) => fs::read_to_string(self.old_book_file(serial)),
        };
        Index::parse(&text.ok()?).ok()
    }

    fn write_book(&self, serial: &str, text: &str) -> io::Result<()> {
        disk::replace(&self.book_file(serial), pack(text)?, disk::For::Anybody)?;
        let _ = fs::remove_file(self.old_book_file(serial));
        Ok(())
    }

    /// What's known about how much room each file on this tape takes.
    fn room_file(&self, serial: &str) -> PathBuf {
        self.folder.join("books").join(format!("{}.room.gz", file_name(serial)))
    }

    fn read_room(&self, serial: &str) -> Room {
        fs::read(self.room_file(serial)).ok().and_then(|b| Room::from_text(&unpack(&b).ok()?)).unwrap_or_default()
    }

    /// The same, with a guess for files that nothing is known about.
    pub fn room(&self, serial: &str, book: &Index) -> Room {
        self.tape(serial).map_or_else(|_| Room::default(), |t| self.read_room(serial).fit(&t, book))
    }

    /// Keeps how much room new files take. That has to be before `learn`, which has the Files screen look at them.
    pub fn keep_room(&self, serial: &str, volume: &str, packed: &[Packed]) {
        let mut room = self.read_room(serial);
        room.add(volume, packed);
        // Without it, they count like the rest of the tape.
        let _ = pack(&room.to_text()).and_then(|b| disk::replace(&self.room_file(serial), b, disk::For::Anybody));
    }

    /// Compresses the lists of files from before 1.0.14. One that can't be, such as on a full disk, stays for the next time.
    fn pack_old_books(&self) {
        for t in lock(&self.tapes).iter() {
            let (old, new) = (self.old_book_file(&t.serial), self.book_file(&t.serial));
            let changed = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).ok();
            let Some(when) = changed(&old) else { continue };
            let packed = || -> io::Result<bool> {
                if changed(&new).is_some_and(|n| n >= when) {
                    return Ok(true);
                }
                let text = fs::read_to_string(&old)?;
                disk::replace(&new, pack(&text)?, disk::For::Anybody)?;
                // Only once it's certain that the new one has everything.
                Ok(unpack(&fs::read(&new)?)? == text)
            };
            match packed() {
                Ok(true) => drop(fs::remove_file(&old)),
                _ => drop(fs::remove_file(&new)),
            }
        }
    }

    pub fn practice_folder(&self) -> PathBuf {
        self.folder.join("tapes")
    }

    fn save<T: Serialize>(&self, name: &str, what: &T) -> Answer<()> {
        let text = serde_json::to_string_pretty(what).map_err(say)?;
        store(&self.folder.join(name), &text).map_err(|e| format!("OpenLTO couldn't save its own files: {e}."))
    }

    /* ---------- tapes ---------- */

    pub fn tapes(&self) -> Vec<KnownTape> {
        let room = disk::free(&self.folder).unwrap_or(u64::MAX).saturating_sub(KEEP_FREE);
        let mut all = lock(&self.tapes).clone();
        // A practice tape takes room on the disk, so it can't hold more than the disk does.
        all.iter_mut().filter(|t| !t.real).for_each(|t| t.free = t.free.min(room));
        all.iter_mut().filter(|t| t.real).for_each(|t| t.key = self.real.keys.of_tape(&t.serial).unwrap_or_default());
        all
    }

    pub fn tape(&self, serial: &str) -> Answer<KnownTape> {
        self.tapes().into_iter().find(|t| t.serial == serial).ok_or_else(|| "That tape isn't in OpenLTO's list anymore. Pick another one.".into())
    }

    /// The drive with this tape in it. A practice tape goes into a virtual drive, and a real one has to be there already.
    pub fn insert(&self, serial: &str) -> Answer<AnyDrive> {
        let known = self.tape(serial)?;
        if known.real {
            return self.real.with(serial, &known.name, None);
        }
        Ok(Drive::new(Box::new(self.practice(&known)?)))
    }

    fn practice(&self, known: &KnownTape) -> Answer<VirtualDrive> {
        let tape = Tape::open(&self.practice_folder().join(&known.serial)).map_err(|e| format!("The practice tape \"{}\" can't be opened: {e}.", known.name))?;
        let mut v = VirtualDrive::new();
        v.insert(tape).map_err(say)?;
        Ok(v)
    }

    /// Like `insert`, for a backup, a restore or a check: those take as long on a practice tape as on a real one, if
    /// that's what the person wants. `tell` hears how the real drive is.
    pub fn insert_for_job(&self, serial: &str, tell: Tell) -> Answer<AnyDrive> {
        let known = self.tape(serial)?;
        if known.real {
            return self.real.with(serial, &known.name, Some(tell));
        }
        if !self.settings().real_speed {
            return self.insert(serial);
        }
        let mut v = self.practice(&known)?;
        v.at_real_speed(1.0);
        Ok(Drive::new(Box::new(v)))
    }

    /// Asks a real drive how much room the tape has. Another program may have used some since the last time.
    pub fn freshen(&self, serial: &str, drive: &mut AnyDrive) -> Answer<KnownTape> {
        let known = self.tape(serial)?;
        if !known.real {
            return Ok(known);
        }
        let room = status(drive).map_err(say)?.cartridge.and_then(|c| c.partitions.last().map(|p| (p.0 << 20, p.1 << 20)));
        if let (Some((free, total)), Some(t)) = (room, lock(&self.tapes).iter_mut().find(|t| t.serial == serial)) {
            (t.free, t.capacity) = (free, total);
        }
        self.tape(serial)
    }

    /// How much of the tape is used, from 0 to 1.
    pub fn fill(&self, serial: &str) -> f64 {
        // Not from `tapes`, which also counts the room on the disk for a practice tape.
        lock(&self.tapes).iter().find(|t| t.serial == serial && t.capacity > 0).map_or(0.0, |t| (1.0 - t.free as f64 / t.capacity as f64).clamp(0.0, 1.0))
    }

    /// Backups on other tapes that continue one on this tape. Without it, they can't be restored completely.
    pub fn needed_by(&self, serial: &str) -> Answer {
        let Ok(uuid) = self.book(serial).map(|b| b.uuid.clone()) else { return Ok(json!({ "backups": 0, "tapes": [] })) };
        let (mut backups, mut tapes) = (0, vec![]);
        for t in self.tapes().iter().filter(|t| t.serial != serial) {
            let Some(book) = self.kept_book(&t.serial) else { continue };
            let Some(Entry::Dir(top)) = book.root.entries.get(TOP) else { continue };
            let runs = top.entries.values().filter_map(|e| if let Entry::Dir(d) = e { Some(d.entries.values()) } else { None }).flatten();
            let n = runs.filter(|e| matches!(e, Entry::Dir(d) if based_on(d).is_some_and(|b| b.volume == uuid))).count();
            if n > 0 {
                backups += n;
                tapes.push(t.name.clone());
            }
        }
        Ok(json!({ "backups": backups, "tapes": tapes }))
    }

    /// Complains now if a real tape isn't in the drive, rather than after a job was started.
    pub fn at_hand(&self, serial: &str) -> Answer<KnownTape> {
        let known = self.tape(serial)?;
        if known.real {
            self.insert(serial).map_err(|e| if known.kept.is_empty() || !e.contains("Put ") { e } else { format!("{e} Your note says where you keep it: {}.", known.kept) })?;
        }
        Ok(known)
    }

    /// Gets to know the tape in the drive, if it's an LTFS tape. Only reads it.
    pub fn read_tape(&self) -> Answer<String> {
        let (mut drive, t) = self.real.whatever()?;
        self.real.unlock(&mut drive, &t)?;
        let volume = open_any(&mut drive).map_err(|e| match e {
            openlto_ltfs::Error::NotLtfs(_) => "OpenLTO can't read what's on this tape. It can read LTFS tapes, and tapes from Uranium Backup.".to_string(),
            e => say(e),
        })?;
        // It may have been renamed since the last backup to it, here or on another computer. Then only this list or the chip
        // knows. A long name doesn't fit on the chip, and other programs may leave an old one there.
        let named = &volume.index.name;
        let cut = t.label.len() + 4 > openlto_ltfs::ON_CHIP && named.starts_with(&t.label);
        let on_chip = Some(t.label.clone()).filter(|l| t.ours && !volume.foreign && !l.is_empty() && !cut);
        let name = self.tape(&t.serial).ok().and_then(|k| k.new_name()).or(on_chip).unwrap_or(named.clone());
        self.introduce(&t.serial, &name);
        if let Some(k) = lock(&self.tapes).iter_mut().find(|k| k.serial == t.serial) {
            k.renamed = name != *named;
        }
        let written = volume.index.updated.seconds;
        self.learn(&t.serial, &mut drive, volume)?;
        if let Some(k) = lock(&self.tapes).iter_mut().find(|k| k.serial == t.serial && k.used.files > 0) {
            k.written = Some(written);
        }
        self.save("tapes.json", &*lock(&self.tapes))?;
        Ok(t.serial)
    }

    /// Makes the tape in the drive ready for backups. **Everything on it is lost.** `typed` is its label, or its serial
    /// number if it has none, and `serial` the tape the person was looking at.
    pub fn prepare_tape(&self, serial: &str, typed: &str, name: &str, key: Option<&str>) -> Answer<()> {
        let name = self.free_name(name, Some(serial))?;
        let (mut drive, t) = self.real.whatever()?;
        if t.serial != serial {
            return Err("There's a different tape in the drive now, so nothing was erased.".into());
        }
        if !t.blank && typed != if t.label.is_empty() { &t.serial } else { &t.label } {
            return Err("What you typed doesn't match the tape, so nothing was erased.".into());
        }
        self.encrypt(&mut drive, serial, key)?;
        let (mut w, _) = Writer::begin(&mut drive, serial).map_err(say)?;
        let v = openlto_ltfs::format_with(&mut w, &name, "", self.settings().block()).map_err(say)?;
        self.introduce(serial, &name);
        self.learn(serial, &mut drive, v)
    }

    /// Adds a real tape to the list, or marks a known one as new.
    pub fn introduce(&self, serial: &str, name: &str) {
        let mut all = lock(&self.tapes);
        // It stays where it's kept, whatever happens to what's on it.
        let (kept, notes) = all.iter().find(|t| t.serial == serial).map(|t| (t.kept.clone(), t.notes.clone())).unwrap_or_default();
        all.retain(|t| t.serial != serial);
        all.insert(0, KnownTape { serial: serial.into(), name: name.into(), capacity: 0, free: 0, used: Amounts::default(), made: now(), written: None, cut_off: false, real: true, kept, notes, program: String::new(), key: String::new(), renamed: false });
    }

    pub fn new_tape(&self, name: &str, gb: u64) -> Answer<String> {
        let name = self.free_name(name, None)?;
        if !(1..=2500).contains(&gb) {
            return Err("A practice tape can be 1 to 2,500 GB.".into());
        }
        let serial = {
            // Not one that was removed either: a saved backup or an old result may still name it.
            let mut taken: BTreeSet<String> = lock(&self.tapes).iter().map(|t| t.serial.clone()).collect();
            taken.extend(lock(&self.jobs).iter().flat_map(|j| [j.tape.clone(), j.second.clone()]));
            taken.extend(lock(&self.activity).iter().map(|r| r.tape.clone()));
            (1..).map(|n| format!("PRACTICE{n:02}")).find(|s| !taken.contains(s) && !self.practice_folder().join(s).exists()).unwrap_or_default()
        };
        let capacity = gb * 1_000_000_000 + FOR_INDEX;
        Tape::create(&self.practice_folder().join(&serial), &serial, capacity).map_err(|e| format!("Couldn't make a practice tape: {e}."))?;
        lock(&self.tapes).push(KnownTape { serial: serial.clone(), name: name.clone(), capacity: gb * 1_000_000_000, free: 0, used: Amounts::default(), made: now(), written: None, cut_off: false, real: false, kept: String::new(), notes: String::new(), program: String::new(), key: String::new(), renamed: false });
        self.format(&serial, &name, None)?;
        Ok(serial)
    }

    /// Takes a tape off the list. Nothing on a real tape changes, and reading it brings it back, with everything on it but
    /// the notes. **A practice tape is deleted**, so if there's something on it, its name has to be typed.
    pub fn remove_tape(&self, serial: &str, typed: &str) -> Answer<()> {
        let known = self.tape(serial)?;
        if !known.real {
            if known.used.files > 0 && typed != known.name {
                return Err("That isn't the tape's name, so nothing was deleted.".into());
            }
            let folder = self.practice_folder().join(serial);
            if folder.parent() != Some(&self.practice_folder()) || !serial.starts_with("PRACTICE") {
                return Err("That isn't a practice tape, so nothing was deleted.".into());
            }
            match fs::remove_dir_all(&folder) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(format!("The practice tape couldn't be deleted: {e}.")),
                _ => {}
            }
        }
        self.forget_files(serial);
        let mut all = lock(&self.tapes);
        all.retain(|t| t.serial != serial);
        self.save("tapes.json", &*all)
    }

    /// Remembers where a tape is kept, and anything else somebody wants to know about it. Only on this computer.
    pub fn describe_tape(&self, serial: &str, kept: &str, notes: &str) -> Answer<()> {
        let (kept, notes) = (kept.trim(), notes.trim());
        if kept.chars().count() > 200 || notes.chars().count() > 5000 {
            return Err("That's too long. The place can have up to 200 characters, and notes up to 5,000.".into());
        }
        match lock(&self.tapes).iter_mut().find(|t| t.serial == serial) {
            Some(t) => (t.kept, t.notes) = (kept.into(), notes.into()),
            None => return Err("OpenLTO doesn't know that tape.".into()),
        }
        self.save("tapes.json", &*lock(&self.tapes))
    }

    /// Gives a tape another name. Everything else goes by its serial number, so nothing is lost that way. The tape itself
    /// gets it with the next backup, and its chip as soon as possible: see [`Library::name_chip`].
    pub fn rename_tape(&self, serial: &str, name: &str) -> Answer<()> {
        let old = self.tape(serial)?.name;
        let name = self.free_name(name, Some(serial))?;
        if name == old {
            return Ok(());
        }
        // The list of files on this computer is the same as the one on the tape, so it says which name that has.
        let on_tape = self.kept_book(serial).map(|b| b.name.clone());
        let mut since = 0;
        if let Some(t) = lock(&self.tapes).iter_mut().find(|t| t.serial == serial) {
            (t.renamed, t.name, since) = (on_tape.is_none_or(|n| n != name), name.clone(), t.made);
        }
        self.save("tapes.json", &*lock(&self.tapes))?;
        // The history says what the tape is called now, so that it can be found. What ended before `made` was about something
        // else. A full test makes the tape new at its end, so it still counts.
        for r in lock(&self.activity).iter_mut().filter(|r| r.ended.is_none_or(|e| e >= since)) {
            if r.tape == serial {
                let was = std::mem::replace(&mut r.tape_name, name.clone());
                if r.kind == "check" && !r.part && r.name == was {
                    r.name = name.clone();
                }
            }
            r.tapes.iter_mut().filter(|t| **t == old).for_each(|t| *t = name.clone());
        }
        self.save_activity();
        Ok(())
    }

    /// Writes a tape's name on its chip, if it's at hand, so that other computers see it before the next backup. The chip of
    /// a tape in another program's own format stays as it is.
    pub fn name_chip(&self, serial: &str) -> Answer<()> {
        let known = self.tape(serial)?;
        if !known.program.is_empty() || known.real && !self.real.holds(serial) {
            return Ok(());
        }
        let mut drive = if known.real { self.real.with_locked(serial, &known.name, None)?.0 } else { self.insert(serial)? };
        let (mut w, _) = Writer::begin(&mut drive, serial).map_err(say)?;
        openlto_ltfs::name_on_chip(&mut w, &known.name).map_err(say)
    }

    pub fn free_name(&self, name: &str, except: Option<&str>) -> Answer<String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Give the tape a name.".into());
        }
        if name.chars().count() > 60 || !name::fits_xml(name) {
            return Err("A tape's name can have up to 60 characters.".into());
        }
        if lock(&self.tapes).iter().any(|t| Some(t.serial.as_str()) != except && t.name.to_lowercase() == name.to_lowercase()) {
            return Err(format!("There's already a tape named \"{name}\"."));
        }
        Ok(name.into())
    }

    /// Has the drive encrypt from now on, or makes sure that it doesn't.
    pub fn encrypt(&self, drive: &mut AnyDrive, serial: &str, key: Option<&str>) -> Answer<()> {
        match key {
            Some(id) => {
                let k = self.real.keys.for_a_tape(id)?;
                if !drive.can_encrypt().map_err(say)? {
                    return Err("This drive can't encrypt tapes.".into());
                }
                // Before, so that nobody wonders later which one it was.
                self.real.keys.note(serial, Some(id))?;
                drive.use_key(Some(&k)).map_err(say)
            }
            None => {
                if drive.encrypts().map_err(say)? {
                    drive.use_key(None).map_err(say)?;
                }
                self.real.keys.note(serial, None)
            }
        }
    }

    fn format(&self, serial: &str, name: &str, key: Option<&str>) -> Answer<()> {
        let known = self.tape(serial)?;
        let mut drive = if known.real { self.real.with_locked(serial, &known.name, None)?.0 } else { self.insert(serial)? };
        if known.real {
            self.encrypt(&mut drive, serial, key)?;
        }
        let (mut w, _) = Writer::begin(&mut drive, serial).map_err(say)?;
        let v = openlto_ltfs::format_with(&mut w, name, "", self.settings().block()).map_err(say)?;
        if let Some(t) = lock(&self.tapes).iter_mut().find(|t| t.serial == serial) {
            t.renamed = false;
        }
        self.learn(serial, &mut drive, v)
    }

    /// `typed` is the name the person typed to show they mean it.
    pub fn erase(&self, serial: &str, typed: &str, name: &str, key: Option<&str>) -> Answer<()> {
        let known = self.tape(serial)?;
        if typed != known.name {
            return Err("That isn't the tape's name, so nothing was erased.".into());
        }
        let name = self.free_name(name, Some(serial))?;
        self.format(serial, &name, key)?;
        if let Some(t) = lock(&self.tapes).iter_mut().find(|t| t.serial == serial) {
            (t.written, t.made) = (None, now());
        }
        self.save("tapes.json", &*lock(&self.tapes))
    }

    /// A real tape is being erased by something other than a backup. Its list of files goes now, so that nobody looks for
    /// them there, whatever happens next.
    pub fn forget_files(&self, serial: &str) {
        lock(&self.books).remove(serial);
        *lock(&self.whole) = None;
        let _ = fs::remove_file(self.book_file(serial));
        let _ = fs::remove_file(self.old_book_file(serial));
        let _ = fs::remove_file(self.room_file(serial));
        if let Some(t) = lock(&self.tapes).iter_mut().find(|t| t.serial == serial) {
            (t.used, t.free, t.written, t.cut_off, t.made) = (Amounts::default(), 0, None, false, now());
        }
        let _ = self.save("tapes.json", &*lock(&self.tapes));
    }

    /// Everything the last test of the drive said, for the report.
    pub fn keep_test(&self, lines: &str) {
        let _ = store(&self.folder.join("last-test.txt"), lines);
    }

    /// When that was, and what it said.
    pub fn last_test(&self) -> Option<(String, String)> {
        let at = self.folder.join("last-test.txt");
        let [y, mo, d, h, mi, _] = openlto_engine::now::local(fs::metadata(&at).ok()?.modified().ok()?.into());
        Some((format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}"), fs::read_to_string(at).ok()?))
    }

    /// Remembers what's on a tape.
    pub fn learn(&self, serial: &str, drive: &mut AnyDrive, volume: Volume) -> Answer<()> {
        let (free, total) = status(drive).map_err(say)?.cartridge.and_then(|c| c.partitions.last().map(|p| (p.0 << 20, p.1 << 20))).unwrap_or((0, 0));
        let text = volume.index.to_xml().map_err(say)?;
        // Before the file, so that whoever sees the new file also gets the new list, and how full the tape is.
        lock(&self.books).insert(serial.into(), Arc::new(volume.index.clone()));
        *lock(&self.whole) = None;
        {
            let mut all = lock(&self.tapes);
            if let Some(t) = all.iter_mut().find(|t| t.serial == serial) {
                (t.free, t.used) = (free, size_of(&volume.index.root).into());
                if !t.renamed || t.name == volume.index.name {
                    (t.name, t.renamed) = (volume.index.name.clone(), false);
                }
                t.cut_off = volume.state == State::CutOff;
                t.program = if volume.foreign { volume.index.creator.clone() } else { String::new() };
                if t.real {
                    t.capacity = total;
                }
            }
        }
        self.write_book(serial, &text).map_err(say)?;
        self.save("tapes.json", &*lock(&self.tapes))
    }

    pub fn written(&self, serial: &str) {
        if let Some(t) = lock(&self.tapes).iter_mut().find(|t| t.serial == serial) {
            t.written = Some(now());
        }
        let _ = self.save("tapes.json", &*lock(&self.tapes));
    }

    /// Looks at the tape itself again, after something went wrong.
    pub fn refresh(&self, serial: &str) {
        let Ok(mut drive) = self.insert(serial) else { return };
        if let Ok(v) = open_any(&mut drive) {
            let _ = self.learn(serial, &mut drive, v);
        }
    }

    fn book(&self, serial: &str) -> Answer<Arc<Index>> {
        if let Some(b) = lock(&self.books).get(serial) {
            return Ok(b.clone());
        }
        let known = self.tape(serial)?;
        let book = match self.read_book(&known.serial) {
            Some(b) => b,
            None => {
                let mut drive = self.insert(serial)?;
                let v = open_any(&mut drive).map_err(say)?;
                self.learn(serial, &mut drive, v.clone())?;
                v.index
            }
        };
        let book = Arc::new(book);
        lock(&self.books).insert(serial.into(), book.clone());
        Ok(book)
    }

    /// Every list of files OpenLTO has, with the tape it belongs to.
    pub fn all_books(&self) -> Vec<(String, Arc<Index>)> {
        self.tapes().into_iter().filter_map(|t| Some((t.serial.clone(), self.book(&t.serial).ok()?))).collect()
    }

    /// Each tape's serial number, when its kept list of files last changed, and whether it's a real tape.
    pub fn stamps(&self) -> Vec<(String, String, bool)> {
        let stamp = |serial: &str| {
            let m = fs::metadata(self.book_file(serial)).or_else(|_| fs::metadata(self.old_book_file(serial))).ok()?;
            let t = Time::from(m.modified().ok()?);
            Some(format!("{} {}.{:09}", m.len(), t.seconds, t.nanos))
        };
        lock(&self.tapes).iter().filter_map(|t| Some((t.serial.clone(), stamp(&t.serial)?, t.real))).collect()
    }

    /// The list of files kept on this computer. Unlike `book`, it never goes to the tape.
    pub fn kept_book(&self, serial: &str) -> Option<Arc<Index>> {
        if let Some(b) = lock(&self.books).get(serial) {
            return Some(b.clone());
        }
        let book = Arc::new(self.read_book(serial)?);
        // A backup may have put a newer one there in the meantime.
        Some(lock(&self.books).entry(serial.into()).or_insert(book).clone())
    }

    pub fn tape_names(&self) -> HashMap<String, String> {
        lock(&self.tapes).iter().map(|t| (t.serial.clone(), t.name.clone())).collect()
    }

    /* ---------- backups that continue each other ---------- */

    /// The job's newest backup on this tape, with everything as it was then.
    pub fn last_backup(&self, serial: &str, job: &str) -> Answer<Option<(Base, Arc<History>)>> {
        let book = self.book(serial)?;
        let Some(run) = newest(&book, job) else { return Ok(None) };
        let run: Vec<&str> = run.iter().map(String::as_str).collect();
        Ok(self.whole(serial, &run.join("/"))?.map(|h| (Base::new(&book, serial, &run), h)))
    }

    /// When a backup was made.
    pub fn when(&self, serial: &str, run: &str) -> Option<i64> {
        match Self::find(&*self.book(serial).ok()?, run) {
            Some(Entry::Dir(d)) => Some(d.times.created.seconds),
            _ => None,
        }
    }

    /// A backup as a whole, given by its folder on the tape.
    fn whole(&self, serial: &str, run: &str) -> Answer<Option<Arc<History>>> {
        if let Some((_, _, h)) = lock(&self.whole).as_ref().filter(|(s, r, _)| s == serial && r == run) {
            return Ok(Some(h.clone()));
        }
        let book = self.book(serial)?;
        let books = self.all_books();
        let tapes: Vec<&Index> = books.iter().map(|(_, b)| &**b).collect();
        let Some(h) = History::of(&tapes, &book.uuid, &names(run)).map(Arc::new) else { return Ok(None) };
        *lock(&self.whole) = Some((serial.into(), run.into(), h.clone()));
        Ok(Some(h))
    }

    /// For a path in a backup that only holds changes: that backup as a whole, and the path inside it.
    fn within<'p>(&self, serial: &str, path: &'p str) -> Answer<Option<(Arc<History>, Vec<&'p str>)>> {
        let mut parts = names(path);
        let Some(run) = parts.get(..3).filter(|p| p[0] == TOP) else { return Ok(None) };
        match self.book(serial)?.find(run) {
            Some(Entry::Dir(d)) if based_on(d).is_some() => {}
            _ => return Ok(None),
        }
        Ok(self.whole(serial, &run.join("/"))?.map(|h| (h, parts.split_off(3))))
    }

    /// The backup's folder that a path on a tape is in, or nothing if it isn't in a backup, and the path inside it.
    pub fn split(&self, serial: &str, path: &str) -> Answer<(String, String)> {
        let parts = names(path);
        let run = parts.get(..3).filter(|p| p[0] == TOP);
        let depth = match run.map(|r| Ok::<_, String>(matches!(self.book(serial)?.find(r), Some(Entry::Dir(_))))).transpose()? {
            Some(true) => 3,
            _ => 0,
        };
        Ok((parts[..depth].join("/"), parts[depth..].join("/")))
    }

    /// What the Restore screen shows for a backup.
    pub fn view(&self, serial: &str, run: &str) -> Answer<View> {
        Ok(match self.within(serial, run)? {
            Some((whole, _)) => View { runs: whole.runs.iter().map(|r| (r.volume.clone(), r.path.join("/"))).collect(), whole: Some(whole) },
            None => View { runs: vec![(self.book(serial)?.uuid.clone(), run.into())], whole: None },
        })
    }

    /// Remembers damaged files, so that the next backup writes them again. `all` says that the whole tape was read, so
    /// whatever was thought to be damaged before and isn't in there is fine.
    /// `again` says which files were just read, so that they aren't damaged anymore unless they're in `paths`.
    pub fn found_damaged(&self, volume: &str, paths: impl IntoIterator<Item = String>, again: impl Fn(&str) -> bool) {
        let mut d = lock(&self.damaged);
        let before = d.get(volume).cloned().unwrap_or_default();
        let mut now: BTreeSet<String> = before.iter().filter(|p| !again(p)).cloned().collect();
        now.extend(paths);
        if now != before {
            d.insert(volume.into(), now);
            d.retain(|_, l| !l.is_empty());
            // Without it, a damaged file isn't written again until it changes. That's no reason to end a backup.
            let _ = self.save("damaged.json", &*d);
        }
    }

    pub fn damaged(&self) -> Damaged {
        lock(&self.damaged).iter().flat_map(|(v, l)| l.iter().map(|p| (v.clone(), p.clone()))).collect()
    }

    /* ---------- files on the tapes ---------- */

    /// Every backup on every tape, newest first.
    pub fn backups(&self) -> Answer {
        let mut all: Vec<(Time, Value)> = vec![];
        for t in self.tapes() {
            let book = self.book(&t.serial)?;
            let Some(Entry::Dir(top)) = book.root.entries.get(TOP) else { continue };
            for (job, runs) in &top.entries {
                let Entry::Dir(runs) = runs else { continue };
                for (run, d) in &runs.entries {
                    let Entry::Dir(d) = d else { continue };
                    let result = d.xattrs.iter().find(|x| x.key == RESULT).map_or("cut off".into(), |x| String::from_utf8_lossy(&x.value).into_owned());
                    let when = d.times.created;
                    all.push((when, json!({ "tape": t.serial, "tape_name": t.name, "job": job, "path": format!("{TOP}/{job}/{run}"), "when": when.seconds, "size": Amounts::from(size_of(d)), "result": result, "changes_only": based_on(d).is_some() })));
                }
            }
        }
        all.sort_by_key(|a| std::cmp::Reverse(a.0));
        Ok(all.into_iter().map(|a| a.1).collect())
    }

    pub fn contents(&self, serial: &str, path: &str) -> Answer {
        let gone = || "That folder isn't on the tape anymore.".to_string();
        if let Some((h, inside)) = self.within(serial, path)? {
            let folder = match h.files.find(&inside) {
                _ if inside.is_empty() => &h.files,
                Some(Kept::Folder(f)) => f,
                _ => return Err(gone()),
            };
            let mut entries: Vec<(&String, &Kept)> = folder.inside.iter().collect();
            entries.sort_by_cached_key(|(n, k)| (matches!(k, Kept::File { .. }), n.to_lowercase()));
            let shown: Vec<Value> = entries.iter().take(MOST_SHOWN).map(|(n, k)| kept(n, &join(path, n), k)).collect();
            return Ok(json!({ "entries": shown, "count": entries.len(), "size": Amounts::from(folder.amount()), "missing": h.missing.as_ref().map(|b| self.tape(&b.serial).map_or(b.tape.clone(), |t| t.name)) }));
        }
        let book = self.book(serial)?;
        let Some(Entry::Dir(d)) = Self::find(&book, path) else { return Err(gone()) };
        let mut entries: Vec<(&String, &Entry)> = d.entries.iter().collect();
        entries.sort_by_cached_key(|(n, e)| (matches!(e, Entry::File(_)), n.to_lowercase()));
        let shown: Vec<Value> = entries.iter().take(MOST_SHOWN).map(|(n, e)| entry(n, &join(path, n), e)).collect();
        Ok(json!({ "entries": shown, "count": entries.len(), "size": Amounts::from(size_of(d)) }))
    }

    fn find<'a>(book: &'a Index, path: &str) -> Option<&'a Entry> {
        book.find(&names(path))
    }

    /// Files and folders by name, on every tape.
    pub fn search(&self, text: &str) -> Answer {
        const MOST: usize = 300;
        let text = text.trim().to_lowercase();
        if text.is_empty() {
            return Ok(json!({ "hits": [], "count": 0 }));
        }
        let (mut hits, mut count) = (vec![], 0u64);
        for t in self.tapes() {
            let book = self.book(&t.serial)?;
            book.walk(&mut |path, e| {
                // The job's and the backup's own folders aren't somebody's files.
                let own = path.first() == Some(&TOP) && path.len() < 4;
                let Some(n) = path.last().filter(|n| !own && n.to_lowercase().contains(&text)) else { return };
                count += 1;
                if hits.len() < MOST {
                    let mut hit = entry(n, &path.join("/"), e);
                    (hit["tape"], hit["tape_name"]) = (json!(t.serial), json!(t.name));
                    hits.push(hit);
                }
            });
        }
        // A folder in a backup that only holds changes stands for the whole folder.
        for hit in hits.iter_mut().filter(|h| h["file"] == false) {
            if let (Some(tape), Some(path)) = (hit["tape"].as_str(), hit["path"].as_str()) {
                hit["size"] = json!(Amounts::from(self.amount(tape, path)?));
            }
        }
        Ok(json!({ "hits": hits, "count": count }))
    }

    /// How much was picked, as files and bytes.
    pub fn amount(&self, serial: &str, path: &str) -> Answer<Amount> {
        if let Some((h, inside)) = self.within(serial, path)? {
            return match h.files.find(&inside) {
                _ if inside.is_empty() => Ok(h.files.amount()),
                Some(k) => Ok(k.amount()),
                None => Err(format!("\"{path}\" isn't on the tape anymore.")),
            };
        }
        match Self::find(&*self.book(serial)?, path) {
            Some(Entry::Dir(d)) => Ok(size_of(d)),
            Some(Entry::File(f)) => Ok(Amount { files: 1, bytes: f.length }),
            None => Err(format!("\"{path}\" isn't on the tape anymore.")),
        }
    }

    /* ---------- backups that were set up ---------- */

    pub fn jobs(&self) -> Vec<KnownJob> {
        lock(&self.jobs).clone()
    }

    pub fn remember_job(&self, mut job: KnownJob) -> Answer<()> {
        let mut all = lock(&self.jobs);
        // What was due before somebody chose these times isn't made up for.
        let same = |w: &When| (&w.days, &w.at) == (&job.when.days, &job.when.at);
        job.when.since = all.iter().find(|j| j.name.to_lowercase() == job.name.to_lowercase()).map(|j| &j.when).filter(|w| same(w)).map_or_else(now, |w| w.since);
        all.retain(|j| j.name.to_lowercase() != job.name.to_lowercase());
        all.insert(0, job);
        self.save("jobs.json", &*all)
    }

    /// A copy of a backup ended on another tape than it began on. The next one goes on there.
    pub fn move_job(&self, name: &str, from: &str, to: &str) -> Answer<()> {
        let mut all = lock(&self.jobs);
        if let Some(j) = all.iter_mut().find(|j| j.name == name) {
            if j.tape == from {
                j.tape = to.into();
            } else if j.second == from {
                j.second = to.into();
            }
        }
        self.save("jobs.json", &*all)
    }

    /// Whether each copy of a backup has everything that was backed up so far: "ok", "behind" if something newer is only
    /// on another tape, or "missing" if the backup isn't on that tape at all.
    pub fn copies(&self, job: &KnownJob) -> Vec<Value> {
        let tapes = lock(&self.tapes).clone();
        let runs: Vec<Record> = lock(&self.activity).iter().filter(|r| r.kind == "backup" && r.name == job.name && r.result != "run").map(|r| Record { problems: vec![], ..r.clone() }).collect();
        let pass = |r: &Record| if r.pass == 0 { r.id } else { r.pass };
        let whole = |r: &Record| r.result != "bad" && !r.text.starts_with("Stopped") && r.text != PUT_OFF;
        let holds = |r: &Record| (r.done.files + r.unchanged.map_or(0, |u| u.files), r.done.bytes + r.unchanged.map_or(0, |u| u.bytes));
        [&job.tape, &job.second].into_iter().filter(|t| !t.is_empty()).map(|serial| {
            let Some(tape) = tapes.iter().find(|t| t.serial == *serial) else { return json!({ "tape": serial, "state": "missing", "verified": false, "when": null }) };
            // The newest one that got to its end. A tape that was erased since then doesn't have it anymore.
            let last = runs.iter().find(|r| r.tape == *serial && whole(r));
            let there = last.is_some_and(|r| r.started > tape.made) || self.kept_book(serial).map_or(last.is_some_and(|r| r.started >= tape.made), |b| newest(&b, &job.name).is_some());
            // A copy of a whole tape has everything that was backed up before it, too.
            let copied = lock(&self.activity).iter().filter(|r| r.kind == "copy" && r.tape == *serial && r.started > tape.made && r.text.starts_with("Copied")).map(|r| r.id).max().unwrap_or(0);
            let since = last.map_or(0, pass).max(copied);
            // Files can also change while the second copy waits for its tape.
            let newer = runs.iter().any(|r| r.tape != *serial && (r.done.files > 0 && pass(r) > since || last.is_some_and(|l| pass(r) == since && r.id > l.id && whole(r) && holds(r) != holds(l))));
            let state = if !there { "missing" } else if newer { "behind" } else { "ok" };
            json!({ "tape": serial, "state": state, "verified": there && self.verified(&job.name, serial), "when": last.filter(|_| there).map(|r| r.started) })
        }).collect()
    }

    /// Whether what a backup wrote is certainly gone: its tape was erased since then, or the practice tape was deleted. A real
    /// tape that isn't in the list may still have it.
    pub fn gone(&self, r: &Record) -> bool {
        if r.kind != "backup" || r.result == "run" || r.folder.is_empty() || r.done.files == 0 {
            return false;
        }
        let made = lock(&self.tapes).iter().find(|t| t.serial == r.tape).map(|t| t.made);
        match made {
            None => r.tape.starts_with("PRACTICE"),
            // That's the quick way. After the tape was read in again, only its list of files tells.
            Some(made) => r.started <= made && self.kept_book(&r.tape).is_some_and(|b| Self::find(&b, &r.folder).is_none()),
        }
    }

    pub fn forget_job(&self, name: &str) -> Answer<()> {
        let mut all = lock(&self.jobs);
        all.retain(|j| j.name != name);
        self.save("jobs.json", &*all)
    }

    /* ---------- what happened ---------- */

    /// Without the files that had problems, which can be many.
    pub fn activity(&self) -> Vec<Record> {
        lock(&self.activity).iter().map(|r| Record { problems: vec![], ..r.clone() }).collect()
    }

    pub fn problems(&self, id: u64) -> Answer {
        lock(&self.activity).iter().find(|r| r.id == id).map(|r| json!(r.problems)).ok_or_else(|| "That isn't in the list anymore.".into())
    }

    /// Adds something new, or updates it.
    pub fn record(&self, mut r: Record) -> u64 {
        {
            let mut all = lock(&self.activity);
            if r.id == 0 {
                r.id = all.iter().map(|r| r.id).max().unwrap_or(0) + 1;
            }
            let id = r.id;
            match all.iter_mut().find(|o| o.id == id) {
                Some(old) => *old = r.clone(),
                None => all.insert(0, r.clone()),
            }
            all.truncate(MOST_ACTIVITY);
        }
        self.save_activity();
        r.id
    }

    /// Whether everything this backup has on this tape so far, and what that builds on, was read back and matched. What isn't
    /// in the history anymore counts as verified.
    pub fn verified(&self, name: &str, tape: &str) -> bool {
        self.unproven(name, tape).is_empty()
    }

    /// What's missing for that.
    pub fn unproven(&self, name: &str, tape: &str) -> Vec<OnTape> {
        let mut left: Vec<OnTape> = vec![];
        for r in lock(&self.activity).iter().filter(|r| r.kind == "backup" && r.name == name && r.tape == tape && r.result != "run" && r.done.files > 0) {
            let own = (r.unproven.is_empty() && !r.checked).then(|| OnTape { tape: r.tape.clone(), folder: r.folder.clone() });
            for p in r.unproven.iter().cloned().chain(own) {
                if !left.contains(&p) {
                    left.push(p);
                }
            }
            // Everything before a full backup doesn't matter to it.
            if r.unchanged.is_none() {
                break;
            }
        }
        left
    }

    /// Where a saved backup has files that still have to be read back, on the tapes OpenLTO knows.
    pub fn to_verify(&self, job: &KnownJob) -> Vec<OnTape> {
        let mut left: Vec<OnTape> = vec![];
        for p in [&job.tape, &job.second].into_iter().filter(|t| !t.is_empty()).flat_map(|t| self.unproven(&job.name, t)) {
            let there = || self.tape(&p.tape).is_ok() && self.kept_book(&p.tape).is_some_and(|b| Self::find(&b, &p.folder).is_some());
            if !p.folder.is_empty() && !left.contains(&p) && there() {
                left.push(p);
            }
        }
        left
    }

    /// Every backup's folder on a tape, and whether what's in it was read back and matched. The ones without files don't count.
    pub fn parts(&self, tape: &str) -> Vec<Part> {
        // A practice tape is always there to be asked, if the list kept on this computer was lost.
        let practice = self.tape(tape).is_ok_and(|t| !t.real);
        let Some(book) = self.kept_book(tape).or_else(|| practice.then(|| self.book(tape).ok()).flatten()) else { return vec![] };
        let Some(Entry::Dir(top)) = book.root.entries.get(TOP) else { return vec![] };
        let name = lock(&self.tapes).iter().find(|t| t.serial == tape).map(|t| t.name.clone()).unwrap_or_default();
        let whole = self.read_whole(tape);
        let all = lock(&self.activity);
        let runs: Vec<&Record> = all.iter().filter(|r| r.kind == "backup").collect();
        let left: HashSet<&str> = runs.iter().flat_map(|r| &r.unproven).filter(|p| p.tape == tape).map(|p| p.folder.as_str()).collect();
        let mut parts = vec![];
        for (job, dir) in &top.entries {
            let Entry::Dir(dir) = dir else { continue };
            for (run, d) in &dir.entries {
                let Entry::Dir(d) = d else { continue };
                if !has_files(d) {
                    continue;
                }
                let (folder, made) = (format!("{TOP}/{job}/{run}"), d.times.created.seconds);
                let its = |r: &&&Record| r.folder == folder && r.tape == tape || r.started <= made && r.ended.is_none_or(|e| made <= e) && (r.tape == tape || r.tapes.contains(&name)) && openlto_engine::backup::job_folder(&r.name).is_some_and(|j| j == *job);
                let verified = whole.is_some_and(|w| w >= made) || !left.contains(folder.as_str()) && match runs.iter().find(its) {
                    // With several tapes, the ones that weren't read back are in `unproven`.
                    Some(r) => r.result != "run" && (r.checked || !r.unproven.is_empty()),
                    // The history only goes back so far.
                    None => all.len() >= MOST_ACTIVITY,
                };
                parts.push(Part { folder, verified });
            }
        }
        parts
    }

    /// When a whole tape was read back the last time, with everything as it should be.
    fn read_whole(&self, tape: &str) -> Option<i64> {
        lock(&self.health).get(tape)?.iter().filter(|p| p.sure && matches!(p.kind.as_str(), "check" | "copy")).map(|p| p.when).max()
    }

    /// For the window: how many of a tape's backups there are, how many weren't read back yet, how many of its files are known
    /// to be damaged, and when something on it was verified the last time. Nothing if there are no backups on it.
    pub fn verified_state(&self, tape: &str) -> Option<Value> {
        let parts = self.parts(tape);
        if parts.is_empty() {
            return None;
        }
        let damaged = self.kept_book(tape).and_then(|b| lock(&self.damaged).get(&b.uuid).map(BTreeSet::len)).unwrap_or(0);
        let when = lock(&self.activity).iter().filter(|r| r.tape == tape && r.checked && r.done.files > 0 && matches!(r.kind.as_str(), "backup" | "check" | "copy")).filter_map(|r| r.ended).max();
        Some(json!({ "all": parts.len(), "left": parts.iter().filter(|p| !p.verified).count(), "damaged": damaged, "when": when.or(self.read_whole(tape)) }))
    }

    /// The whole tape was read back and matched, or `only` some folders on it. A backup is verified now if nothing of it is
    /// left anywhere else that wasn't. `holds` is the list of files on the tape: if it was erased since a backup, this says
    /// nothing about that one.
    pub fn now_verified(&self, tape: &str, holds: &Index, only: Option<&[String]>) {
        let read = |folder: &str| only.is_none_or(|l| l.iter().any(|f| f == folder));
        for r in lock(&self.activity).iter_mut().filter(|r| r.kind == "backup" && r.result != "run") {
            if r.unproven.is_empty() {
                // From before 1.0.13, or without anything new to write. With several tapes, nobody knows which were read back.
                if r.tape != tape || r.tapes.len() > 1 || !still_there(holds, r) || !read(&r.folder) {
                    continue;
                }
            } else {
                r.unproven.retain(|p| p.tape != tape || !read(&p.folder) || Self::find(holds, &p.folder).is_none());
                if !r.unproven.is_empty() {
                    continue;
                }
            }
            r.checked = true;
            let text = match r.text.as_str() {
                NOT_VERIFIED | NOT_ALL_VERIFIED | CHECK_STOPPED => "Verified",
                NOTHING_NEW_NOT_VERIFIED => "Nothing has changed",
                _ => continue,
            };
            (r.result, r.text) = ("good".into(), text.into());
        }
        self.save_activity();
    }

    /// What was read back and matched: the tapes, and the backups' folders on them.
    pub fn verified_runs(&self) -> HashSet<(String, String)> {
        let tapes: Vec<String> = lock(&self.tapes).iter().map(|t| t.serial.clone()).collect();
        tapes.into_iter().flat_map(|t| self.parts(&t).into_iter().filter(|p| p.verified).map(move |p| (t.clone(), p.folder))).collect()
    }

    fn save_activity(&self) {
        // Losing a line in the history mustn't end a backup.
        let _ = self.save("activity.json", &*lock(&self.activity));
    }

    pub fn settings(&self) -> Settings {
        lock(&self.settings).clone()
    }

    pub fn set(&self, new: Settings) -> Answer<()> {
        openlto_bridge::allow_large_blocks(new.large_blocks);
        *lock(&self.settings) = new.clone();
        self.save("settings.json", &new)
    }
}

fn has_files(d: &Dir) -> bool {
    d.entries.values().any(|e| match e {
        Entry::Dir(d) => has_files(d),
        Entry::File(_) => true,
    })
}

/// Whether a tape still has what this backup put on it.
fn still_there(holds: &Index, r: &Record) -> bool {
    if !r.folder.is_empty() {
        return Library::find(holds, &r.folder).is_some();
    }
    // It had nothing to write, so there's an older one.
    let Some(Entry::Dir(job)) = openlto_engine::backup::job_folder(&r.name).and_then(|j| holds.find(&[TOP, &j])) else { return false };
    job.entries.values().any(|e| matches!(e, Entry::Dir(d) if d.times.created.seconds <= r.started))
}

fn join(path: &str, name: &str) -> String {
    if path.is_empty() { name.into() } else { format!("{path}/{name}") }
}

/// The backups whose files a backup shows, by volume and folder: more than one if it only holds changes.
pub struct View {
    pub runs: Vec<(String, String)>,
    whole: Option<Arc<History>>,
}

impl View {
    /// Whether it's this one's copy of a file that's shown.
    pub fn shows(&self, run: usize, at: &str) -> bool {
        self.whole.as_ref().is_none_or(|h| matches!(h.files.find(&names(at)), Some(Kept::File { run: r, .. }) if *r == run))
    }
}

/// The names in a path on a tape.
pub fn names(path: &str) -> Vec<&str> {
    path.split('/').filter(|n| !n.is_empty()).collect()
}

/// A file or folder on a tape, as the window shows it.
fn entry(name: &str, path: &str, e: &Entry) -> Value {
    match e {
        Entry::Dir(d) => {
            let origin = d.xattrs.iter().find(|x| x.key == ORIGIN).map(|x| String::from_utf8_lossy(&x.value).into_owned());
            line(name, path, false, origin.as_deref(), size_of(d), d.times.modified)
        }
        Entry::File(f) => line(name, path, true, None, Amount { files: 1, bytes: f.length }, f.times.modified),
    }
}

/// The same, for a backup seen as a whole.
fn kept(name: &str, path: &str, k: &Kept) -> Value {
    match k {
        Kept::Folder(f @ Folder { origin, modified, .. }) => line(name, path, false, origin.as_deref(), f.amount(), *modified),
        Kept::File { modified, .. } => line(name, path, true, None, k.amount(), *modified),
    }
}

fn line(name: &str, path: &str, file: bool, origin: Option<&str>, size: Amount, when: Time) -> Value {
    // A drive's folder is called D on the tape and D: on the screen.
    let shown = match origin {
        Some("/") => "Whole system",
        Some(o) => o.trim_end_matches('\\'),
        None => name,
    };
    json!({ "name": shown, "path": path, "file": file, "size": Amounts::from(size), "when": when.seconds })
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_tapes_file_stays_in_its_folder() {
        for serial in ["HU12345678", "PRACTICE01", "VT-1_a"] {
            assert_eq!(super::file_name(serial), serial);
        }
        for (serial, name) in [("..\\..\\x", "%2E%2E%5C%2E%2E%5Cx"), ("../x", "%2E%2E%2Fx"), ("C:x", "C%3Ax"), ("%2E", "%252E"), ("CON", "%CON"), ("", ""), ("-a", "%2Da")] {
            assert_eq!(super::file_name(serial), name);
        }
    }

    #[test]
    fn backups_from_the_internet_belong_to_both_systems() {
        use crate::{schedule::When, KnownJob, Wanted};
        let job = |include: &[&str]| KnownJob { wanted: Wanted { include: include.iter().map(|s| s.to_string()).collect(), ..Wanted::default() }, name: String::new(), tape: String::new(), second: String::new(), check: false, everything: false, when: When::default() };
        assert_eq!(job(&["https://huggingface.co/a/b"]).elsewhere(), None);
        let (here, there, other) = if cfg!(windows) { (r"D:\x", "/x", "Linux") } else { ("/x", r"D:\x", "Windows") };
        assert_eq!((job(&["https://a/b", here]).elsewhere(), job(&["https://a/b", there]).elsewhere()), (None, Some(other)));
    }
}
