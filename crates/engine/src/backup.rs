//! Puts what was chosen on a tape, and checks a tape against its checksums.

use crate::choose::{Amount, Plan};
use crate::history::gone_notes;
use crate::net::{Downloads, CONNECTIONS};
use crate::queue::{Contents, Queue, Supply, READERS};
use crate::shrink::{Meter, Packed};
use crate::web::{Sum, NOTE};
use crate::{paths, Frozen, Problem, Progress, Through, Watch};
use openlto_drive::tape::Writer;
use openlto_drive::Drive;
use openlto_ltfs::index::{Times, Xattr};
use openlto_ltfs::volume::order;
use openlto_ltfs::{name, Entry, Error, File, Reader, Result, Session, Source, Time, Volume};
use openlto_scsi::Transport;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Duration;

/// The folder on tape that all backups go in.
pub const TOP: &str = "OpenLTO";
/// On a backup's folder: how it ended. A backup without it was cut off.
pub const RESULT: &str = "openlto.result";
/// On the folder of a drive or share: what it was called on disk, for restoring to the original place.
pub const ORIGIN: &str = "openlto.origin";

/// A backup up to this size is checked before the list of files goes to its own place at the start of the tape. Winding there
/// and back can take a minute each way, so a small backup takes half as long. A large one is closed properly first: next to
/// hours of checking, that minute is nothing.
const SMALL: u64 = 20_000_000_000;

#[derive(Debug, Clone)]
pub struct Job {
    pub name: String,
    /// Memory for reading ahead, in bytes.
    pub buffer: usize,
    /// The same for files that have to be downloaded. A lot helps: a tape is faster than most connections.
    pub web_buffer: u64,
    /// How long to keep trying while nothing at all comes through from the internet.
    pub web_patience: Duration,
    /// Counts what was downloaded, for somebody who wants to know while the tape winds. Nothing else can be said meanwhile.
    pub arrived: Arc<AtomicU64>,
    /// How fast the tape takes data at most, in bytes per second. If the download is quicker, it doesn't have to wait long.
    pub tape_speed: u64,
    /// The list of files is saved each time this many bytes were written, so that a lost connection costs no more than
    /// that. Each time takes a few seconds, because the tape stops.
    pub save_every: u64,
    /// Read everything back when it's done.
    pub check: bool,
    /// Go on with a tape whose last session was cut off.
    pub accept_cut_off: bool,
    /// For files that another program is using. Without it, they're read as they are, if that's possible at all.
    pub frozen: Option<Arc<dyn Frozen>>,
    /// The tape's new name, if somebody renamed it.
    pub rename: Option<String>,
}

