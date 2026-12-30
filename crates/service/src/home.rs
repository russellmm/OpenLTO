//! Where OpenLTO keeps its own files, and moving them somewhere else.
//!
//! Each computer has a small folder of its own, which says where the data is. The data itself can be on any drive, also one
//! that Windows and Linux on the same computer both use, or one on the network. Only one OpenLTO works with it at a time.

use crate::library::now;
use crate::real::Door;
use crate::{disk, lock, say, Answer, Service};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

/// Says where the data is, if it isn't in the computer's own folder, and where temporary files go.
const PLACE: &str = "location.json";
/// Marks a folder with OpenLTO's data, and says how it's written.
const MARK: &str = "openlto-data.json";
/// Raise this when an older OpenLTO would damage what a newer one wrote.
/// 2 since 1.0.14: the lists of files are compressed, and an older one would take them for lost and write its own.
const FORMAT: u32 = 2;
/// Locked while an OpenLTO uses the data. The system lets go of it whatever happens to the program.
const LOCK: &str = "in-use.lock";
/// Who that is, for telling others.
const USER: &str = "in-use.txt";
/// What's in this folder is only a part of a copy, or what's left of the old data after a move.
const HALF: &str = "moving.txt";

/// What belongs to the data, and what it's for. Nothing else in a folder is ever touched.
const PARTS: [(&str, &[&str]); 4] = [
    ("list", &["books", "catalog.db", "catalog.db-wal"]),
    ("previews", &["previews.db", "previews.db-wal"]),
    ("practice", &["tapes"]),
    ("other", &["tapes.json", "jobs.json", "activity.json", "settings.json", "damaged.json", "health.json", "keys.json", "online.json", "last-test.txt", "tapes.damaged", "jobs.damaged", "activity.damaged", "settings.damaged", "damaged.damaged", "health.damaged", MARK]),
];
/// SQLite makes these again.
const SCRAPS: [&str; 2] = ["catalog.db-shm", "previews.db-shm"];

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Place {
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<PathBuf>,
    /// For what would wear out a disk that somebody wants to spare.
    #[serde(skip_serializing_if = "Option::is_none")]
    temporary: Option<PathBuf>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Mark {
    format: u32,
    version: String,
    /// When that version was built. Since 1.3.3.
    built: String,
}

impl Place {
    fn read(own: &Path) -> Place {
        fs::read_to_string(own.join(PLACE)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    fn save(&self, own: &Path) -> Answer<()> {
        let at = own.join(PLACE);
        if self.folder.is_none() && self.temporary.is_none() {
            return fs::remove_file(at).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) }).map_err(|e| cannot_write(&e));
        }
        disk::replace(&at, &serde_json::to_string(self).map_err(say)?, disk::For::Anybody).map_err(|e| cannot_write(&e))
    }
}

/// The folder somebody chose for temporary files. Each computer has its own, since they have different drives.
pub fn temporary(own: &Path) -> Option<PathBuf> {
    Place::read(own).temporary
}

/// Nothing if OpenLTO should ask each time.
pub fn choose_temporary(own: &Path, folder: Option<&Path>) -> Answer<()> {
    if let Some(f) = folder {
        if !f.is_absolute() || !f.is_dir() {
            return Err("Choose a folder that exists, with its full path.".into());
        }
        // Never something that's there already, whatever it leads to.
        let probe = f.join(format!("openlto-{}-{}.tmp", std::process::id(), openlto_ltfs::Time::now().nanos));
        File::create_new(&probe).and_then(|_| fs::remove_file(&probe)).map_err(|e| cannot_write(&e))?;
    }
    Place { temporary: folder.map(Path::to_path_buf), ..Place::read(own) }.save(own)
}

type NewDoor = Box<dyn Fn() -> Box<dyn Door> + Send + Sync>;

/// OpenLTO on this computer, wherever its data is.
pub struct Home {
    /// The computer's own folder.
    own: PathBuf,
    door: NewDoor,
    now: RwLock<Open>,
    moving: Mutex<bool>,
    done: AtomicU64,
    all: AtomicU64,
}

struct Open {
    folder: PathBuf,
    service: Service,
    _hold: Option<Hold>,
}

/// Why the data can't be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trouble {
    pub folder: PathBuf,
    pub text: String,
}

