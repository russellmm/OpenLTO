//! Copies one tape to another. There's one drive, so everything goes on a disk in between, in several rounds if it doesn't
//! fit there at once. The old tape is only read.

use super::{begin, counted, files, need_a_look, only_ours, Ending, Need, Now, Reporter, Running};
use crate::health::Whole;
use crate::library::{Amounts, KnownTape, Library};
use crate::notes::Notes;
use crate::real::AnyDrive;
use crate::{disk, say, Answer};
use openlto_drive::tape::Writer;
use openlto_engine::choose::Amount;
use openlto_engine::transfer::{Between, Ended, Transfer};
use openlto_engine::uranium::open_any;
use openlto_engine::Watch as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Left free on the disk, for everything else that uses it.
const KEEP_FREE: u64 = 10_000_000_000;
const WORTHWHILE: u64 = 100_000_000_000;

/// What the temporary file is called, with a number in between.
const BEGINS: &str = "OpenLTO copy ";
const ENDS: &str = ".tmp";

/// Written down as long as there may be a temporary file, which can be as large as a tape.
struct Noted(Notes);

impl Noted {
    fn new(library: &Library, at: &Path) -> Noted {
        let note = Notes::new(library.own_folder(), "copying");
        note.write(&[at.display().to_string()]);
        Noted(note)
    }
}

impl Drop for Noted {
    fn drop(&mut self) {
        // If the file is still there, because it couldn't be deleted, the next start tries again.
        if self.0.read().first().is_none_or(|at| !Path::new(at).exists()) {
            self.0.write(&[]);
        }
    }
}

/// Finds a temporary file that a crash left behind, and gives back what removes it, and nothing that isn't called like one.
pub fn left_behind(own: &Path) -> impl FnOnce() + Send + 'static {
    let note = Notes::new(own, "copying");
    let left = note.read();
    // Before 1.0.8, it was always in this file. Whoever changes that can only have files deleted that are called like this.
    let old = note.file().and_then(|f| Some((f.to_path_buf(), std::fs::read_to_string(f).ok()?)));
    move || {
        // Another copy may have begun by now, and has written down its own.
        if left.first().is_some_and(|at| is_settled(at)) && note.read() == left {
            note.write(&[]);
        }
        if let Some((old, at)) = old {
            if is_settled(&at) {
                let _ = std::fs::remove_file(old);
            }
        }
    }
}

/// Deletes the file, and says whether there's nothing left to do about it.
fn is_settled(at: &str) -> bool {
    let at = Path::new(at.trim());
    let ours = at.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix(BEGINS)?.strip_suffix(ENDS)).is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    // Its drive may only be missing right now.
    !ours || std::fs::remove_file(at).is_ok() || at.parent().is_some_and(Path::is_dir) && !at.exists()
}

pub struct Wish {
    pub from: String,
    pub to: String,
    /// Keeps the files in memory in between, and no more than this many bytes at a time.
    pub memory: Option<u64>,
    /// Otherwise in a folder on a disk with room.
    pub folder: PathBuf,
    /// Uses no more of the disk than this, in bytes.
    pub most: Option<u64>,
}

/// This much stays free for everything else on the computer.
const MEMORY_FREE: u64 = 16 << 30;

/// How much memory a copy could use right now.
pub fn free_memory() -> u64 {
    crate::disk::memory().map_or(0, |(free, _)| free.saturating_sub(MEMORY_FREE))
}

/// How much fits in between at once, or why that isn't enough.
fn room(wish: &Wish, needs: u64, largest: u64) -> Answer<u64> {
    if let Some(m) = wish.memory {
        if m > free_memory() {
            return Err(format!("Only {} GB of memory can be used right now. Choose less, or close other programs first.", free_memory() >> 30));
        }
        if m == 0 || m < largest {
            return Err(format!("The largest file on the tape has {:.1} GB, and has to fit in memory. Use more memory, or a folder on a disk.", largest as f64 / 1e9));
        }
        return Ok(m);
    }
    let free = disk::free(&wish.folder).ok_or("OpenLTO can't tell how much space is free on that disk.")?.saturating_sub(KEEP_FREE);
    let most = wish.most.map_or(free, |m| m.min(free));
    // With less, somebody would have to change tapes far too often. Whoever sets a limit decides that for themselves.
    let least = largest.max(if wish.most.is_some() { 0 } else { needs.min(WORTHWHILE) });
    if most < least {
        return Err(format!("There isn't enough free space on that disk. OpenLTO needs at least {:.0} GB, plus 10 GB to spare.", (least as f64 / 1e9).ceil()));
    }
    Ok(most)
}