impl Default for Job {
    fn default() -> Self {
        Job { name: "Backup".into(), buffer: 1 << 30, web_buffer: 4 << 30, web_patience: Duration::from_secs(600), arrived: Arc::default(), tape_speed: 180_000_000, save_every: 32_000_000_000, check: true, accept_cut_off: false, frozen: None, rename: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Complete,
    Stopped,
    TapeFull,
    /// Nothing was written, because the tape isn't the way it was when the plan was compared with it.
    OtherContents,
}

#[derive(Debug, Clone)]
pub struct Outcome {
    /// Where it is on the tape.
    pub folder: Vec<String>,
    pub end: End,
    pub stored: Amount,
    /// How many files came from a snapshot, because another program was using them.
    pub frozen: u64,
    /// How much room each file takes on the tape, as a guess.
    pub packed: Vec<Packed>,
    /// Files that aren't on the tape, or may not be right.
    pub problems: Vec<Problem>,
    pub checked: Option<Checked>,
    /// What's on the tape now. If the files were checked, its list of files was read back too.
    pub volume: Volume,
}

/// The folder on tape for a job with this name. Nothing if the name is too long.
pub fn job_folder(name: &str) -> Option<String> {
    let folder = match paths::windows_name(name.trim()) {
        n if n.is_empty() => "Backup".into(),
        n => name::tidy(&n),
    };
    name::problem(&folder).is_none().then_some(folder)
}

/// Backs up everything in the plan. An error means the drive or tape failed; what was saved before that is still there.
pub fn backup<T: Transport>(w: &mut Writer<'_, T>, job: &Job, plan: &Plan, watch: &mut dyn Watch) -> Result<Outcome> {
    // Nobody should be able to pull the tape out in the middle.
    w.lock(true)?;
    let result = locked(w, job, plan, watch);
    let unlocked = w.lock(false);
    let outcome = result?;
    unlocked?;
    Ok(outcome)
}

fn locked<T: Transport>(w: &mut Writer<'_, T>, job: &Job, plan: &Plan, watch: &mut dyn Watch) -> Result<Outcome> {
    watch.step("Getting the tape ready");
    let mut session = Session::begin(w, job.accept_cut_off)?;
    let Some(job_name) = job_folder(&job.name) else { return Err(Error::Refused("The job's name is too long.".into())) };
    let index = &session.volume().index;
    if plan.base.as_ref().is_some_and(|b| b.volume == index.uuid && b.generation != index.generation) {
        let volume = session.volume().clone();
        return Ok(Outcome { folder: vec![], end: End::OtherContents, stored: Amount::default(), frozen: 0, packed: vec![], problems: vec![], checked: None, volume });
    }
    if let Some(name) = &job.rename {
        session.rename(name)?;
    }
    let kind = if plan.base.is_some() { "incremental" } else { "full" };
    let mut folder = vec![TOP.to_string(), job_name, String::new()];
    let stamp = crate::now::stamp();
    folder[2] = format!("{stamp}, {kind}");
    for n in 2.. {
        if session.volume().index.find(&refs(&folder)).is_none() {
            break;
        }
        folder[2] = format!("{stamp} ({n}), {kind}");
    }

    let mut problems = plan.problems.clone();
    let mut stored = Amount::default();
    let mut meter = Meter::default();
    let mut end = End::Complete;
    // From the start, so that a backup that's cut off can still be read and continued.
    let mut notes: Vec<Xattr> = plan.base.iter().map(|b| b.note()).collect();
    notes.extend(gone_notes(&plan.gone));
    session.add_dir(&refs(&folder), &Source { times: Times::all(Time::now()), xattrs: notes.clone(), ..Source::default() })?;
    let place = |to: &[String]| -> Vec<String> { folder.iter().chain(to).cloned().collect() };

    // The folders' own dates, for when everything is in them.
    let mut dates: Vec<(Vec<String>, Times)> = vec![];
    let files: Vec<_> = plan.items.iter().filter(|i| !i.dir && i.web.is_none()).collect();
    let queue = Queue::new(files, job.buffer, job.frozen.as_deref());
    let online: Vec<_> = plan.items.iter().filter_map(|i| i.web.as_deref()).collect();
    let any_online = !online.is_empty();
    let downloads = Downloads::new(online, plan.web.as_deref(), job.web_buffer, job.web_patience, job.tape_speed).counting(&job.arrived);
    let mut progress = Progress { all_files: plan.total.files, all_bytes: plan.total.bytes, to_fetch: plan.items.iter().filter(|i| i.web.is_some()).map(|i| i.size).sum(), ..Progress::default() };
    let result = std::thread::scope(|scope| {
        for _ in 0..READERS {
            scope.spawn(|| queue.work());
        }
        for _ in 0..if any_online { CONNECTIONS } else { 0 } {
            scope.spawn(|| downloads.work());
        }
        // However this ends, the readers have to be let go, or the scope would wait for them forever.
        let _stop = StopAtEnd(&queue, &downloads);
        // The readers fill the memory in the meantime.
        if plan.total.files > 0 {
            watch.step("Winding the tape");
            (progress.fetched, progress.waiting) = (any_online.then_some(0), any_online);
            watch.progress(&progress);
            session.get_ready()?;
        }
        watch.step("Writing");
        let (mut from_disk, mut from_web, mut unsaved) = (0, 0, 0u64);
        for item in &plan.items {
            if watch.stop() {
                end = End::Stopped;
                break;
            }
            let to = place(&item.to);
            let mut source = Source { read_only: item.read_only, ..Source::default() };
            let times = |modified| Times { created: item.created.unwrap_or(modified), changed: modified, modified, accessed: modified, backed_up: Time::now() };
            if item.dir {
                source.times = times(item.modified);
                source.xattrs.extend(item.origin.iter().map(|o| Xattr { key: ORIGIN.into(), value: o.clone().into_bytes() }));
                source.xattrs.extend(item.note.iter().map(|n| Xattr { key: NOTE.into(), value: n.clone().into_bytes() }));
                source.xattrs.extend(gone_notes(&item.gone));
                match session.add_dir(&refs(&to), &source) {
                    Ok(()) => dates.push((to, source.times)),
                    Err(Error::Refused(why)) => problems.push(Problem { path: paths::plain(&item.from), what: why }),
                    Err(e) => return Err(e),
                }
                continue;
            }
            progress.begin(paths::plain(&item.from).display().to_string(), item.size);
            let (supply, count): (&dyn Supply, _) = if item.web.is_some() { (&downloads, &mut from_web) } else { (&queue, &mut from_disk) };
            let n = *count;
            *count += 1;
            if !refilled(supply, n, &mut progress, watch) {
                end = End::Stopped;
                break;
            }
            let taken = supply.next(n);
            let mut problem = |what: String| problems.push(Problem { path: paths::plain(&item.from), what });
            let (opened, data) = match taken {
                Ok(t) => t,
                Err(e) => {
                    problem(why(&e));
                    continue;
                }
            };
            source.times = times(opened.map_or(item.modified, |o| o.modified));
            source.read_only = opened.map_or(item.read_only, |o| o.read_only);
            source.xattrs.extend(item.note.iter().map(|n| Xattr { key: NOTE.into(), value: n.clone().into_bytes() }));
            if let (Some(own), Some(new)) = (item.from.file_name(), to.last()) {
                if name::tidy(&own.to_string_lossy()) != *new {
                    problem(format!("On tape, this file has the same name as another one in this folder, so it was saved as \"{new}\""));
                }
            }
            meter.begin(item.size);
            let mut data = Counted { data, meter: &mut meter, progress: &mut progress, watch, supply, n, stopped: false };
            match session.add_file(&refs(&to), &source, &mut data) {
                Ok(added) => {
                    // It was compared in memory already. This says the same about what the tape was given.
                    if matches!(item.web.as_deref().map(|w| &w.sum), Some(Sum::Sha256(s)) if !s.eq_ignore_ascii_case(&added.sha256)) {
                        problem("It isn't the same as on the website, so don't rely on this copy".into());
                    }
                    if data.data.changed() {
                        problem("It changed during the backup, so the copy may not be usable".into());
                    }
                    data.meter.end(added.id, added.bytes, to.last().map_or("", String::as_str));
                    stored.files += 1;
                    stored.bytes += added.bytes;
                    unsaved += added.bytes;
                }
                Err(Error::File(_)) if data.stopped => {
                    end = End::Stopped;
                    break;
                }
                Err(Error::File(e)) => problem(why(&e)),
                Err(Error::Refused(why)) => problem(why),
                Err(Error::Full) => {
                    end = End::TapeFull;
                    break;
                }
                Err(e) => return Err(e),
            }
            drop(data);
            progress.files += 1;
            if unsaved >= job.save_every {
                watch.step("Saving the list of files");
                set_dates(&mut session, &dates)?;
                if save(&mut session, &mut stored)? {
                    end = End::TapeFull;
                    break;
                }
                watch.step("Writing");
                unsaved = 0;
            }
        }
        Ok(())
    });
    result?;
    let packed = meter.finish();
    set_dates(&mut session, &dates)?;
    let with = |word: &str| -> Vec<Xattr> { [Xattr { key: RESULT.into(), value: word.into() }].into_iter().chain(notes.clone()).collect() };
    const FULL: &str = "tape full";
    session.describe(&refs(&folder), with(match end {
        End::Complete => "complete",
        End::Stopped => "stopped",
        End::TapeFull | End::OtherContents => FULL,
    }))?;
    if end == End::Complete {
        session.if_short(&refs(&folder), with(FULL));
    }
    watch.step("Saving the list of files");
    if save(&mut session, &mut stored)? && end == End::Complete {
        end = End::TapeFull;
    }
    let mut early = None;
    if job.check && !watch.stop() && stored.bytes <= SMALL {
        early = Some(session.look(|drive, volume| check(drive, volume, &[&refs(&folder)], watch))?);
    }
    watch.step("Finishing the tape");
    // Also if checking went wrong. The tape has to be fine whatever comes of that.
    let volume = session.finish()?;
    let checked = match early {
        Some(c) => c?,
        None if !job.check || watch.stop() => return Ok(Outcome { folder, end, stored, frozen: queue.frozen(), packed, problems, checked: None, volume }),
        None => check(w.drive(), &volume, &[&refs(&folder)], watch)?,
    };
    // Without its list of files, a tape is hard to use, so that has to come back right too.
    watch.step("Checking the list of files");
    if !volume.index_reads_back(w.drive())? {
        return Err(Error::Damaged("the list of files doesn't come back the way it was written".into()));
    }
    Ok(Outcome { folder, end, stored, frozen: queue.frozen(), packed, problems, checked: Some(checked), volume })
}

/// Saves the list of files. Says whether the tape was too short for all of them, so that some have to go on another one.
fn save<T: Transport>(session: &mut Session<'_, '_, T>, stored: &mut Amount) -> Result<bool> {
    session.save()?;
    let lost = session.take_lost();
    for (_, length) in &lost {
        *stored = Amount { files: stored.files.saturating_sub(1), bytes: stored.bytes.saturating_sub(*length) };
    }
    Ok(!lost.is_empty())
}

fn set_dates<T: Transport>(session: &mut Session<'_, '_, T>, dates: &[(Vec<String>, Times)]) -> Result<()> {
    dates.iter().try_for_each(|(path, times)| session.date(&refs(path), *times))
}

struct StopAtEnd<'q, 'a>(&'q Queue<'a>, &'q Downloads<'a>);
impl Drop for StopAtEnd<'_, '_> {
    fn drop(&mut self) {
        self.0.stop();
        self.1.stop();
    }
}

pub(crate) fn refs(path: &[String]) -> Vec<&str> {
    path.iter().map(String::as_str).collect()
}

/// The system's reason, in words that say what to do about it.
fn why(e: &std::io::Error) -> String {
    // Windows: another program has the file open, or a part of it locked.
    if cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)) {
        return "Another program is using it".into();
    }
    e.to_string()
}