/// Keeps every other OpenLTO out for as long as it exists.
struct Hold {
    _file: File,
    note: PathBuf,
}

impl Drop for Hold {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.note);
    }
}

fn this_computer() -> String {
    let name = if cfg!(windows) { std::env::var("COMPUTERNAME").ok() } else { fs::read_to_string("/proc/sys/kernel/hostname").ok() };
    let system = if cfg!(windows) { "Windows" } else { "Linux" };
    match name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) {
        Some(n) => format!("{n} ({system})"),
        None => format!("another computer ({system})"),
    }
}

/// `None` if the disk can't lock files, which some on a network can't. Then nobody is kept out.
fn hold(folder: &Path) -> Answer<Option<Hold>> {
    let file = File::options().create(true).truncate(false).write(true).open(folder.join(LOCK)).map_err(|e| cannot_write(&e))?;
    let note = folder.join(USER);
    // The one that had it may be closing right now.
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(fs::TryLockError::WouldBlock) if Instant::now() < until => std::thread::sleep(Duration::from_millis(100)),
            Err(fs::TryLockError::WouldBlock) => {
                let who = fs::read_to_string(&note).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).unwrap_or("another computer".into());
                return Err(format!("OpenLTO on {who} is using this data right now. Close OpenLTO there first."));
            }
            Err(fs::TryLockError::Error(_)) => return Ok(None),
        }
    }
    let _ = fs::write(&note, this_computer());
    Ok(Some(Hold { _file: file, note }))
}

fn cannot_write(e: &io::Error) -> String {
    if e.kind() == io::ErrorKind::ReadOnlyFilesystem {
        return "This drive is read-only right now. If Windows uses it too, it may not have been shut down completely. Start Windows, turn off Fast Startup, and shut it down.".into();
    }
    format!("OpenLTO can't save files there: {e}.")
}

/// Whether OpenLTO's data is in this folder.
fn has_data(folder: &Path) -> bool {
    !folder.join(HALF).exists() && (folder.join(MARK).is_file() || folder.join("tapes.json").is_file() && folder.join("books").is_dir())
}

/// Refuses what a newer version wrote, and notes that this one was here.
fn mark(folder: &Path) -> Answer<()> {
    let at = folder.join(MARK);
    let found: Mark = fs::read_to_string(&at).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    if found.format > FORMAT {
        let built = if found.built.is_empty() { String::new() } else { format!(" (built {})", found.built) };
        return Err(format!("This data was last used by a newer version, OpenLTO {}{built}. Update OpenLTO on this computer first.", found.version));
    }
    let (version, built) = (env!("CARGO_PKG_VERSION"), openlto_engine::BUILT);
    if found.version == version && found.built == built && found.format == FORMAT {
        return Ok(());
    }
    fs::write(&at, json!({ "format": FORMAT, "version": version, "built": built }).to_string()).map_err(|e| cannot_write(&e))
}

fn size(path: &Path) -> u64 {
    let Ok(m) = fs::symlink_metadata(path) else { return 0 };
    if m.is_dir() { fs::read_dir(path).into_iter().flatten().flatten().map(|e| size(&e.path())).sum() } else { m.len() }
}

fn names() -> impl Iterator<Item = &'static str> {
    PARTS.iter().flat_map(|p| p.1.iter().copied())
}

/// Removes OpenLTO's data from a folder, and nothing else. The folder goes too if it's empty then.
fn clear(folder: &Path) -> io::Result<()> {
    for name in names().chain(SCRAPS).chain([LOCK, USER, HALF]) {
        let at = folder.join(name);
        let gone = if at.is_dir() { fs::remove_dir_all(&at) } else { fs::remove_file(&at) };
        gone.or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })?;
    }
    let _ = fs::remove_dir(folder);
    Ok(())
}

