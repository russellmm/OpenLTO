//! Brings files back from a tape.

use crate::backup::{only_this_file, refs, ORIGIN, TOP};
use crate::choose::Amount;
use crate::history::{based_on, Folder, History, Kept};
use crate::pace::NEAR;
use crate::{paths, Problem, Progress, Through, Watch};
use openlto_drive::Drive;
use openlto_ltfs::index::Times;
use openlto_ltfs::{name, Entry, Error, File, Index, Reader, Result, Volume};
use openlto_scsi::Transport;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Destination {
    /// What was picked goes in this folder: restoring `.../D/Photos/2024` gives `2024` in there.
    Folder(PathBuf),
    /// Back where it was. Only for backups made by OpenLTO.
    Original,
}

/// If a file already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Existing {
    #[default]
    Skip,
    Overwrite,
    /// The restored one gets a number in its name.
    KeepBoth,
    /// Overwrites only files that are older than the one on tape.
    KeepNewer,
}

#[derive(Debug, Clone, Default)]
pub struct Restored {
    pub files: Amount,
    /// How many of them have no stored checksum, so they couldn't be compared. Other programs don't always store one.
    pub unknown: u64,
    /// Files that were already there and were left alone.
    pub skipped: u64,
    pub problems: Vec<Problem>,
    pub stopped: bool,
    /// Files that are damaged on the tape, by their paths there.
    pub damaged: Vec<String>,
}

/// Restores files and folders from one tape, given by their paths on it. An empty path means everything.
pub fn restore<T: Transport>(drive: &mut Drive<T>, volume: &Volume, picked: &[Vec<&str>], to: &Destination, existing: Existing, watch: &mut dyn Watch) -> Result<Restored> {
    let mut fetch = Fetch::new(to);
    for p in picked {
        fetch.add(&[&volume.index], &volume.index.uuid, p)?;
    }
    let mut done = fetch.from(drive, volume, existing, watch)?;
    done.problems.extend(fetch.finish());
    Ok(done)
}

/// Files and folders to bring back, and where to. They can come from several tapes, which go in one after the other.
pub struct Fetch {
    to: Destination,
    files: Vec<Wanted>,
    folders: BTreeMap<PathBuf, Times>,
    /// So that something picked twice comes back once.
    picked: HashSet<(PathBuf, String, Vec<String>)>,
    /// Two files from a tape can want the same place, because Windows doesn't tell A from a.
    written: HashSet<String>,
    problems: Vec<Problem>,
    /// The backup that was looked at last, as a whole. Somebody who picks many things often picks them all from there.
    whole: Option<(String, Vec<String>, Arc<History>)>,
}

struct Wanted {
    place: PathBuf,
    volume: String,
    path: Vec<String>,
    length: u64,
}

impl Fetch {
    pub fn new(to: &Destination) -> Fetch {
        Fetch { to: to.clone(), files: vec![], folders: BTreeMap::new(), picked: HashSet::new(), written: HashSet::new(), problems: vec![], whole: None }
    }

    /// Adds something by its path on a tape. In a backup that only holds changes, that's the file or folder as it was at
    /// that backup, wherever its files are. `tapes` are the lists of files of the tapes that are known.
    pub fn add(&mut self, tapes: &[&Index], volume: &str, path: &[&str]) -> Result<()> {
        let path: Vec<String> = path.iter().map(|n| name::tidy(n)).collect();
        let nowhere = || Error::Refused(format!("There's no \"{}\" on this tape.", path.join("/")));
        let index = *tapes.iter().find(|t| t.uuid == volume).ok_or_else(nowhere)?;
        let source = Source::of(tapes, index, &path, &mut self.whole);
        if !path.is_empty() && !source.has(&path) {
            return Err(nowhere());
        }
        if let Source::Backup { history, .. } = &source {
            self.problems.extend(history.missing.iter().map(|b| Problem {
                path: path.join("/").into(),
                what: format!("This backup continues one on the tape \"{}\" ({}) that isn't there. Files that were only in that one can't be restored", b.tape, b.serial),
            }));
        }
        let picks = if self.to == Destination::Original { source.drives(&path) } else { vec![path] };
        for pick in picks {
            let target = Target::new(&source, &pick, &self.to)?;
            source.each(&pick, &mut |path, what| match (target.place(path), what) {
                (Some(place), Found::Folder(times)) => {
                    self.folders.insert(place, times);
                }
                (Some(place), Found::File(volume, path, length)) => {
                    if self.picked.insert((place.clone(), volume.to_string(), path.clone())) {
                        self.files.push(Wanted { place, volume: volume.into(), path, length });
                    }
                }
                (None, Found::Folder(_)) => {}
                (None, Found::File(..)) => self.problems.push(Problem { path: path.join("/").into(), what: "OpenLTO doesn't know where this file was".into() }),
            });
        }
        Ok(())
    }