/// Waits until there's enough in memory to keep the tape moving for a while. Says no if somebody wants to stop.
fn refilled(supply: &dyn Supply, n: usize, progress: &mut Progress, watch: &mut dyn Watch) -> bool {
    supply.refill(n, &mut |full| {
        (progress.buffer, progress.fetched) = (full, supply.fetched());
        progress.waiting = progress.fetched.is_some();
        watch.progress(progress);
        !watch.stop()
    });
    progress.waiting = false;
    !watch.stop()
}

/// Keeps track of how much was read, and lets a person stop in the middle of a large file.
struct Counted<'c, 'q> {
    data: Box<dyn Contents + 'q>,
    meter: &'c mut Meter,
    progress: &'c mut Progress,
    watch: &'c mut dyn Watch,
    supply: &'q dyn Supply,
    n: usize,
    stopped: bool,
}

impl std::io::Read for Counted<'_, '_> {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        if !refilled(self.supply, self.n, self.progress, self.watch) {
            self.stopped = true;
            return Err(std::io::Error::other("Stopped"));
        }
        let n = self.data.read(to)?;
        self.meter.add(&to[..n]);
        self.progress.bytes += n as u64;
        (self.progress.buffer, self.progress.fetched) = (self.supply.fullness(), self.supply.fetched());
        self.watch.progress(self.progress);
        Ok(n)
    }
}