pub fn start(running: &Arc<Running>, library: &Arc<Library>, wish: Wish) -> Answer<()> {
    let alone = running.alone()?;
    let (from, to) = (library.tape(&wish.from)?, library.tape(&wish.to)?);
    if from.serial == to.serial {
        return Err("Choose two different tapes.".into());
    }
    only_ours(&to)?;
    if from.real != to.real {
        return Err("One of these is a practice tape. Choose two real tapes, or two practice tapes.".into());
    }
    if to.used.files > 0 {
        return Err(format!("\"{}\" isn't empty. Choose an empty tape, or erase that one first.", to.name));
    }
    if from.used.files == 0 {
        return Err(format!("There's nothing on \"{}\" to copy.", from.name));
    }
    if from.used.bytes > to.free {
        return Err(format!("\"{}\" may be too small for everything on \"{}\".", to.name, from.name));
    }
    if wish.memory.is_none() && (!wish.folder.is_absolute() || !wish.folder.is_dir()) {
        return Err("Choose a folder for the temporary files, with its full path.".into());
    }
    room(&wish, from.used.bytes, 0)?;
    library.at_hand(&from.serial)?;
    let first = Now { kind: "copy".into(), name: from.name.clone(), tape_name: from.name.clone(), step: "getting-ready".into(), all: from.used, tapes: vec![from.serial.clone()], ..Now::default() };
    begin(alone, running, library, first, to.serial.clone(), move |library, watch| {
        // The history is about the tape that was written.
        watch.record.tape_name = to.name.clone();
        copy(library, watch, &wish, &from, &to)
    })
}

/// The drive with this tape in it, once somebody has put it there. Nothing if they stopped instead.
fn get(library: &Library, watch: &mut Reporter, tape: &KnownTape, other: &KnownTape, role: &'static str, left: Amount) -> Answer<Option<AnyDrive>> {
    if tape.real && !library.real.holds(&tape.serial) {
        if watch.in_drive {
            watch.eject();
        }
        let need = Need { tape: tape.serial.clone(), name: tape.name.clone(), kept: tape.kept.clone(), real: true, used: vec![tape.serial.clone(), other.serial.clone()], left: left.into(), role, ..Need::default() };
        if watch.wait_for(need).is_none_or(|t| t.is_empty()) {
            return Ok(None);
        }
    }
    watch.change(|n| n.tape_name = tape.name.clone());
    let drive = library.insert_for_job(&tape.serial, watch.listener(&tape.serial))?;
    watch.in_drive = tape.real;
    Ok(Some(drive))
}

fn copy(library: &Arc<Library>, watch: &mut Reporter, wish: &Wish, from: &KnownTape, to: &KnownTape) -> Answer<Ending> {
    let stopped = |t: Option<&Transfer>| {
        let begun = t.is_some_and(|t| t.written.files > 0);
        let text = if begun { "Stopped early. Erase the new tape before you try again" } else { "Stopped before anything was written" };
        Ok(Ending { done: t.map_or(Amount::default(), |t| t.written), ..Ending::new("warn", text) })
    };
    let Some(mut drive) = get(library, watch, from, to, "read", Amount::default())? else { return stopped(None) };
    let mut volume = open_any(&mut drive).map_err(say)?;
    let mut t = Transfer::new(&volume);
    t.rename = to.new_name();
    // Another computer or program may have added something. Then what somebody chose was for a tape that holds less.
    let grew = Amounts::from(t.all) != from.used;
    if grew {
        library.learn(&from.serial, &mut drive, volume.clone())?;
    }
    let most = room(wish, t.all.bytes, t.largest)?;
    let rounds = |bytes: u64| bytes.div_ceil(most.max(1));
    if grew && rounds(t.all.bytes) > rounds(from.used.bytes).max(1) {
        let size = |bytes: u64| if bytes < 999_500_000_000 { format!("{:.0} GB", (bytes as f64 / 1e9).ceil()) } else { format!("{:.2} TB", bytes as f64 / 1e12) };
        return Err(format!("\"{}\" holds more than OpenLTO's list said: {}, not {}. The list is up to date now. Start the copy again, so you can choose how much memory or disk space to use.", from.name, size(t.all.bytes), size(from.used.bytes)));
    }
    let at = wish.folder.join(format!("{BEGINS}{}{ENDS}", std::process::id()));
    let _noted = wish.memory.is_none().then(|| Noted::new(library, &at));
    let between = if wish.memory.is_some() { Between::Memory } else { Between::Disk(&at) };
    let mut all_took = None;
    let left = |all: Amount, done: Amount| Amount { files: all.files.saturating_sub(done.files), bytes: all.bytes.saturating_sub(done.bytes) };
    loop {
        watch.wind(0.0, library.fill(&from.serial), t.all.bytes);
        let before = counted(from, &mut drive);
        let begun = t.read.bytes;
        let loaded = t.load(&mut drive, &volume, between, most, watch);
        // All of it in one go is as good as a check.
        let whole = Whole::new(loaded.is_ok() && begun == 0 && t.all_read(), t.unknown + t.problems.len() as u64);
        watch.wear(from, &mut drive, &before, 0, t.read.bytes - begun, whole);
        let (load, ended) = loaded.map_err(say)?;
        drop(drive);
        if ended == Ended::Stopped {
            return stopped(Some(&t));
        }

        let Some(mut d) = get(library, watch, to, from, "write", left(t.all, t.written))? else { return stopped(Some(&t)) };
        if t.written.files == 0 && library.freshen(&to.serial, &mut d)?.free < t.all.bytes {
            return Err(format!("\"{}\" is too small for everything on \"{}\".", to.name, from.name));
        }
        watch.wind(library.fill(&to.serial), t.all.bytes as f64 / to.capacity.max(1) as f64, t.all.bytes);
        let before = counted(to, &mut d);
        let begun = t.written.bytes;
        let written = {
            let (mut w, _) = Writer::begin(&mut d, &to.serial).map_err(say)?;
            t.unload(&mut w, &to.serial, &load, watch)
        };
        let packed = watch.wear(to, &mut d, &before, t.written.bytes - begun, 0, Whole::No);
        drop(load);
        let (v, ended) = written.map_err(|e| match e {
            openlto_ltfs::Error::Full => format!("\"{}\" is full, and not everything fit on it. Erase it, and use a tape that holds more.", to.name),
            e => say(e),
        })?;
        let took = super::took(library, to, &v, &mut t.packed, packed.filter(|_| ended == Ended::Done));
        all_took = if begun == 0 { took } else { all_took.zip(took).map(|(a, b)| a + b) };
        library.learn(&to.serial, &mut d, v.clone())?;
        library.written(&to.serial);
        if ended == Ended::Stopped {
            return stopped(Some(&t));
        }
        if t.all_read() {
            return check(library, watch, t, to, d, &v).map(|e| Ending { took: all_took, ..e });
        }
        drop(d);
        // The rest, with the old tape again.
        let Some(back) = get(library, watch, from, to, "read", left(t.all, t.read))? else { return stopped(Some(&t)) };
        drive = back;
        volume = open_any(&mut drive).map_err(say)?;
        if volume.index.uuid != t.uuid {
            return Err(format!("Something else is on \"{}\" now, so the copy can't be finished.", from.name));
        }
    }
}