impl Home {
    /// `own` is this computer's own folder, where the data is too unless somebody moved it.
    pub fn open(own: &Path, door: NewDoor) -> Result<Home, Trouble> {
        let folder = Self::place(own);
        let trouble = |text: String| Trouble { folder: folder.clone(), text };
        if folder != own && !folder.is_dir() {
            crate::admin::wait_for_drives(Duration::from_secs(30));
        }
        if folder != own && !has_data(&folder) {
            return Err(trouble(if folder.is_dir() { "OpenLTO's data isn't in this folder anymore.".into() } else { "This folder isn't available. If it's on an external or network drive, make sure that drive is connected.".into() }));
        }
        fs::create_dir_all(own).and_then(|()| fs::create_dir_all(&folder)).map_err(|e| trouble(cannot_write(&e)))?;
        // Keys may be in it. A folder somebody chose stays the way it is, because others may use it too.
        disk::only_owner(own, true);
        let open = Self::use_it(own, &folder, &door).map_err(trouble)?;
        Ok(Home { own: own.into(), door, now: RwLock::new(open), moving: Mutex::new(false), done: AtomicU64::new(0), all: AtomicU64::new(0) })
    }

    fn use_it(own: &Path, folder: &Path, door: &NewDoor) -> Answer<Open> {
        let hold = hold(folder)?;
        mark(folder)?;
        let service = Service::at(folder, own, door()).map_err(say)?;
        Ok(Open { folder: folder.into(), service, _hold: hold })
    }

    /// Where the data is.
    pub fn place(own: &Path) -> PathBuf {
        Place::read(own).folder.unwrap_or_else(|| own.into())
    }

    /// Uses a folder from the next start on. For when the old one is gone: if there's no data in it, OpenLTO starts over.
    pub fn choose(own: &Path, picked: &Path) -> Answer<()> {
        let folder = Self::within(picked);
        fs::create_dir_all(&folder).map_err(|e| cannot_write(&e))?;
        if !has_data(&folder) {
            mark(&folder)?;
        }
        Self::note(own, &folder)
    }

    /// Whether a folder somebody picked has OpenLTO's data, itself or in a folder called OpenLTO.
    pub fn found(picked: &Path) -> bool {
        has_data(&Self::within(picked))
    }

    fn note(own: &Path, folder: &Path) -> Answer<()> {
        Place { folder: (folder != own).then(|| folder.into()), ..Place::read(own) }.save(own)
    }

    /// The folder itself, if the data is there or nothing else is. Otherwise one inside it, so that nothing gets mixed up.
    fn within(picked: &Path) -> PathBuf {
        let ours = |f: &Path| has_data(f) || f.join(HALF).exists() || fs::read_dir(f).map_or(true, |mut l| l.next().is_none());
        // A drive's main folder always gets one, even if the drive is empty.
        if (has_data(picked) || picked.parent().is_some()) && ours(picked) {
            return picked.into();
        }
        let more = (2..100).map(|n| format!("OpenLTO data {n}"));
        ["OpenLTO".to_string(), "OpenLTO data".into()].into_iter().chain(more).map(|n| picked.join(n)).find(|f| ours(f)).unwrap_or_else(|| picked.join("OpenLTO"))
    }