/// What reading a tape back showed.
#[derive(Debug, Clone, Default)]
pub struct Checked {
    pub good: Amount,
    /// Files without a stored checksum. They could be read, but not compared.
    pub unknown: Amount,
    /// Files that are damaged on the tape.
    pub bad: Vec<Problem>,
    /// It was stopped before the end.
    pub stopped: bool,
}

/// Every file in a folder on the tape, in the order they're on it.
pub(crate) fn files_in<'v>(volume: &'v Volume, folders: &[&[&str]]) -> Result<Vec<(Vec<&'v str>, &'v File)>> {
    let mut files: Vec<(Vec<&str>, &File)> = vec![];
    let tidy: Vec<Vec<String>> = folders.iter().map(|f| f.iter().map(|n| name::tidy(n)).collect()).collect();
    if let Some(gone) = folders.iter().find(|f| !f.is_empty() && volume.index.find(f).is_none()) {
        return Err(Error::Refused(format!("There's no \"{}\" on this tape.", gone.join("/"))));
    }
    volume.index.walk(&mut |path, e| {
        let inside = tidy.is_empty() || tidy.iter().any(|t| path.len() >= t.len() && path.iter().zip(t).all(|(a, b)| a == b));
        if let Entry::File(f) = e {
            if inside {
                files.push((path.to_vec(), f));
            }
        }
    });
    files.sort_by_key(|(_, f)| order(volume, f));
    Ok(files)
}