/// Reads the whole new tape back.
fn check(library: &Arc<Library>, watch: &mut Reporter, t: Transfer, to: &KnownTape, mut d: AnyDrive, v: &openlto_ltfs::Volume) -> Answer<Ending> {
    watch.wind(0.0, library.fill(&to.serial), t.written.bytes);
    let before = counted(to, &mut d);
    let c = openlto_engine::check(&mut d, v, &[], watch);
    let sure = c.as_ref().is_ok_and(|c| !c.stopped && c.bad.is_empty());
    watch.wear(to, &mut d, &before, 0, c.as_ref().map_or(0, |c| c.good.bytes), Whole::new(sure, 0));
    let c = c.map_err(say)?;
    library.found_damaged(&v.index.uuid, super::on_tape(&c.bad), |_| !c.stopped);
    let (n, bad) = (t.problems.len() as u64, c.bad.len() as u64);
    let (result, text) = match (bad, watch.stop(), n) {
        (b, ..) if b > 0 => ("bad", format!("{} damaged on the new tape", files(b))),
        (_, true, _) => ("warn", "Copied, not verified".into()),
        (_, _, n) if n > 0 => ("warn", need_a_look(n)),
        _ => ("good", "Copied and verified".to_string()),
    };
    Ok(Ending { done: t.written, problems: t.problems.into_iter().chain(c.bad).collect(), checked: sure, unknown: t.unknown, ..Ending::new(result, text) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crash_leaves_no_large_file() {
        let dir = std::env::temp_dir().join(format!("openlto-copy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let left = |name: &str| {
            std::fs::write(dir.join(name), "data").unwrap();
            std::fs::write(dir.join("copying.txt"), dir.join(name).display().to_string()).unwrap();
            left_behind(&dir)();
            (dir.join(name).exists(), dir.join("copying.txt").exists())
        };
        assert_eq!(left("OpenLTO copy 1234.tmp"), (false, false));
        for other in ["Photos.tmp", "OpenLTO copy .tmp", "OpenLTO copy of my files.tmp"] {
            assert_eq!(left(other), (true, false), "{other}");
        }
        std::fs::write(dir.join("copying.txt"), dir.join("gone/OpenLTO copy 5.tmp").display().to_string()).unwrap();
        left_behind(&dir)();
        assert!(dir.join("copying.txt").exists(), "that disk may come back");
        // One that begins while the last one is cleaned up keeps its file, and its note.
        let (last, new) = (dir.join("OpenLTO copy 6.tmp"), dir.join("OpenLTO copy 7.tmp"));
        for at in [&last, &new] {
            std::fs::write(at, "data").unwrap();
        }
        std::fs::write(dir.join("copying.txt"), last.display().to_string()).unwrap();
        let clean = left_behind(&dir);
        std::fs::write(dir.join("copying.txt"), new.display().to_string()).unwrap();
        clean();
        assert_eq!((last.exists(), new.exists(), std::fs::read_to_string(dir.join("copying.txt")).unwrap()), (false, true, new.display().to_string()));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