    /// The service, for as long as nobody is moving it.
    fn with<T>(&self, work: impl FnOnce(&Open) -> T) -> T {
        work(&self.now.read().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn moving(&self) -> bool {
        *lock(&self.moving)
    }

    /// Whether something is being written or read right now.
    pub fn busy(&self) -> bool {
        self.moving() || self.with(|o| o.service.busy())
    }

    /// Whether the data is somewhere else than usual, where another computer or system may use it too.
    pub fn moved(&self) -> bool {
        self.with(|o| o.folder != self.own)
    }

    /// None while the data is being moved.
    pub fn settings(&self) -> Option<crate::Settings> {
        (!self.moving()).then(|| self.with(|o| o.service.settings()))
    }

    pub fn in_background(&self) -> bool {
        !self.moving() && self.with(|o| o.service.in_background())
    }

    /// Has backups start by themselves from now on. `tell` hears the news about all jobs.
    pub fn keep_time(self: &std::sync::Arc<Self>, tell: impl Fn(crate::schedule::News) + Send + 'static) {
        let me = std::sync::Arc::downgrade(self);
        std::thread::spawn(move || loop {
            let Some(home) = me.upgrade() else { return };
            if !home.moving() {
                home.with(|o| o.service.at_this_time(now())).into_iter().for_each(&tell);
            }
            drop(home);
            std::thread::sleep(Duration::from_secs(4));
        });
    }

    pub fn call(&self, name: &str, args: Value) -> Answer {
        match name {
            "move_state" => Ok(json!({ "moving": self.moving(), "done": self.done.load(Ordering::Relaxed), "all": self.all.load(Ordering::Relaxed) })),
            _ if self.moving() => Err("OpenLTO is moving its data. Wait until that's done.".into()),
            "data_state" => Ok(self.with(|o| self.state(o))),
            "look_at_folder" => self.look(Path::new(args["folder"].as_str().unwrap_or_default().trim())),
            "move_data" => self.change(Path::new(args["folder"].as_str().unwrap_or_default().trim()), args["use"] == true),
            _ => self.with(|o| o.service.call(name, args)),
        }
    }

    fn state(&self, o: &Open) -> Value {
        let parts: Vec<Value> = PARTS.iter().map(|(what, names)| json!({ "what": what, "bytes": names.iter().chain(SCRAPS.iter().filter(|s| names.iter().any(|n| s.starts_with(n)))).map(|n| size(&o.folder.join(n))).sum::<u64>() })).collect();
        json!({ "folder": o.folder, "usual": self.own, "parts": parts, "free": disk::free(&o.folder), "keys": !o.service.has_no_keys() })
    }

    /// What would happen with a folder somebody picked.
    fn look(&self, picked: &Path) -> Answer {
        if !picked.is_absolute() {
            return Err("Choose a folder, with its full path.".into());
        }
        let to = if picked == self.own { picked.into() } else { Self::within(picked) };
        self.with(|o| {
            if same(&to, &o.folder) || same(picked, &o.folder) {
                return Err("OpenLTO's data is already in that folder.".into());
            }
            if to.starts_with(&o.folder) {
                return Err("That folder is inside the one OpenLTO uses now. Choose another one.".into());
            }
            let needs: u64 = names().map(|n| size(&o.folder.join(n))).sum();
            let there = if to.is_dir() { to.as_path() } else { picked };
            Ok(json!({ "folder": to, "has": has_data(&to), "needs": needs, "free": disk::free(there), "network": disk::shared(there), "keys": !o.service.has_no_keys(), "practice": size(&o.folder.join("tapes")) }))
        })
    }

    /// Moves the data to another folder, or uses the data that's in it already.
    fn change(&self, picked: &Path, use_that: bool) -> Answer {
        let plan = self.look(picked)?;
        let to = PathBuf::from(plan["folder"].as_str().unwrap_or_default());
        if plan["has"] != use_that {
            return Err(if use_that { "OpenLTO's data isn't in that folder." } else { "There's already OpenLTO data in that folder. Choose another one, or use that data." }.into());
        }
        if !use_that && plan["free"].as_u64().is_some_and(|f| f < plan["needs"].as_u64().unwrap_or(0) + (100 << 20)) {
            return Err("There isn't enough free space there.".into());
        }
        {
            let mut m = lock(&self.moving);
            if *m {
                return Err("OpenLTO is already moving its data.".into());
            }
            *m = true;
        }
        /// However this ends, OpenLTO can be used and closed again.
        struct Moving<'a>(&'a Mutex<bool>);
        impl Drop for Moving<'_> {
            fn drop(&mut self) {
                *lock(self.0) = false;
            }
        }
        let _moving = Moving(&self.moving);
        self.change_now(&to, use_that)
    }

    fn change_now(&self, to: &Path, use_that: bool) -> Answer {
        self.done.store(0, Ordering::Relaxed);
        self.all.store(0, Ordering::Relaxed);
        // Whoever still asks something gets the answer first.
        let mut o = self.now.write().unwrap_or_else(|e| e.into_inner());
        let quiet = o.service.quiet()?;
        let from = o.folder.clone();
        if !use_that {
            let copied = self.copy(&from, to);
            if let Err(e) = copied {
                let _ = clear(to);
                return Err(e);
            }
        }
        let next = Self::use_it(&self.own, to, &self.door).and_then(|n| Self::note(&self.own, to).map(|()| n));
        let next = match next {
            Ok(n) => n,
            Err(e) => {
                if !use_that {
                    let _ = clear(to);
                }
                return Err(e);
            }
        };
        drop(quiet);
        let old = std::mem::replace(&mut *o, next);
        drop(old);
        drop(o);
        // The new one has been read back and works. What can't be deleted only takes up space.
        let left = !use_that && {
            // If some of it stays, nobody should take that for the data.
            let _ = fs::write(from.join(HALF), "OpenLTO moved its data from here to another folder. You can delete what's left.");
            clear(&from).is_err()
        };
        Ok(json!({ "folder": to, "left": left.then_some(from) }))
    }