    /// Adds single files by their volumes and paths, exactly as they are on the tapes. In a folder, those from different
    /// places keep the folders they don't have in common.
    pub fn add_files(&mut self, tapes: &[&Index], files: &[(String, String)]) {
        let mut found: Vec<(&Index, Vec<&str>, usize, u64)> = vec![];
        for (volume, path) in files {
            let names: Vec<&str> = path.split('/').collect();
            let index = tapes.iter().find(|t| t.uuid == *volume);
            match index.and_then(|i| Some((*i, i.find(&names)?))) {
                Some((index, Entry::File(f))) => {
                    // What's in a backup's folder is as it was on disk, starting with the drive.
                    let backup = names.len() > 4 && names[0] == TOP;
                    found.push((index, names, if backup { 3 } else { 0 }, f.length));
                }
                _ => self.problems.push(Problem { path: path.into(), what: "It isn't on the tape anymore".into() }),
            }
        }
        let folder = |n: &(&Index, Vec<&str>, usize, u64)| n.1[n.2..n.1.len() - 1].iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut common: Option<Vec<String>> = None;
        for f in &found {
            let own = &f.1[f.2..f.1.len() - 1];
            match &mut common {
                None => common = Some(folder(f)),
                Some(c) => c.truncate(c.iter().zip(own).take_while(|(a, b)| a == b).count()),
            }
        }
        let common = common.map_or(0, |c| c.len());
        // For each drive or share in a backup, where it was.
        let mut origins: HashMap<(&str, Vec<&str>), Option<PathBuf>> = HashMap::new();
        let mut seen: HashSet<PathBuf> = HashSet::new();
        for (index, names, skip, length) in &found {
            let (base, skip) = match &self.to {
                Destination::Folder(f) => (paths::exact(f).ok(), skip + common),
                Destination::Original if *skip == 0 => (None, 0),
                Destination::Original => {
                    let base = origins.entry((&index.uuid, names[..4].to_vec())).or_insert_with(|| match index.find(&names[..4]) {
                        Some(Entry::Dir(d)) => origin_of(d).filter(|o| paths::is_origin(o)).and_then(|o| paths::exact(Path::new(&o)).ok()),
                        _ => None,
                    });
                    (base.clone(), 4)
                }
            };
            let path: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            let Some(mut place) = base else {
                self.problems.push(Problem { path: path.join("/").into(), what: "OpenLTO doesn't know where this file was".into() });
                continue;
            };
            for depth in skip..names.len() - 1 {
                place.push(paths::safe_name(names[depth]));
                // A folder that has to be made gets its old date.
                if seen.insert(place.clone()) && !place.exists() {
                    if let Some(Entry::Dir(d)) = index.find(&names[..=depth]) {
                        self.folders.entry(place.clone()).or_insert(d.times);
                    }
                }
            }
            place.push(paths::safe_name(names[names.len() - 1]));
            if self.picked.insert((place.clone(), index.uuid.clone(), path.clone())) {
                self.files.push(Wanted { place, volume: index.uuid.clone(), path, length: *length });
            }
        }
    }

    /// The tapes that are needed, by volume, and how much comes from each.
    pub fn tapes(&self) -> Vec<(String, Amount)> {
        let mut all: Vec<(String, Amount)> = vec![];
        for f in &self.files {
            let more = |a: Amount| Amount { files: a.files + 1, bytes: a.bytes + f.length };
            match all.iter_mut().find(|(v, _)| *v == f.volume) {
                Some((_, a)) => *a = more(*a),
                None => all.push((f.volume.clone(), more(Amount::default()))),
            }
        }
        all
    }

    fn make_folders(&mut self) {
        for place in self.folders.keys() {
            if let Err(e) = fs::create_dir_all(place) {
                self.problems.push(Problem { path: paths::plain(place), what: e.to_string() });
            }
        }
    }