/// Whether going on with the next file makes sense.
pub(crate) fn only_this_file(e: &Error) -> bool {
    matches!(e, Error::Damaged(_) | Error::Unreadable(_) | Error::Drive(openlto_scsi::Error::Check { .. } | openlto_scsi::Error::BadReply(_)))
}

/// Somebody who looks at the files a check reads anyway.
pub trait Eyes {
    /// The next file, by its path on the tape and its length. Its contents only come if this says yes.
    fn begin(&mut self, _path: &str, _length: u64) -> bool {
        false
    }
    fn more(&mut self, _data: &[u8]) {}
    /// That was all of it. `whole` if nothing was wrong with it.
    fn end(&mut self, _whole: bool) {}
}

struct Closed;
impl Eyes for Closed {}

/// Where a file goes that's being checked: nowhere, or past somebody's eyes.
struct Past<'a>(Option<&'a mut dyn Eyes>);

impl std::io::Write for Past<'_> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if let Some(e) = &mut self.0 {
            e.more(data);
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Reads every file in a folder on the tape, and compares it with its checksum. Writes nothing anywhere.
///
/// `folders` are the ones to read, by the names in their paths. Without any, it's everything.
pub fn check<T: Transport>(drive: &mut Drive<T>, volume: &Volume, folders: &[&[&str]], watch: &mut dyn Watch) -> Result<Checked> {
    check_and_look(drive, volume, folders, watch, &mut Closed)
}

/// The same, for somebody who wants to see some of the files on their way.
pub fn check_and_look<T: Transport>(drive: &mut Drive<T>, volume: &Volume, folders: &[&[&str]], watch: &mut dyn Watch, eyes: &mut dyn Eyes) -> Result<Checked> {
    watch.step("Checking");
    let files = files_in(volume, folders)?;
    let mut done = Checked::default();
    let mut progress = Progress { all_files: files.len() as u64, all_bytes: files.iter().map(|(_, f)| f.length).sum(), ..Progress::default() };
    // The tape may wind for a minute before the first file comes.
    watch.progress(&progress);
    let mut reader = Reader::new(drive, volume);
    for (path, file) in files {
        if watch.stop() {
            done.stopped = true;
            break;
        }
        progress.begin(path.join("/"), file.length);
        let after = progress.bytes + file.length;
        if file.link.is_none() {
            let looks = eyes.begin(&progress.now, file.length);
            let mut out = Through { to: Past(if looks { Some(&mut *eyes) } else { None }), progress: &mut progress, watch, stopped: false };
            let result = reader.read(file, &mut out);
            let stopped = out.stopped;
            if looks {
                eyes.end(!stopped && result.as_ref().is_ok_and(|c| c.matches != Some(false)));
            }
            if stopped {
                done.stopped = true;
                break;
            }
            let mut bad = |what: String| done.bad.push(Problem { path: PathBuf::from(path.join("/")), what });
            match result {
                Ok(c) => match c.matches {
                    Some(true) => done.good = Amount { files: done.good.files + 1, bytes: done.good.bytes + file.length },
                    Some(false) => bad("Its contents don't match its checksum".into()),
                    None => done.unknown = Amount { files: done.unknown.files + 1, bytes: done.unknown.bytes + file.length },
                },
                Err(e) if only_this_file(&e) => bad(e.to_string()),
                Err(e) => return Err(e),
            }
        }
        progress.files += 1;
        // A damaged file may have ended early.
        progress.bytes = after;
        watch.progress(&progress);
    }
    Ok(done)
}