    fn copy(&self, from: &Path, to: &Path) -> Answer<()> {
        fs::create_dir_all(to).map_err(|e| cannot_write(&e))?;
        // Left from a move that was cut off.
        if to.join(HALF).exists() {
            clear(to).and_then(|()| fs::create_dir_all(to)).map_err(|e| cannot_write(&e))?;
        }
        fs::write(to.join(HALF), "OpenLTO is copying its data here. If this file is still here later, that didn't finish.").map_err(|e| cannot_write(&e))?;
        // It's written once and read back once.
        self.all.store(names().map(|n| size(&from.join(n))).sum::<u64>() * 2, Ordering::Relaxed);
        for name in names() {
            let at = from.join(name);
            if at.exists() {
                self.copy_one(&at, &to.join(name))?;
            }
        }
        fs::remove_file(to.join(HALF)).map_err(|e| cannot_write(&e))
    }

    fn copy_one(&self, from: &Path, to: &Path) -> Answer<()> {
        let trouble = |e: io::Error| if e.kind() == io::ErrorKind::ReadOnlyFilesystem { cannot_write(&e) } else { format!("{} couldn't be copied: {e}. OpenLTO keeps using the old folder.", from.display()) };
        if from.is_dir() {
            fs::create_dir_all(to).map_err(trouble)?;
            for e in fs::read_dir(from).map_err(trouble)? {
                let e = e.map_err(trouble)?;
                self.copy_one(&e.path(), &to.join(e.file_name()))?;
            }
            return Ok(());
        }
        let work = || -> io::Result<bool> {
            let (mut a, mut b) = (File::open(from)?, File::create(to)?);
            // Who may read it stays the same, if this disk knows about that.
            #[cfg(unix)]
            let _ = a.metadata().and_then(|m| b.set_permissions(m.permissions()));
            let (mut one, mut two) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
            loop {
                let n = a.read(&mut one)?;
                if n == 0 {
                    break;
                }
                b.write_all(&one[..n])?;
                self.done.fetch_add(n as u64, Ordering::Relaxed);
            }
            b.sync_all()?;
            drop(b);
            let (mut a, mut b) = (File::open(from)?, File::open(to)?);
            if a.metadata()?.len() != b.metadata()?.len() {
                return Ok(false);
            }
            loop {
                let n = a.read(&mut one)?;
                if n == 0 {
                    return Ok(true);
                }
                b.read_exact(&mut two[..n])?;
                if one[..n] != two[..n] {
                    return Ok(false);
                }
                self.done.fetch_add(n as u64, Ordering::Relaxed);
            }
        };
        if work().map_err(trouble)? {
            return Ok(());
        }
        Err(format!("The copy of {} isn't the same as the original, so something is wrong with that drive. OpenLTO keeps using the old folder.", from.display()))
    }
}

fn same(a: &Path, b: &Path) -> bool {
    a == b || matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_at_a_time() {
        let dir = std::env::temp_dir().join(format!("openlto-home-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let first = hold(&dir).unwrap();
        assert!(first.is_some());
        let e = hold(&dir).err().unwrap();
        assert!(e.contains(&this_computer()), "{e}");
        drop(first);
        assert!(hold(&dir).unwrap().is_some() && !dir.join(USER).exists());

        // What a newer version wrote stays as it is.
        fs::write(dir.join(MARK), r#"{"format":99,"version":"9.9"}"#).unwrap();
        assert!(mark(&dir).unwrap_err().contains("OpenLTO 9.9. Update"));
        fs::write(dir.join(MARK), r#"{"format":99,"version":"9.9","built":"Jan 2, 2030"}"#).unwrap();
        assert!(mark(&dir).unwrap_err().contains("OpenLTO 9.9 (built Jan 2, 2030). Update"));
        assert!(fs::read_to_string(dir.join(MARK)).unwrap().contains("99"));

        // Only OpenLTO's own files go.
        fs::write(dir.join("mine.txt"), "").unwrap();
        clear(&dir).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}