    /// Brings back the files that are on this tape.
    pub fn from<T: Transport>(&mut self, drive: &mut Drive<T>, volume: &Volume, existing: Existing, watch: &mut dyn Watch) -> Result<Restored> {
        watch.step("Restoring");
        self.make_folders();
        let mut done = Restored::default();
        let mut files: Vec<(&Wanted, &File)> = vec![];
        for w in self.files.iter().filter(|w| w.volume == volume.index.uuid) {
            match volume.index.find(&refs(&w.path)) {
                Some(Entry::File(f)) => files.push((w, f)),
                _ => done.problems.push(Problem { path: w.path.join("/").into(), what: "It isn't on the tape anymore".into() }),
            }
        }
        // By place on tape, so that everything comes off in one pass.
        files.sort_by_key(|(_, f)| openlto_ltfs::volume::order(volume, f));
        let mut progress = Progress { all_files: files.len() as u64, all_bytes: files.iter().map(|(_, f)| f.length).sum(), ..Progress::default() };
        // Where the tape has to be wound a good deal.
        let block = volume.label.block_size as u64;
        let (mut far, mut end) = (vec![], None);
        for (_, f) in &files {
            let (partition, start, _) = openlto_ltfs::volume::order(volume, f);
            far.push(f.length > 0 && end.is_none_or(|(p, e)| p != partition || start.saturating_sub(e) > NEAR / block));
            if f.length > 0 {
                end = Some((partition, start + f.length / block));
            }
        }
        progress.pace.ahead = far.iter().filter(|f| **f).count() as u64;
        progress.left = Some(progress.pace.left(progress.all_bytes));
        let mut reader = Reader::new(drive, volume);
        let top = if let Destination::Folder(f) = &self.to { paths::exact(f).ok() } else { None };
        for ((wanted, file), far) in files.into_iter().zip(far) {
            let mut place = wanted.place.clone();
            if watch.stop() {
                done.stopped = true;
                break;
            }
            progress.begin(wanted.path.join("/"), file.length);
            if far {
                progress.pace.wind(Instant::now());
            }
            let twice = self.written.contains(&key(&place));
            let there = fs::symlink_metadata(&place).ok();
            let keep_both = twice || existing == Existing::KeepBoth && there.is_some();
            let older = |m: &fs::Metadata| m.modified().is_ok_and(|t| openlto_ltfs::Time::from(t) < file.times.modified);
            if let Some(m) = there.filter(|_| !keep_both) {
                if existing == Existing::Skip || existing == Existing::KeepNewer && !older(&m) {
                    done.skipped += 1;
                    progress.files += 1;
                    progress.bytes += file.length;
                    continue;
                }
            }
            if keep_both {
                let own = place.file_name().unwrap_or_default().to_string_lossy().into_owned();
                place = (2..).map(|n| place.with_file_name(paths::numbered(&own, n))).find(|p| !p.exists() && !self.written.contains(&key(p))).unwrap_or(place);
            }
            self.written.insert(key(&place));
            let mut problem = |what: String| done.problems.push(Problem { path: paths::plain(&place), what });
            let after = progress.bytes + file.length;
            let mut stopped = false;
            let result = one(&mut reader, file, &place, top.as_deref(), &mut self.written, &mut progress, watch, &mut stopped);
            if stopped {
                done.stopped = true;
                break;
            }
            match result {
                Ok(m) if m != Some(false) => {
                    done.files = Amount { files: done.files.files + 1, bytes: done.files.bytes + file.length };
                    done.unknown += u64::from(m.is_none());
                }
                Ok(_) => {
                    problem(match file.sha256() {
                        Some(_) => "It doesn't match its checksum, so it's damaged. The damaged copy has \"(damaged)\" in its name".into(),
                        None => "It's shorter than it should be, so it may be incomplete. The copy has \"(damaged)\" in its name".into(),
                    });
                    done.damaged.push(wanted.path.join("/"));
                }
                Err(Error::File(e)) if e.kind() == io::ErrorKind::StorageFull => {
                    return Err(Error::Refused(format!("There's no room left for {}.", paths::plain(&place).display())));
                }
                Err(Error::File(e)) => problem(e.to_string()),
                Err(e) if only_this_file(&e) => {
                    problem(e.to_string());
                    done.damaged.push(wanted.path.join("/"));
                }
                Err(e) => return Err(e),
            }
            progress.files += 1;
            progress.bytes = after;
            watch.progress(&progress);
        }
        Ok(done)
    }

    /// Goes on without one of the tapes. What's on it is reported, and everything else still comes back.
    pub fn without(&mut self, volume: &str, why: &str) {
        let (gone, there) = std::mem::take(&mut self.files).into_iter().partition(|f| f.volume == volume);
        self.files = there;
        let gone: Vec<Wanted> = gone;
        self.problems.extend(gone.iter().map(|f| Problem { path: paths::plain(&f.place), what: why.into() }));
    }

    /// Gives the folders their dates, and says what couldn't be found. This comes last, because putting files in a folder
    /// changes its date.
    pub fn finish(mut self) -> Vec<Problem> {
        if self.files.is_empty() {
            self.make_folders();
        }
        for (place, times) in self.folders.iter().rev() {
            let _ = set_times(place, true, times);
        }
        self.problems
    }
}

/// Where picked files are looked up.
enum Source<'a> {
    /// The tape's own list of files.
    Tape(&'a Index),
    /// A backup that continues another one, seen as a whole. `top` is its place on the tape.
    Backup { tapes: &'a [&'a Index], top: Vec<String>, history: Arc<History> },
}

enum Found<'a> {
    Folder(Times),
    /// The tape's volume, the path on that tape, and how long it is.
    File(&'a str, Vec<String>, u64),
}

impl<'a> Source<'a> {
    fn of(tapes: &'a [&'a Index], index: &'a Index, path: &[String], last: &mut Option<(String, Vec<String>, Arc<History>)>) -> Source<'a> {
        let run = path.get(..3).filter(|p| p[0] == TOP).and_then(|p| match index.find(&refs(p)) {
            Some(Entry::Dir(d)) => based_on(d).map(|_| p),
            _ => None,
        });
        let Some(p) = run else { return Source::Tape(index) };
        if last.as_ref().is_none_or(|(v, r, _)| *v != index.uuid || r != p) {
            *last = History::of(tapes, &index.uuid, &refs(p)).map(|h| (index.uuid.clone(), p.to_vec(), Arc::new(h)));
        }
        match last {
            Some((_, _, history)) => Source::Backup { tapes, top: p.to_vec(), history: history.clone() },
            None => Source::Tape(index),
        }
    }

    fn has(&self, path: &[String]) -> bool {
        match self {
            Source::Tape(index) => index.find(&refs(path)).is_some(),
            Source::Backup { top, history, .. } => path.len() == top.len() || history.files.find(&path[top.len()..]).is_some(),
        }
    }

    /// What a folder was called on disk, if it's a drive's or a share's.
    fn origin(&self, path: &[String]) -> Option<String> {
        match self {
            Source::Tape(index) => match index.find(&refs(path)) {
                Some(Entry::Dir(d)) => origin_of(d),
                _ => None,
            },
            Source::Backup { top, history, .. } => match history.files.find(path.get(top.len()..)?) {
                Some(Kept::Folder(f)) => f.origin.clone(),
                _ => None,
            },
        }
    }

    /// For a whole backup, the folders of the drives and shares in it, which know where they were.
    fn drives(&self, pick: &[String]) -> Vec<Vec<String>> {
        let names: Vec<&String> = match self {
            Source::Tape(index) => match index.find(&refs(pick)) {
                Some(Entry::Dir(d)) => d.entries.keys().collect(),
                _ => vec![],
            },
            Source::Backup { top, history, .. } if pick.len() == top.len() => history.files.inside.keys().collect(),
            _ => vec![],
        };
        let inside: Vec<_> = names.into_iter().map(|n| [pick, std::slice::from_ref(n)].concat()).filter(|p| self.origin(p).is_some()).collect();
        if inside.is_empty() { vec![pick.to_vec()] } else { inside }
    }

    /// Goes through a file or a folder, folders before what's in them.
    fn each(&self, pick: &[String], found: &mut dyn FnMut(&[&str], Found<'_>)) {
        match self {
            Source::Tape(index) => {
                let mut each = |path: &[&str], e: &Entry| {
                    found(path, match e {
                        Entry::Dir(d) => Found::Folder(d.times),
                        Entry::File(f) => Found::File(&index.uuid, path.iter().map(|n| n.to_string()).collect(), f.length),
                    });
                };
                // Only what's in there, and not the whole tape for every single thing somebody picked.
                match index.find(&refs(pick)) {
                    _ if pick.is_empty() => index.walk(&mut |path, e| each(path, e)),
                    Some(e) => below(e, &mut refs(pick), &mut each),
                    None => {}
                }
            }
            Source::Backup { tapes, top, history } => {
                let times = |f: &Folder, inside: &[&str]| {
                    let (volume, path) = history.place(f.run, inside);
                    match tapes.iter().find(|t| t.uuid == volume).and_then(|t| t.find(&refs(&path))) {
                        Some(Entry::Dir(d)) => d.times,
                        _ => Times::all(f.modified),
                    }
                };
                let mut path = refs(pick);
                let whole = pick.len() == top.len();
                if whole {
                    found(&path, Found::Folder(times(&history.files, &[])));
                }
                let mut go = |path: &[&str], k: &Kept| {
                    let inside = &path[top.len()..];
                    match k {
                        Kept::Folder(f) => found(path, Found::Folder(times(f, inside))),
                        Kept::File { run, length, .. } => {
                            let (volume, place) = history.place(*run, inside);
                            found(path, Found::File(volume, place, *length));
                        }
                    }
                };
                if whole {
                    return walk(&history.files, &mut path, &mut go);
                }
                let Some(k) = history.files.find(&pick[top.len()..]) else { return };
                go(&path, k);
                if let Kept::Folder(f) = k {
                    walk(f, &mut path, &mut go);
                }
            }
        }
    }
}

fn origin_of(d: &openlto_ltfs::Dir) -> Option<String> {
    d.xattrs.iter().find(|x| x.key == ORIGIN).and_then(|x| String::from_utf8(x.value.clone()).ok())
}

fn below<'a>(e: &'a Entry, path: &mut Vec<&'a str>, each: &mut dyn FnMut(&[&str], &Entry)) {
    each(path, e);
    if let Entry::Dir(d) = e {
        for (n, e) in &d.entries {
            path.push(n);
            below(e, path, each);
            path.pop();
        }
    }
}

fn walk<'a>(folder: &'a Folder, path: &mut Vec<&'a str>, each: &mut dyn FnMut(&[&str], &Kept)) {
    for (n, k) in &folder.inside {
        path.push(n);
        each(path, k);
        if let Kept::Folder(f) = k {
            walk(f, path, each);
        }
        path.pop();
    }
}

/// How places are told apart: Windows takes A and a for the same.
fn key(p: &Path) -> String {
    if cfg!(windows) { p.to_string_lossy().to_lowercase() } else { p.to_string_lossy().into_owned() }
}

/// Works out where things go.
struct Target {
    /// How many names at the start of a path on tape don't matter on disk.
    skip: usize,
    base: PathBuf,
}

impl Target {
    fn new(source: &Source<'_>, pick: &[String], to: &Destination) -> Result<Target> {
        match to {
            Destination::Folder(f) => {
                let base = paths::exact(f).map_err(Error::File)?;
                Ok(Target { skip: pick.len().saturating_sub(1), base })
            }
            Destination::Original => {
                // The folder of the drive or share knows what it was called.
                if let Some((n, base)) = (1..=pick.len()).find_map(|n| Some((n, source.origin(&pick[..n])?))).filter(|(_, o)| paths::is_origin(o)) {
                    return Ok(Target { skip: n, base: paths::exact(Path::new(&base)).map_err(Error::File)? });
                }
                Err(Error::Refused("OpenLTO doesn't know where this was originally. Restore it to a folder instead.".into()))
            }
        }
    }

    fn place(&self, path: &[&str]) -> Option<PathBuf> {
        let names = path.get(self.skip..)?;
        Some(names.iter().fold(self.base.clone(), |p, n| p.join(paths::safe_name(n))))
    }
}

/// Restores one file. It gets its real name only once it's complete, so a restore that's cut off leaves no half files
/// that look whole. Says whether it matches its checksum, if it has one. `top` is the folder that nothing may lead out of.
#[allow(clippy::too_many_arguments)] // All of them change from file to file.
fn one<T: Transport>(reader: &mut Reader<'_, T>, file: &File, place: &Path, top: Option<&Path>, written: &mut HashSet<String>, progress: &mut Progress, watch: &mut dyn Watch, stopped: &mut bool) -> Result<Option<bool>> {
    let folder = place.parent().unwrap_or(place);
    fs::create_dir_all(folder).map_err(Error::File)?;
    if let Some(target) = &file.link {
        if top.is_some_and(|t| !stays_in(t, folder, target)) {
            return Err(Error::Unreadable(format!("It's a link to {target}, which isn't in the folder you're restoring to, so OpenLTO left it out")));
        }
        return link(target, place).map(|()| Some(true)).map_err(Error::File);
    }
    let part = folder.join(format!(".openlto-{}-{}.part", std::process::id(), file.id));
    let result = (|| {
        let to = io::BufWriter::with_capacity(1 << 20, fs::File::create(&part).map_err(Error::File)?);
        let mut out = Through { to, progress, watch, stopped: false };
        let checked = reader.read(file, &mut out);
        *stopped = out.stopped;
        let checked = checked?;
        out.flush().map_err(Error::File)?;
        drop(out);
        let good = checked.matches != Some(false);
        let place = if good {
            place.to_path_buf()
        } else {
            // Nobody asked for a damaged copy, so it never takes the place of anything.
            let name = damaged_name(place);
            let free = |p: &PathBuf| fs::symlink_metadata(p).is_err() && !written.contains(&key(p));
            let names = std::iter::once(name.clone()).chain((2..).map(|n| paths::numbered(&name, n)));
            let place = names.map(|n| place.with_file_name(n)).find(free).unwrap_or_else(|| place.with_file_name(&name));
            written.insert(key(&place));
            place
        };
        set_times(&part, false, &file.times).map_err(Error::File)?;
        // Windows won't replace a read-only file. Whether it should be replaced was decided before.
        if let Ok(m) = fs::symlink_metadata(&place) {
            if m.permissions().readonly() {
                writable(&place, m.permissions()).map_err(Error::File)?;
            }
        }
        fs::rename(&part, &place).map_err(Error::File)?;
        if file.read_only {
            let mut p = fs::metadata(&place).map_err(Error::File)?.permissions();
            p.set_readonly(true);
            fs::set_permissions(&place, p).map_err(Error::File)?;
        }
        Ok(checked.matches)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    result
}

/// Whether a link in `folder` leads to something in `top`. If one didn't, the next restore could write through it to any
/// place. `..` only counts at the beginning: behind another link, nobody knows where it leads.
fn stays_in(top: &Path, folder: &Path, target: &str) -> bool {
    let Ok(below) = folder.strip_prefix(top) else { return false };
    let (mut depth, mut down) = (below.components().count(), false);
    for part in target.split('/') {
        match part {
            ".." if down || depth == 0 => return false,
            ".." => depth -= 1,
            "" | "." => {}
            _ => down = true,
        }
    }
    !target.is_empty() && !target.starts_with('/')
}

fn damaged_name(place: &Path) -> String {
    let name = place.file_name().unwrap_or_default().to_string_lossy();
    match name.rfind('.').filter(|&i| i > 0) {
        Some(i) => format!("{} (damaged){}", &name[..i], &name[i..]),
        None => format!("{name} (damaged)"),
    }
}

#[cfg(windows)]
#[allow(clippy::permissions_set_readonly_false)] // Only Windows gets here, where it means just that.
fn writable(place: &Path, mut p: fs::Permissions) -> io::Result<()> {
    p.set_readonly(false);
    fs::set_permissions(place, p)
}

#[cfg(not(windows))]
fn writable(_: &Path, _: fs::Permissions) -> io::Result<()> {
    // Replacing a file is up to the folder it's in.
    Ok(())
}

#[cfg(unix)]
fn link(target: &str, place: &Path) -> io::Result<()> {
    let _ = fs::remove_file(place);
    std::os::unix::fs::symlink(target, place)
}

#[cfg(not(unix))]
fn link(_: &str, _: &Path) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "It's a link, and OpenLTO can't restore those on Windows yet"))
}

fn set_times(place: &Path, _dir: bool, t: &openlto_ltfs::index::Times) -> io::Result<()> {
    let mut o = fs::File::options();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        const WRITE_ATTRIBUTES: u32 = 0x100;
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        o.access_mode(WRITE_ATTRIBUTES).custom_flags(if _dir { BACKUP_SEMANTICS } else { 0 });
    }
    #[cfg(not(windows))]
    o.read(true);
    let times = fs::FileTimes::new().set_modified(t.modified.into()).set_accessed(t.accessed.into());
    #[cfg(windows)]
    let times = {
        use std::os::windows::fs::FileTimesExt as _;
        times.set_created(t.created.into())
    };
    o.open(place)?.set_times(times)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_that_lead_out() {
        let (top, folder) = (Path::new("/out"), Path::new("/out/a/b"));
        for (target, stays) in [("c", true), ("../c", true), ("../../c/d", true), ("./c", true), ("../../../c", false), ("/etc", false), ("/out/a", false), ("c/../../..", false), ("c/..", false), ("", false)] {
            assert_eq!(stays_in(top, folder, target), stays, "{target}");
        }
        assert!(!stays_in(top, Path::new("/elsewhere"), "c"));
    }
}
