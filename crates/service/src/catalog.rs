//! Every file on every tape, each one once, with all its copies. For the Files screen.
//!
//! This is a database made from the tapes' own lists of files in `books`. It holds nothing of its own, so if it's lost or
//! damaged, it's made again. It's brought up to date in the background, one tape at a time, whenever a list has changed.

use crate::previews::Wanted;
use crate::room::Room;
use crate::library::{names, Library, View};
use crate::{lock, say, Answer};
use openlto_engine::backup::{ORIGIN, TOP};
use openlto_engine::choose::{file_type, whole_folder};
use openlto_engine::history::{based_on, newest, Kept};
use openlto_engine::History;
use openlto_ltfs::{Dir, Entry, Index, Time};
use rusqlite::{params, params_from_iter, types::Value as Sql, Connection, OptionalExtension as _, Transaction};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{hash_map::Entry as Slot, BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A database with another number is made again. Any change to the tables changes it by itself. Raise the first number
/// when something else about what's in them changes.
const VERSION: i64 = {
    let (text, mut n, mut i) = (TABLES.as_bytes(), 2u32, 0);
    while i < text.len() {
        n = (n ^ text[i] as u32).wrapping_mul(16_777_619);
        i += 1;
    }
    // SQLite keeps 31 bits of it, and zero means a new database.
    (n >> 1 | 1) as i64
};
const MOST_SHOWN: u64 = 5000;

const TABLES: &str = "
CREATE TABLE tapes(id INTEGER PRIMARY KEY, serial TEXT UNIQUE, real INTEGER, stamp TEXT, volume TEXT DEFAULT '');
-- A backup on a tape. One with an empty path stands for everything on the tape that isn't in a backup.
CREATE TABLE runs(id INTEGER PRIMARY KEY, tape INTEGER, path TEXT, job TEXT, made INTEGER, changes_only INTEGER, mark INTEGER, UNIQUE(tape, path));
-- Where files were on disk. `path` is the whole path as a person writes it, `key` the same in lowercase.
CREATE TABLE folders(id INTEGER PRIMARY KEY, parent INTEGER, name TEXT, path TEXT, key TEXT, files INTEGER DEFAULT 0, bytes INTEGER DEFAULT 0, took INTEGER, newest INTEGER DEFAULT 0, tapes TEXT DEFAULT '[]', UNIQUE(parent, name));
-- Size and dates are those of the newest copy, and `took` is how much of its tape that one takes, as a guess. `spread` is how many tapes have a good copy of that version, `latest` whether a job's newest backup still has it.
CREATE TABLE files(id INTEGER PRIMARY KEY, folder INTEGER, name TEXT, key TEXT, type TEXT, size INTEGER DEFAULT 0, took INTEGER, modified INTEGER DEFAULT 0, made INTEGER DEFAULT 0, versions INTEGER DEFAULT 0, spread INTEGER DEFAULT 0, latest INTEGER DEFAULT 0, UNIQUE(folder, name));
-- `bad` ones didn't read back right.
CREATE TABLE copies(file INTEGER, run INTEGER, size INTEGER, took INTEGER, modified INTEGER, latest INTEGER, at TEXT, bad INTEGER DEFAULT 0, PRIMARY KEY(file, run)) WITHOUT ROWID;
CREATE INDEX copies_run ON copies(run);
-- Totals, as JSON, and what was known to be damaged.
CREATE TABLE facts(name TEXT PRIMARY KEY, value TEXT) WITHOUT ROWID;
";

/// What the Files screen wants to see.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Wish {
    /// Zero is the top, where the drives are.
    folder: i64,
    /// Every file below that folder, and not only those right in it. A search always looks at all of them.
    below: bool,
    text: String,
    /// Such as `.jpg`. Nothing means all.
    types: Vec<String>,
    /// A tape's serial number, "real" or "practice".
    tape: String,
    /// one-tape, versions or gone.
    show: String,
    /// name, size, took, modified or made.
    sort: String,
    down: bool,
    most: u64,
}

/// Checking or unchecking a box: one copy of a file, a file, or everything that fits a wish.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Check {
    on: bool,
    file: i64,
    run: i64,
    wish: Option<Wish>,
    /// The serial number of the tape in the drive, which is the first choice among copies that are the same.
    drive: String,
    /// Unchecks everything in these places instead, because the Restore screen has them now.
    places: Vec<Place>,
    /// What's picked on the Restore screen.
    basket: Vec<Place>,
}

/// A file or folder on a tape, as the Restore screen shows it: in a backup that only holds changes, with everything it had.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
pub struct Place {
    pub tape: String,
    pub path: String,
}

/// Places, and what they hold.
type Basket = (Vec<Place>, Arc<Vec<Under>>);
/// A backup, and the places in it by their paths there.
type Seen = (View, HashMap<String, Vec<usize>>);

/// A copy of a file that a place holds.
struct Under {
    file: i64,
    folder: i64,
    run: i64,
    /// Which of the places.
    place: usize,
    /// The place is that file, and not a folder around it.
    itself: bool,
}

/// What somebody picked to restore. It's kept here, because it can be every file there is.
#[derive(Default)]
struct Picks {
    files: HashMap<i64, Pick>,
    /// How many picked files there are in each folder, with everything below it.
    folders: HashMap<i64, i64>,
}

struct Pick {
    folder: i64,
    /// Whether some tape's newest backup still has the file.
    latest: bool,
    /// The backups it's taken from, and its size there. More than one if somebody wants several versions.
    copies: Vec<(i64, i64)>,
}

/// A good copy of a file on a real tape.
#[derive(Debug, Clone)]
pub struct OnTape {
    pub tape: String,
    /// The backup's folder on the tape.
    pub run: String,
    pub made: i64,
    pub size: i64,
    pub modified: i64,
}

/// A condition for files, in SQL.
struct Test {
    with: String,
    text: String,
    values: Vec<Sql>,
    /// It's a list of files from many folders, and not one folder.
    flat: bool,
}

pub struct Catalog {
    path: PathBuf,
    picks: Mutex<Picks>,
    /// What the places in the Restore screen's basket hold, as it was worked out the last time.
    basket: Mutex<Option<Basket>>,
    busy: AtomicBool,
    /// How often it was brought up to date since OpenLTO started.
    changes: AtomicU64,
    /// Why it couldn't be brought up to date the last time.
    trouble: Mutex<Option<String>>,
}

type Done<T = ()> = rusqlite::Result<T>;

/// A database with fewer pages than this, 4 MB, is small enough.
const WORTH_IT: i64 = 1000;

impl Catalog {
    pub fn new(folder: &Path) -> Catalog {
        Catalog { path: folder.join("catalog.db"), picks: Mutex::default(), basket: Mutex::default(), busy: AtomicBool::new(false), changes: AtomicU64::new(0), trouble: Mutex::default() }
    }

    fn open(&self) -> Done<Connection> {
        let ready = |path: &Path| -> Done<Option<Connection>> {
            let mut db = Connection::open(path)?;
            db.busy_timeout(Duration::from_secs(20))?;
            // Reading goes on while it's brought up to date. After a power cut, the last changes may be made again.
            db.execute_batch(crate::disk::journal(path))?;
            db.execute_batch("PRAGMA cache_size = -64000; PRAGMA temp_store = MEMORY;")?;
            let t = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            match t.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? {
                n if n == VERSION => {}
                0 => {
                    t.execute_batch(TABLES)?;
                    facts(&t)?;
                    // Numbers in the old one meant other files.
                    *lock(&self.picks) = Picks::default();
                    *lock(&self.basket) = None;
                    t.pragma_update(None, "user_version", VERSION)?;
                }
                _ => return Ok(None),
            }
            t.commit()?;
            Ok(Some(db))
        };
        match ready(&self.path) {
            Ok(Some(db)) => return Ok(db),
            Err(rusqlite::Error::SqliteFailure(e, _)) if !matches!(e.code, rusqlite::ErrorCode::DatabaseCorrupt | rusqlite::ErrorCode::NotADatabase) => return Err(rusqlite::Error::SqliteFailure(e, None)),
            _ => {}
        }
        // From another version, or damaged. Everything in it comes from the lists of files.
        for end in ["", "-wal", "-shm"] {
            let mut p = self.path.clone().into_os_string();
            p.push(end);
            let _ = std::fs::remove_file(p);
        }
        ready(&self.path)?.ok_or(rusqlite::Error::InvalidQuery)
    }

    pub fn busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }

    /// Another number means that there may be other files in it now.
    pub fn changes(&self) -> u64 {
        self.changes.load(Ordering::SeqCst)
    }

    /// Brings it up to date in the background, if some tape's list of files has changed.
    pub fn refresh(self: &Arc<Self>, library: &Arc<Library>) {
        if self.busy.swap(true, Ordering::SeqCst) {
            return;
        }
        let stale = || -> Done<bool> {
            let db = self.open()?;
            let known: HashSet<(String, String, bool)> = db.prepare("SELECT serial, stamp, real FROM tapes")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect::<Done<_>>()?;
            let now: HashSet<_> = library.stamps().into_iter().collect();
            let damaged: Option<String> = db.query_row("SELECT value FROM facts WHERE name = 'damaged'", [], |r| r.get(0)).optional()?;
            Ok(known != now || damaged.unwrap_or_default() != signs(&library.damaged()))
        };
        match stale() {
            Ok(true) => {}
            other => {
                *lock(&self.trouble) = other.err().map(say);
                return self.busy.store(false, Ordering::SeqCst);
            }
        }
        let (me, library) = (self.clone(), library.clone());
        std::thread::spawn(move || {
            let work = std::panic::AssertUnwindSafe(|| me.update(&library));
            let result = std::panic::catch_unwind(work).unwrap_or(Err(rusqlite::Error::InvalidQuery));
            *lock(&me.trouble) = result.err().map(say);
            me.changes.fetch_add(1, Ordering::SeqCst);
            me.busy.store(false, Ordering::SeqCst);
        });
    }

    fn update(&self, library: &Library) -> Done {
        let mut db = self.open()?;
        let now = library.stamps();
        let t = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        t.execute_batch("CREATE TEMP TABLE IF NOT EXISTS touched(file INTEGER PRIMARY KEY); DELETE FROM touched; CREATE TEMP TABLE IF NOT EXISTS holds(file INTEGER, run INTEGER, PRIMARY KEY(file, run)) WITHOUT ROWID;")?;
        let known: Vec<(i64, String, String, bool)> = t.prepare("SELECT id, serial, stamp, real FROM tapes")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Done<_>>()?;
        for (id, serial, ..) in &known {
            if !now.iter().any(|(s, ..)| s == serial) {
                let runs: Vec<i64> = t.prepare("SELECT id FROM runs WHERE tape = ?")?.query_map([id], |r| r.get(0))?.collect::<Done<_>>()?;
                runs.iter().try_for_each(|r| forget(&t, *r))?;
                t.execute("DELETE FROM tapes WHERE id = ?", [id])?;
            }
        }
        for (serial, stamp, real) in &now {
            if known.iter().any(|(_, s, m, r)| (s, m, r) == (serial, stamp, real)) {
                continue;
            }
            t.execute("INSERT INTO tapes(serial, real, stamp) VALUES(?1, ?2, ?3) ON CONFLICT(serial) DO UPDATE SET real = ?2, stamp = ?3", params![serial, real, stamp])?;
            let tape = t.query_row("SELECT id FROM tapes WHERE serial = ?", [serial], |r| r.get(0))?;
            // Never from the tape itself: nobody expects a tape to wind because they opened a list. If this one can't be
            // read, it's skipped until there's another.
            let Some(book) = library.kept_book(serial) else { continue };
            t.execute("UPDATE tapes SET volume = ? WHERE id = ?", params![book.uuid, tape])?;
            Writer { t: &t, tape, room: library.room(serial, &book) }.tape(&book)?;
        }
        let damaged = library.damaged();
        t.execute_batch("INSERT OR IGNORE INTO touched SELECT file FROM copies WHERE bad; UPDATE copies SET bad = 0 WHERE bad;")?;
        for (volume, path) in &damaged {
            // In a backup, the first three folders are the backup's own.
            let cut = if path.starts_with(&format!("{TOP}/")) { path.match_indices('/').nth(2).map(|m| m.0) } else { None };
            let (run, at) = cut.map_or(("", path.as_str()), |i| (&path[..i], &path[i + 1..]));
            let which = "at = ?3 AND run IN (SELECT r.id FROM runs r JOIN tapes t ON t.id = r.tape WHERE t.volume = ?1 AND r.path = ?2)";
            t.execute(&format!("INSERT OR IGNORE INTO touched SELECT file FROM copies WHERE {which}"), params![volume, run, at])?;
            t.execute(&format!("UPDATE copies SET bad = 1 WHERE {which}"), params![volume, run, at])?;
        }
        t.execute("INSERT OR REPLACE INTO facts VALUES('damaged', ?)", [signs(&damaged)])?;
        add_up(&t)?;
        t.commit()?;
        // It works without that, too. Somebody may be reading right now.
        let _ = tighten(&db);
        *lock(&self.basket) = None;
        // What's gone from the tapes can't be picked anymore.
        let mut picks = lock(&self.picks);
        if !picks.files.is_empty() {
            let mut there = db.prepare("SELECT 1 FROM copies WHERE file = ? AND run = ?")?;
            let mut latest = db.prepare("SELECT latest FROM files WHERE id = ?")?;
            for (file, p) in &mut picks.files {
                p.latest = latest.query_row([file], |r| r.get(0)).optional()?.unwrap_or(false);
                p.copies.retain(|(run, _)| there.exists(params![file, run]).unwrap_or(false));
            }
            picks.count(&db)?;
        }
        Ok(())
    }

    /// The main folders on a tape, with how much is in them, the largest first: two levels below the drive or share.
    pub fn tape_folders(&self, serial: &str) -> Answer {
        let look = || -> Done<Vec<(String, i64, i64)>> {
            let db = self.open()?;
            // A file counts once, with the size of its newest version on this tape.
            let mut find = db.prepare(
                "SELECT d.path, count(*), sum(x.size) FROM (SELECT c.file, c.size, max(r.made) FROM copies c JOIN runs r ON r.id = c.run JOIN tapes t ON t.id = r.tape WHERE t.serial = ? GROUP BY c.file) x
                 JOIN files f ON f.id = x.file JOIN folders d ON d.id = f.folder GROUP BY d.id",
            )?;
            let all = find.query_map([serial], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?.collect();
            all
        };
        let mut sums: BTreeMap<String, (i64, i64)> = BTreeMap::new();
        for (path, files, bytes) in look().map_err(say)? {
            let s = sums.entry(main_folder(&path)).or_default();
            *s = (s.0 + files, s.1 + bytes);
        }
        let mut all: Vec<_> = sums.into_iter().collect();
        all.sort_by_key(|(_, (_, bytes))| std::cmp::Reverse(*bytes));
        Ok(json!(all.into_iter().map(|(path, (files, bytes))| json!({ "path": path, "files": files, "bytes": bytes })).collect::<Vec<_>>()))
    }

    /// Every good copy on a real tape of each file in a folder on this computer, by its path the way `safe::fold` writes it.
    pub fn below(&self, folder: &str) -> Answer<HashMap<String, Vec<OnTape>>> {
        let slash = if folder.contains('\\') { '\\' } else { '/' };
        let whole = folder.trim_end_matches(slash).to_lowercase();
        let inner = format!("{whole}{slash}");
        let look = || -> Done<HashMap<String, Vec<OnTape>>> {
            let db = self.open()?;
            let mut find = db.prepare(
                "SELECT d.path, f.name, t.serial, r.path, r.made, c.size, c.modified FROM folders d JOIN files f ON f.folder = d.id JOIN copies c ON c.file = f.id JOIN runs r ON r.id = c.run JOIN tapes t ON t.id = r.tape
                 WHERE (d.key = ?1 OR substr(d.key, 1, ?3) = ?2) AND t.real AND NOT c.bad",
            )?;
            let mut all: HashMap<String, Vec<OnTape>> = HashMap::new();
            for r in find.query_map(params![whole, inner, inner.chars().count() as i64], |r| {
                let path = inside(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?);
                Ok((path, OnTape { tape: r.get(2)?, run: r.get(3)?, made: r.get::<_, i64>(4)? / 1000, size: r.get(5)?, modified: r.get(6)? }))
            })? {
                let (path, copy) = r?;
                all.entry(crate::safe::fold(&path)).or_default().push(copy);
            }
            Ok(all)
        };
        look().map_err(say)
    }

    /// Goes through every file of these types, the newest first, as long as `each` says so.
    pub fn pictures(&self, types: &[&str], each: &mut dyn FnMut(Wanted) -> bool) -> Answer<()> {
        let look = || -> Done<Vec<Wanted>> {
            let db = self.open()?;
            let mut find = db.prepare(&format!("SELECT d.path, f.name, f.size, f.modified FROM files f JOIN folders d ON d.id = f.folder WHERE f.type IN ({}) ORDER BY f.made DESC, f.id", vec!["?"; types.len()].join(",")))?;
            let all = find.query_map(params_from_iter(types), |r| Ok(Wanted { path: inside(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?), size: r.get(2)?, modified: r.get(3)? }))?.collect();
            all
        };
        // Not while reading, since `each` can take hours.
        for w in look().map_err(say)? {
            if !each(w) {
                break;
            }
        }
        Ok(())
    }

    /// Photos and videos on one tape. It waits until the list of files is up to date.
    pub fn for_previews(&self, serial: &str) -> HashMap<String, Wanted> {
        let until = Instant::now() + Duration::from_secs(120);
        while self.busy() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        self.on_one_tape(serial, crate::previews::TYPES).unwrap_or_default()
    }

    /// Files of these kinds on one tape, by their paths there. Only the newest versions, since only those are shown.
    pub fn on_one_tape(&self, serial: &str, types: &[&str]) -> Answer<HashMap<String, Wanted>> {
        let look = || -> Done<HashMap<String, Wanted>> {
            let db = self.open()?;
            let mut find = db.prepare(&format!("SELECT r.path, c.at, d.path, f.name, f.size, f.modified FROM tapes t JOIN runs r ON r.tape = t.id JOIN copies c ON c.run = r.id JOIN files f ON f.id = c.file JOIN folders d ON d.id = f.folder WHERE t.serial = ? AND c.size = f.size AND c.modified = f.modified AND f.type IN ({})", vec!["?"; types.len()].join(",")))?;
            let all = find
                .query_map(params_from_iter([serial].iter().chain(types)), |r| {
                    let at = on_the_tape(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?);
                    Ok((at, Wanted { path: inside(&r.get::<_, String>(2)?, &r.get::<_, String>(3)?), size: r.get(4)?, modified: r.get(5)? }))
                })?
                .collect();
            all
        };
        look().map_err(say)
    }

    /// Files by their numbers.
    pub fn wanted(&self, ids: &[i64]) -> Answer<Vec<(i64, Wanted)>> {
        let look = || -> Done<Vec<(i64, Wanted)>> {
            let db = self.open()?;
            let mut find = db.prepare("SELECT d.path, f.name, f.size, f.modified FROM files f JOIN folders d ON d.id = f.folder WHERE f.id = ?")?;
            let mut all = vec![];
            for id in ids {
                all.extend(find.query_row([id], |r| Ok((*id, Wanted { path: inside(&r.get::<_, String>(0)?, &r.get::<_, String>(1)?), size: r.get(2)?, modified: r.get(3)? }))).optional()?);
            }
            Ok(all)
        };
        look().map_err(say)
    }

    /// How many files there are, and how many of them aren't on two tapes.
    pub fn safety(&self) -> Answer {
        let look = || -> Done<Option<String>> { self.open()?.query_row("SELECT value FROM facts WHERE name = 'all'", [], |r| r.get(0)).optional() };
        let mut all: Value = look().map_err(say)?.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
        all["busy"] = json!(self.busy());
        Ok(all)
    }

    /// Files and folders, as the screen shows them.
    pub fn files(&self, wish: &Wish, basket: &[Place], library: &Library) -> Answer {
        if let Some(t) = lock(&self.trouble).as_ref() {
            return Err(format!("OpenLTO couldn't update its list of files: {t}"));
        }
        self.look(wish, basket, library).map_err(|e| format!("OpenLTO couldn't read its list of files: {}", say(e)))
    }

    fn look(&self, wish: &Wish, basket: &[Place], library: &Library) -> Done<Value> {
        // From before looking. An update that ends in the meantime isn't in this answer, so the screen has to ask again.
        let busy = self.busy();
        let db = self.open()?;
        let held = self.basket_holds(&db, basket, library)?;
        // All of it from one moment. Otherwise the folders could be from before an update, and the totals from after it.
        let db = db.unchecked_transaction()?;
        let mut crumbs = vec![];
        let mut at = wish.folder;
        while let Some((parent, name)) = db.query_row("SELECT parent, name FROM folders WHERE id = ?", [at], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).optional()? {
            crumbs.insert(0, json!({ "id": at, "name": name }));
            at = parent;
        }
        // The folder may be gone since it was opened.
        let folder = if crumbs.is_empty() { 0 } else { wish.folder };
        let Test { with, text: test, values, flat } = test(wish, folder);
        let (count, bytes, took): (i64, i64, Option<i64>) = db.query_row(&format!("{with}SELECT count(*), coalesce(sum(f.size), 0), {TOOK} FROM files f WHERE {test}"), params_from_iter(&values), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let way = if wish.down { "DESC" } else { "ASC" };
        let most = if wish.most == 0 { 200 } else { wish.most.min(MOST_SHOWN) };
        let mut tapes = db.prepare("SELECT DISTINCT t.serial FROM copies c JOIN runs r ON r.id = c.run JOIN tapes t ON t.id = r.tape WHERE c.file = ? ORDER BY t.real DESC, r.made DESC")?;
        let mut find = db.prepare(&format!("{with}SELECT f.id, f.name, f.size, f.modified, f.made, f.latest, d.path, f.took FROM files f JOIN folders d ON d.id = f.folder WHERE {test} ORDER BY {} LIMIT {most}", order(wish)))?;
        let mut files: Vec<Value> = find.query_map(params_from_iter(&values), |r| Ok(json!({ "id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "size": r.get::<_, i64>(2)?, "modified": r.get::<_, i64>(3)?, "made": r.get::<_, i64>(4)? / 1000, "latest": r.get::<_, bool>(5)?, "folder": r.get::<_, String>(6)?, "took": r.get::<_, Option<i64>>(7)? })))?.collect::<Done<_>>()?;
        let picks = lock(&self.picks);
        // What's picked on the Restore screen counts too. Files in a folder that's picked there can't be unchecked here.
        let of = |some: &mut dyn Iterator<Item = &Under>| -> Done<Picks> {
            let mut p = Picks { files: some.map(|u| (u.file, Pick { folder: u.folder, latest: true, copies: vec![(u.run, 0)] })).collect(), ..Picks::default() };
            p.count(&db)?;
            Ok(p)
        };
        let there = of(&mut held.iter().filter(|u| !picks.files.contains_key(&u.file)))?;
        let fixed = of(&mut held.iter().filter(|u| !u.itself))?;
        // How many of the files in the list are picked, also of those that aren't shown.
        let many = |all: &[&Picks]| -> Done<i64> {
            Ok(if all.iter().all(|p| p.files.is_empty()) {
                0
            } else if flat {
                let mut ids = db.prepare(&format!("{with}SELECT f.id FROM files f WHERE {test}"))?;
                let ids = ids.query_map(params_from_iter(&values), |r| r.get::<_, i64>(0))?;
                ids.filter(|id| id.as_ref().is_ok_and(|id| all.iter().any(|p| p.files.contains_key(id)))).count() as i64
            } else if folder == 0 {
                all.iter().map(|p| p.files.len() as i64).sum()
            } else {
                all.iter().filter_map(|p| p.folders.get(&folder)).sum()
            })
        };
        let (picked, stuck) = (many(&[&picks, &there])?, many(&[&fixed])?);
        for f in &mut files {
            let is_in = |p: &Picks| f["id"].as_i64().is_some_and(|id| p.files.contains_key(&id));
            let (on, held) = (is_in(&picks) || is_in(&there), is_in(&fixed));
            (f["picked"], f["held"]) = (json!(on), json!(held));
            f["tapes"] = json!(tapes.query_map([f["id"].as_i64()], |r| r.get::<_, String>(0))?.collect::<Done<Vec<_>>>()?);
        }
        let row = |r: &rusqlite::Row<'_>| Ok(json!({ "id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?, "files": r.get::<_, i64>(2)?, "bytes": r.get::<_, i64>(3)?, "made": r.get::<_, i64>(4)? / 1000, "tapes": serde_json::from_str::<Value>(&r.get::<_, String>(5)?).unwrap_or_default(), "path": r.get::<_, String>(6)?, "took": r.get::<_, Option<i64>>(7)? }));
        const FOLDER: &str = "SELECT id, name, files, bytes, newest, tapes, path, took FROM folders";
        let mut folders: Vec<Value> = if flat {
            vec![]
        } else {
            let order = match wish.sort.as_str() {
                "size" => "bytes",
                "took" => "took",
                "made" => "newest",
                _ => "key",
            };
            db.prepare(&format!("{FOLDER} WHERE parent = ? ORDER BY {order} {way}, key LIMIT {MOST_SHOWN}"))?.query_map([folder], row)?.collect::<Done<_>>()?
        };
        for d in &mut folders {
            let among = |p: &Picks| d["id"].as_i64().and_then(|id| p.folders.get(&id)).copied().unwrap_or(0);
            let (on, held) = (among(&picks) + among(&there), among(&fixed));
            (d["picked"], d["held"]) = (json!(on), json!(held > 0 && json!(held) == d["files"]));
        }
        drop(picks);
        let here = db.query_row(&format!("{FOLDER} WHERE id = ?"), [folder], row).optional()?;
        let fact = |name: &str| -> Done<Value> {
            let text: Option<String> = db.query_row("SELECT value FROM facts WHERE name = ?", [name], |r| r.get(0)).optional()?;
            Ok(text.and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default())
        };
        let (types, all) = (fact("types")?, fact("all")?);
        let tapes = library.tape_names();
        let read: HashSet<String> = db.prepare("SELECT serial FROM tapes WHERE volume <> ''")?.query_map([], |r| r.get(0))?.collect::<Done<_>>()?;
        let unread: Vec<&String> = tapes.iter().filter(|(serial, _)| !read.contains(*serial)).map(|(_, name)| name).collect();
        Ok(json!({ "unread": unread, "busy": busy, "flat": flat, "crumbs": crumbs, "here": here, "folders": folders, "files": files, "count": count, "bytes": bytes, "took": took, "picked": picked, "held": stuck > 0 && stuck == count, "basket": self.basket(&db, &tapes)?, "types": types, "all": all, "tapes": tapes }))
    }

    /// Checks or unchecks files, and says what's picked then.
    pub fn check(&self, c: &Check, library: &Library) -> Answer {
        let damaged = library.damaged();
        let work = || -> Done<Value> {
            let db = self.open()?;
            if !c.places.is_empty() {
                let gone: HashSet<(i64, i64)> = self.under(&db, library, &c.places, true)?.into_iter().map(|u| (u.file, u.run)).collect();
                let mut picks = lock(&self.picks);
                for (file, run) in gone {
                    if let Some(p) = picks.files.get_mut(&file) {
                        p.copies.retain(|(r, _)| *r != run);
                    }
                }
                picks.count(&db)?;
                drop(picks);
                return self.basket(&db, &library.tape_names());
            }
            let held = self.basket_holds(&db, &c.basket, library)?;
            // The places in the basket that have nothing left when this is unchecked.
            let mut dropped = vec![];
            let mut drop_all = |off: &dyn Fn(&Under) -> bool| {
                let kept: HashSet<usize> = held.iter().filter(|u| !off(u)).map(|u| u.place).collect();
                dropped = held.iter().map(|u| u.place).filter(|p| !kept.contains(p)).collect::<BTreeSet<_>>().into_iter().collect();
            };
            let mut picks = lock(&self.picks);
            // Which copies there are to choose from, the newest first.
            let (mut with, mut test, mut values) = (String::new(), "f.id = ?".to_string(), vec![Sql::from(c.file)]);
            if let Some(w) = c.wish.as_ref().filter(|_| c.file == 0) {
                Test { with, text: test, values, .. } = self::test(w, w.folder);
            }
            if !c.on {
                if c.run != 0 {
                    if let Some(p) = picks.files.get_mut(&c.file) {
                        p.copies.retain(|(run, _)| *run != c.run);
                    }
                    drop_all(&|u| (u.file, u.run) == (c.file, c.run));
                } else {
                    let ids: HashSet<i64> = db.prepare(&format!("{with}SELECT f.id FROM files f WHERE {test}"))?.query_map(params_from_iter(&values), |r| r.get(0))?.collect::<Done<_>>()?;
                    ids.iter().for_each(|id| drop(picks.files.remove(id)));
                    drop_all(&|u| ids.contains(&u.file));
                }
            } else {
                if c.run != 0 {
                    test += " AND c.run = ?";
                    values.push(c.run.into());
                } else if let Some((tape, serial)) = c.wish.as_ref().and_then(on_tape) {
                    test += &format!(" AND {tape}");
                    values.extend(serial.map(Sql::from));
                }
                struct Copy {
                    file: i64,
                    folder: i64,
                    run: i64,
                    size: i64,
                    modified: i64,
                    latest: bool,
                    here: bool,
                    bad: bool,
                }
                let mut find = db.prepare(&format!(
                    "{with}SELECT c.file, f.folder, c.run, c.size, c.modified, t.serial, t.volume, r.path, c.at, f.latest FROM files f JOIN copies c ON c.file = f.id JOIN runs r ON r.id = c.run JOIN tapes t ON t.id = r.tape WHERE {test} ORDER BY c.file, r.made DESC, r.id DESC"
                ))?;
                let copies = find.query_map(params_from_iter(&values), |r| {
                    let bad = !damaged.is_empty() && damaged.contains(&(r.get(6)?, on_the_tape(&r.get::<_, String>(7)?, &r.get::<_, String>(8)?)));
                    Ok(Copy { file: r.get(0)?, folder: r.get(1)?, run: r.get(2)?, size: r.get(3)?, modified: r.get(4)?, latest: r.get(9)?, here: r.get_ref(5)?.as_str().is_ok_and(|s| s == c.drive), bad })
                })?;
                // What's picked on the Restore screen comes anyway.
                let there: HashSet<i64> = held.iter().filter(|u| c.run == 0 || c.run == u.run).map(|u| u.file).collect();
                let mut choose = |of: &mut Vec<Copy>| {
                    if let Some(first) = of.iter().find(|c| !c.bad).or(of.first()).filter(|c| !there.contains(&c.file)) {
                        let best = of.iter().find(|c| c.here && !c.bad && (c.size, c.modified) == (first.size, first.modified)).unwrap_or(first);
                        let p = picks.files.entry(best.file).or_insert_with(|| Pick { folder: best.folder, latest: best.latest, copies: vec![] });
                        // Somebody who picked an older version before wants that one.
                        if p.copies.is_empty() || c.run != 0 && !p.copies.iter().any(|(run, _)| *run == best.run) {
                            p.copies.push((best.run, best.size));
                        }
                    }
                    of.clear();
                };
                let mut same: Vec<Copy> = vec![];
                for copy in copies {
                    let copy = copy?;
                    if same.first().is_some_and(|s| s.file != copy.file) {
                        choose(&mut same);
                    }
                    same.push(copy);
                }
                choose(&mut same);
            }
            picks.count(&db)?;
            drop(picks);
            let mut now = self.basket(&db, &library.tape_names())?;
            now["dropped"] = json!(dropped);
            Ok(now)
        };
        work().map_err(say)
    }

    /// How many of the files that were picked on the Files screen each of these places holds.
    pub fn picked_in(&self, places: &[Place], library: &Library) -> Answer {
        let count = || -> Done<Vec<u64>> {
            let mut all = vec![0; places.len()];
            self.under(&self.open()?, library, places, true)?.iter().for_each(|u| all[u.place] += 1);
            Ok(all)
        };
        count().map(|n| json!(n)).map_err(say)
    }

    fn basket_holds(&self, db: &Connection, basket: &[Place], library: &Library) -> Done<Arc<Vec<Under>>> {
        if basket.is_empty() {
            return Ok(Arc::default());
        }
        if let Some((_, all)) = lock(&self.basket).as_ref().filter(|(of, _)| of == basket) {
            return Ok(all.clone());
        }
        let all = Arc::new(self.under(db, library, basket, false)?);
        if !self.busy() {
            *lock(&self.basket) = Some((basket.to_vec(), all.clone()));
        }
        Ok(all)
    }

    /// The copies of files in these places, or only those that were picked on the Files screen.
    fn under(&self, db: &Connection, library: &Library, places: &[Place], only_picked: bool) -> Done<Vec<Under>> {
        let mut picked: HashMap<i64, HashSet<i64>> = HashMap::new();
        if only_picked {
            for (file, p) in &lock(&self.picks).files {
                p.copies.iter().for_each(|(run, _)| picked.entry(*run).or_default().extend([*file]));
            }
            if picked.is_empty() {
                return Ok(vec![]);
            }
        }
        // Several places are mostly in the same backup.
        let mut views: HashMap<(&str, String), Seen> = HashMap::new();
        for (i, p) in places.iter().enumerate() {
            // A tape that was removed in the meantime has nothing.
            let Ok((top, inside)) = library.split(&p.tape, &p.path) else { continue };
            let view = match views.entry((&p.tape, top)) {
                Slot::Occupied(o) => o.into_mut(),
                Slot::Vacant(v) => {
                    let Ok(view) = library.view(&p.tape, &v.key().1) else { continue };
                    v.insert((view, HashMap::new()))
                }
            };
            view.1.entry(inside).or_default().push(i);
        }
        let mut find = db.prepare("SELECT r.id FROM runs r JOIN tapes t ON t.id = r.tape WHERE t.volume = ? AND r.path = ?")?;
        let mut whole = db.prepare("SELECT c.file, c.at, f.folder FROM copies c JOIN files f ON f.id = c.file WHERE c.run = ?")?;
        let mut one = db.prepare("SELECT c.file, c.at, f.folder FROM copies c JOIN files f ON f.id = c.file WHERE c.run = ?1 AND c.file = ?2")?;
        let mut all = vec![];
        for (view, wanted) in views.values() {
            for (n, (volume, path)) in view.runs.iter().enumerate() {
                let Some(run) = find.query_row([volume, path], |r| r.get::<_, i64>(0)).optional()? else { continue };
                let mut look = |r: &rusqlite::Row<'_>| -> Done {
                    let (file, at, folder): (i64, String, i64) = (r.get(0)?, r.get(1)?, r.get(2)?);
                    let mut found: Vec<(usize, bool)> = wanted.get(&at).into_iter().flatten().map(|p| (*p, true)).collect();
                    let above = at.match_indices('/').map(|(i, _)| &at[..i]).chain([""]);
                    found.extend(above.filter_map(|a| wanted.get(a)).flatten().map(|p| (*p, false)));
                    // A later backup may have a newer version, or the file may be gone there.
                    if !found.is_empty() && view.shows(n, &at) {
                        all.extend(found.into_iter().map(|(place, itself)| Under { file, folder, run, place, itself }));
                    }
                    Ok(())
                };
                if only_picked {
                    for file in picked.get(&run).into_iter().flatten() {
                        let mut rows = one.query([run, *file])?;
                        while let Some(r) = rows.next()? {
                            look(r)?;
                        }
                    }
                } else {
                    let mut rows = whole.query([run])?;
                    while let Some(r) = rows.next()? {
                        look(r)?;
                    }
                }
            }
        }
        Ok(all)
    }

    /// What's picked: how much, from which tapes, and each file as long as there aren't too many.
    fn basket(&self, db: &Connection, names: &HashMap<String, String>) -> Done<Value> {
        const LISTED: usize = 100;
        let picks = lock(&self.picks);
        let copies = || picks.files.iter().flat_map(|(file, p)| p.copies.iter().map(|c| (*file, *c)));
        let (files, bytes) = copies().fold((0, 0), |(n, b), (_, (_, size))| (n + 1, b + size));
        let runs: HashSet<i64> = copies().map(|(_, (run, _))| run).collect();
        let mut tapes = BTreeSet::new();
        for run in runs {
            tapes.extend(db.query_row("SELECT t.serial FROM runs r JOIN tapes t ON t.id = r.tape WHERE r.id = ?", [run], |r| r.get::<_, String>(0)).optional()?);
        }
        let mut list = vec![];
        if files <= LISTED {
            let mut find = db.prepare("SELECT f.name, d.path FROM files f JOIN folders d ON d.id = f.folder WHERE f.id = ?")?;
            for (file, (run, size)) in copies() {
                list.extend(find.query_row([file], |r| Ok(json!({ "file": file, "run": run, "size": size, "name": r.get::<_, String>(0)?, "folder": r.get::<_, String>(1)? }))).optional()?);
            }
            list.sort_by_cached_key(|f| (f["folder"].to_string().to_lowercase(), f["name"].to_string().to_lowercase()));
        }
        let gone = picks.files.values().filter(|p| !p.latest).count();
        Ok(json!({ "files": files, "bytes": bytes, "gone": gone, "tapes": tapes, "tape_names": tapes.iter().map(|t| names.get(t)).collect::<Vec<_>>(), "list": list }))
    }

    pub fn picked(&self, library: &Library) -> Answer {
        self.open().and_then(|db| self.basket(&db, &library.tape_names())).map_err(say)
    }

    pub fn unpick(&self) {
        *lock(&self.picks) = Picks::default();
    }

    /// The copies that were picked: the tape's volume, and the path on it.
    pub fn picked_copies(&self) -> Answer<Vec<(String, String)>> {
        let look = || -> Done<Vec<(String, String)>> {
            let db = self.open()?;
            let picks = lock(&self.picks);
            let mut find = db.prepare("SELECT t.volume, r.path, c.at FROM copies c JOIN runs r ON r.id = c.run JOIN tapes t ON t.id = r.tape WHERE c.file = ? AND c.run = ?")?;
            let mut all = vec![];
            for (file, p) in &picks.files {
                for (run, _) in &p.copies {
                    all.extend(find.query_row(params![file, run], |r| Ok((r.get(0)?, on_the_tape(&r.get::<_, String>(1)?, &r.get::<_, String>(2)?)))).optional()?);
                }
            }
            all.sort();
            Ok(all)
        };
        look().map_err(say)
    }

    /// Goes through every file that fits a wish, for saving them as a spreadsheet.
    pub fn each(&self, wish: &Wish, row: &mut dyn FnMut(Listed) -> Answer<()>) -> Answer<()> {
        let db = self.open().map_err(say)?;
        let Test { with, text, values, .. } = test(wish, wish.folder);
        let mut find = db.prepare(&format!("{with}SELECT f.id, f.name, d.path, f.type, f.size, f.modified, f.made, f.versions, f.latest, f.took FROM files f JOIN folders d ON d.id = f.folder WHERE {text} ORDER BY {}", if matches!(wish.sort.as_str(), "" | "name") { format!("d.path COLLATE NOCASE {0}, f.key {0}, f.id", if wish.down { "DESC" } else { "ASC" }) } else { order(wish) })).map_err(say)?;
        let mut tapes = db.prepare("SELECT DISTINCT t.serial FROM copies c JOIN runs r ON r.id = c.run JOIN tapes t ON t.id = r.tape WHERE c.file = ? ORDER BY t.real DESC, r.made DESC").map_err(say)?;
        let mut rows = find.query(params_from_iter(&values)).map_err(say)?;
        while let Some(r) = rows.next().map_err(say)? {
            let mut one = || -> Done<Listed> {
                Ok(Listed {
                    name: r.get(1)?,
                    folder: r.get(2)?,
                    kind: r.get(3)?,
                    size: r.get(4)?,
                    took: r.get(9)?,
                    modified: r.get(5)?,
                    made: r.get::<_, i64>(6)? / 1000,
                    versions: r.get(7)?,
                    latest: r.get(8)?,
                    tapes: tapes.query_map([r.get::<_, i64>(0)?], |r| r.get(0))?.collect::<Done<_>>()?,
                })
            };
            row(one().map_err(say)?)?;
        }
        Ok(())
    }

    /// One file, with everything that's known about each copy. The newest comes first.
    pub fn file(&self, id: i64, basket: &[Place], library: &Library) -> Answer {
        let damaged = library.damaged();
        let names: HashMap<String, String> = library.tape_names();
        let picked: Vec<i64> = lock(&self.picks).files.get(&id).map(|p| p.copies.iter().map(|c| c.0).collect()).unwrap_or_default();
        let look = || -> Done<Option<Value>> {
            let db = self.open()?;
            let all = self.basket_holds(&db, basket, library)?;
            let held: HashMap<i64, bool> = all.iter().filter(|u| u.file == id).fold(HashMap::new(), |mut m, u| {
                *m.entry(u.run).or_default() |= !u.itself;
                m
            });
            let found = db.query_row("SELECT f.name, d.path, f.type, f.spread, f.latest, d.id FROM files f JOIN folders d ON d.id = f.folder WHERE f.id = ?", [id], |r| {
                Ok(json!({ "id": id, "name": r.get::<_, String>(0)?, "folder": r.get::<_, String>(1)?, "type": r.get::<_, String>(2)?, "spread": r.get::<_, i64>(3)?, "latest": r.get::<_, bool>(4)?, "folder_id": r.get::<_, i64>(5)? }))
            });
            let Some(mut file) = found.optional()? else { return Ok(None) };
            let mut copies = db.prepare("SELECT t.serial, t.real, r.path, r.job, r.made, c.size, c.modified, c.latest, c.at, t.volume, r.id, c.took FROM copies c JOIN runs r ON r.id = c.run JOIN tapes t ON t.id = r.tape WHERE c.file = ? ORDER BY r.made DESC, r.id DESC")?;
            let copies: Vec<Value> = copies
                .query_map([id], |r| {
                    let (serial, run, at): (String, String, String) = (r.get(0)?, r.get(2)?, r.get(8)?);
                    let path = on_the_tape(&run, &at);
                    let id: i64 = r.get(10)?;
                    let bad = damaged.contains(&(r.get(9)?, path.clone()));
                    Ok(json!({ "tape_name": names.get(&serial), "tape": serial, "real": r.get::<_, bool>(1)?, "job": r.get::<_, String>(3)?, "made": r.get::<_, i64>(4)? / 1000, "size": r.get::<_, i64>(5)?, "took": r.get::<_, Option<i64>>(11)?, "modified": r.get::<_, i64>(6)?, "latest": r.get::<_, bool>(7)?, "path": path, "damaged": bad, "run": id, "picked": picked.contains(&id) || held.contains_key(&id), "held": held.get(&id).is_some_and(|h| *h) }))
                })?
                .collect::<Done<_>>()?;
            file["copies"] = json!(copies);
            Ok(Some(file))
        };
        look().map_err(say)?.ok_or_else(|| "That file isn't on your tapes anymore.".into())
    }

    /// Where a folder is in the newest backup that has it, for looking at it on the Restore screen.
    pub fn newest_place(&self, folder: i64) -> Answer {
        let look = || -> Done<Option<Value>> {
            let db = self.open()?;
            // How deep the folder is says how much of a file's path on the tape belongs to it.
            let mut depth = 0;
            let mut at = folder;
            while let Some(parent) = db.query_row("SELECT parent FROM folders WHERE id = ?", [at], |r| r.get::<_, i64>(0)).optional()? {
                (at, depth) = (parent, depth + 1);
            }
            let found = db.query_row(
                "WITH RECURSIVE under(id) AS (SELECT ? UNION ALL SELECT folders.id FROM folders JOIN under ON folders.parent = under.id)
                 , held AS (SELECT c.run, max(c.latest) latest, c.at FROM files f JOIN copies c ON c.file = f.id WHERE f.folder IN (SELECT id FROM under) GROUP BY c.run)
                 -- A backup that only holds changes has the unchanged files too, so what counts is the job's newest one.
                 , seen AS (SELECT r.tape, h.at, h.latest, CASE WHEN h.latest THEN (SELECT n.id FROM runs n WHERE n.tape = r.tape AND n.job = r.job ORDER BY n.made DESC, n.id DESC LIMIT 1) ELSE r.id END run FROM held h JOIN runs r ON r.id = h.run)
                 SELECT t.serial, r.path, s.at FROM seen s JOIN runs r ON r.id = s.run JOIN tapes t ON t.id = s.tape ORDER BY s.latest DESC, r.made DESC, r.id DESC LIMIT 1",
                [folder],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
            );
            Ok(found.optional()?.map(|(tape, run, at)| {
                // What isn't in a backup is under a folder that's only on the screen.
                let depth = if run.is_empty() { usize::saturating_sub(depth, 1) } else { depth };
                let path: Vec<&str> = names(&run).into_iter().chain(at.split('/').take(depth)).collect();
                json!({ "tape": tape, "path": path.join("/") })
            }))
        };
        look().map_err(say)?.ok_or_else(|| "That folder isn't on your tapes anymore.".into())
    }
}

/// A file, as it goes in a spreadsheet.
pub struct Listed {
    pub name: String,
    pub folder: String,
    pub kind: String,
    pub size: i64,
    pub took: Option<i64>,
    pub modified: i64,
    pub made: i64,
    pub versions: i64,
    pub latest: bool,
    pub tapes: Vec<String>,
}

fn on_the_tape(run: &str, at: &str) -> String {
    if run.is_empty() { at.into() } else { format!("{run}/{at}") }
}

/// Which copies a wish is about, if not all.
fn on_tape(wish: &Wish) -> Option<(&'static str, Option<String>)> {
    match wish.tape.as_str() {
        "" => None,
        "real" => Some(("t.real = 1", None)),
        "practice" => Some(("t.real = 0", None)),
        serial => Some(("t.serial = ?", Some(serial.into()))),
    }
}

fn test(wish: &Wish, folder: i64) -> Test {
    let words: Vec<String> = wish.text.split_whitespace().map(str::to_lowercase).collect();
    let flat = wish.below || !words.is_empty() || !wish.types.is_empty() || !wish.tape.is_empty() || !wish.show.is_empty();

    let mut with = String::new();
    let (mut tests, mut values): (Vec<String>, Vec<Sql>) = (vec![], vec![]);
    if !flat {
        tests.push("f.folder = ?".into());
        values.push(folder.into());
    } else if folder != 0 {
        with = "WITH RECURSIVE under(id) AS (SELECT ? UNION ALL SELECT folders.id FROM folders JOIN under ON folders.parent = under.id) ".into();
        values.push(folder.into());
        tests.push("f.folder IN (SELECT id FROM under)".into());
    }
    for w in &words {
        let like = |s: &str| s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_");
        if w.contains(['*', '?']) {
            // As in *.jpg: the whole name.
            tests.push("f.key LIKE ? ESCAPE '\\'".into());
            values.push(like(w).replace('*', "%").replace('?', "_").into());
        } else {
            tests.push("(f.key LIKE ? ESCAPE '\\' OR f.folder IN (SELECT id FROM folders WHERE key LIKE ? ESCAPE '\\'))".into());
            let p = format!("%{}%", like(w));
            values.extend([p.clone().into(), p.into()]);
        }
    }
    if !wish.types.is_empty() {
        tests.push(format!("f.type IN ({})", vec!["?"; wish.types.len()].join(",")));
        values.extend(wish.types.iter().cloned().map(Sql::from));
    }
    if let Some((tape, serial)) = on_tape(wish) {
        values.extend(serial.map(Sql::from));
        tests.push(format!("EXISTS (SELECT 1 FROM copies c JOIN runs r ON r.id = c.run JOIN tapes t ON t.id = r.tape WHERE c.file = f.id AND {tape})"));
    }
    tests.extend(match wish.show.as_str() {
        "one-tape" => Some("f.spread < 2".to_string()),
        "versions" => Some("f.versions > 1".into()),
        "gone" => Some("f.latest = 0".into()),
        _ => None,
    });
    Test { with, text: if tests.is_empty() { "1".into() } else { tests.join(" AND ") }, values, flat }
}

fn order(wish: &Wish) -> String {
    let by = match wish.sort.as_str() {
        "size" => "size",
        "took" => "took",
        "modified" => "modified",
        "made" => "made",
        _ => "key",
    };
    format!("f.{by} {}, f.key, f.id", if wish.down { "DESC" } else { "ASC" })
}

impl Picks {
    /// Works out again how many there are in each folder.
    fn count(&mut self, db: &Connection) -> Done {
        self.files.retain(|_, p| !p.copies.is_empty());
        self.folders.clear();
        if self.files.is_empty() {
            return Ok(());
        }
        let parents: HashMap<i64, i64> = db.prepare("SELECT id, parent FROM folders")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Done<_>>()?;
        let mut own: HashMap<i64, i64> = HashMap::new();
        self.files.values().for_each(|p| *own.entry(p.folder).or_default() += 1);
        for (folder, n) in own {
            let mut at = folder;
            while let Some(parent) = parents.get(&at) {
                *self.folders.entry(at).or_default() += n;
                at = *parent;
            }
        }
        Ok(())
    }
}

/// Removes a backup's files.
fn forget(t: &Transaction<'_>, run: i64) -> Done {
    t.execute("INSERT OR IGNORE INTO touched SELECT file FROM copies WHERE run = ?", [run])?;
    t.execute("DELETE FROM copies WHERE run = ?", [run])?;
    t.execute("DELETE FROM runs WHERE id = ?", [run]).map(drop)
}

/// Milliseconds since 1970. Dates on a tape can be anything.
fn milliseconds(t: Time) -> i64 {
    t.seconds.saturating_mul(1000).saturating_add((t.nanos / 1_000_000) as i64)
}

struct Writer<'a> {
    t: &'a Transaction<'a>,
    tape: i64,
    room: Room,
}

/// What `D:\` is called on the screen: as on disk.
fn top_name(name: &str, origin: Option<&str>) -> String {
    origin.filter(|o| !o.is_empty()).unwrap_or(name).to_string()
}

fn origin(d: &Dir) -> Option<&str> {
    d.xattrs.iter().find(|x| x.key == ORIGIN).and_then(|x| std::str::from_utf8(&x.value).ok())
}

/// `D:\\Photos\\2024` for everything below it.
fn main_folder(path: &str) -> String {
    let slash = if path.contains('\\') { '\\' } else { '/' };
    // What comes before the first folder: a drive, a server with its share, or the root.
    let start = match path {
        p if p.starts_with(r"\\") => p.match_indices(slash).nth(3).map_or(p.len(), |m| m.0 + 1),
        p => p.find(slash).map_or(p.len(), |i| i + 1),
    };
    let end = path[start..].match_indices(slash).nth(1).map_or(path.len(), |m| start + m.0);
    path[..end].into()
}

/// The path of something in a folder. Windows paths start with a drive or a server.
fn inside(folder: &str, name: &str) -> String {
    let slash = if folder.starts_with(r"\\") || folder.get(1..3) == Some(r":\") { '\\' } else { '/' };
    if folder.ends_with(slash) { format!("{folder}{name}") } else { format!("{folder}{slash}{name}") }
}

impl Writer<'_> {
    fn tape(&self, book: &Index) -> Done {
        let mut before: HashMap<String, (i64, i64)> = self.t.prepare("SELECT path, id, mark FROM runs WHERE tape = ?")?.query_map([self.tape], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?))))?.collect::<Done<_>>()?;
        let mut jobs = BTreeSet::new();
        // What isn't in a backup: files from another program.
        let mut others = book.root.clone();
        if let Some(Entry::Dir(top)) = others.entries.get_mut(TOP) {
            for job in top.entries.values_mut() {
                if let Entry::Dir(runs) = job {
                    runs.entries.retain(|_, e| matches!(e, Entry::File(_)));
                }
            }
        }
        let mut all: Vec<(String, String, &Dir, Time)> = vec![(String::new(), String::new(), &others, book.updated)];
        if let Some(Entry::Dir(top)) = book.root.entries.get(TOP) {
            for (job, runs) in &top.entries {
                let Entry::Dir(runs) = runs else { continue };
                for (run, d) in &runs.entries {
                    if let Entry::Dir(d) = d {
                        all.push((format!("{TOP}/{job}/{run}"), job.clone(), d, d.times.created));
                    }
                }
            }
        }
        for (path, job, dir, made) in all {
            let mark = fingerprint(dir, if path.is_empty() { &book.name } else { "" });
            if let Some((id, old)) = before.remove(&path) {
                if old == mark {
                    continue;
                }
                forget(self.t, id)?;
            }
            if !path.is_empty() {
                jobs.insert(job.clone());
            }
            self.t.execute("INSERT INTO runs(tape, path, job, made, changes_only, mark) VALUES(?, ?, ?, ?, ?, ?)", params![self.tape, path, job, milliseconds(made), based_on(dir).is_some(), mark])?;
            let id = self.t.last_insert_rowid();
            if path.is_empty() {
                let top = if dir.entries.values().any(has_files) { self.folder(0, "", &format!("Other files on {}", book.name))? } else { continue };
                self.fill(top, dir, id, "")?;
                continue;
            }
            for (name, e) in dir.entries.iter().filter(|(_, e)| has_files(e)) {
                if let Entry::Dir(d) = e {
                    self.fill(self.folder(0, "", &top_name(name, origin(d)))?, d, id, name)?;
                }
            }
        }
        for (path, (id, _)) in before {
            jobs.extend(names(&path).get(1).map(|j| j.to_string()));
            forget(self.t, id)?;
        }
        jobs.iter().try_for_each(|j| self.latest(book, j))
    }

    /// The folder's number and its path on disk.
    fn folder(&self, parent: i64, above: &str, name: &str) -> Done<(i64, String)> {
        let path = if parent == 0 { name.to_string() } else { inside(above, name) };
        let known = self.t.prepare_cached("SELECT id FROM folders WHERE parent = ? AND name = ?")?.query_row(params![parent, name], |r| r.get(0)).optional()?;
        let id = match known {
            Some(id) => id,
            None => {
                self.t.prepare_cached("INSERT INTO folders(parent, name, path, key) VALUES(?, ?, ?, ?)")?.execute(params![parent, name, path, path.to_lowercase()])?;
                self.t.last_insert_rowid()
            }
        };
        Ok((id, path))
    }

    /// Adds the files in a folder of a backup. `at` is its path in there.
    fn fill(&self, (id, path): (i64, String), dir: &Dir, run: i64, at: &str) -> Done {
        let whole = path.split(['/', '\\']).find_map(whole_folder);
        for (name, e) in &dir.entries {
            let place = if at.is_empty() { name.clone() } else { format!("{at}/{name}") };
            match e {
                Entry::File(f) => {
                    let known = self.t.prepare_cached("SELECT id FROM files WHERE folder = ? AND name = ?")?.query_row(params![id, name], |r| r.get::<_, i64>(0)).optional()?;
                    let file = match known {
                        Some(file) => file,
                        None => {
                            self.t.prepare_cached("INSERT INTO files(folder, name, key, type) VALUES(?, ?, ?, ?)")?.execute(params![id, name, name.to_lowercase(), whole.map_or_else(|| file_type(name), String::from)])?;
                            self.t.last_insert_rowid()
                        }
                    };
                    self.t.prepare_cached("INSERT INTO copies(file, run, size, took, modified, latest, at) VALUES(?, ?, ?, ?, ?, 1, ?)")?.execute(params![file, run, f.length.min(i64::MAX as u64) as i64, self.room.of(f.id, f.length).map(|n| n.min(i64::MAX as u64) as i64), f.times.modified.seconds, place])?;
                    self.t.prepare_cached("INSERT OR IGNORE INTO touched VALUES(?)")?.execute([file])?;
                }
                Entry::Dir(d) if has_files(e) => self.fill(self.folder(id, &path, name)?, d, run, &place)?,
                Entry::Dir(_) => {}
            }
        }
        Ok(())
    }

    /// Marks the copies that make up the job's newest backup.
    fn latest(&self, book: &Index, job: &str) -> Done {
        self.t.execute("DELETE FROM holds", [])?;
        if let Some(run) = newest(book, job) {
            let run: Vec<&str> = run.iter().map(String::as_str).collect();
            if let Some(h) = History::of(&[book], &book.uuid, &run) {
                let runs: Vec<Option<i64>> = h.runs.iter().map(|r| self.t.query_row("SELECT id FROM runs WHERE tape = ? AND path = ?", params![self.tape, r.path.join("/")], |r| r.get(0)).optional()).collect::<Done<_>>()?;
                for (name, k) in &h.files.inside {
                    if let Kept::Folder(f) = k {
                        self.hold(0, &top_name(name, f.origin.as_deref()), k, &runs)?;
                    }
                }
            }
        }
        let of_job = "run IN (SELECT id FROM runs WHERE tape = ?1 AND job = ?2)";
        self.t.execute(&format!("INSERT OR IGNORE INTO touched SELECT file FROM copies WHERE {of_job}"), params![self.tape, job])?;
        self.t.execute(&format!("UPDATE copies SET latest = NOT latest WHERE {of_job} AND latest <> EXISTS (SELECT 1 FROM holds h WHERE h.file = copies.file AND h.run = copies.run)"), params![self.tape, job]).map(drop)
    }

    fn hold(&self, parent: i64, name: &str, k: &Kept, runs: &[Option<i64>]) -> Done {
        match k {
            Kept::File { run, .. } => {
                if let Some(run) = runs[*run] {
                    self.t.prepare_cached("INSERT OR IGNORE INTO holds SELECT id, ? FROM files WHERE folder = ? AND name = ?")?.execute(params![run, parent, name])?;
                }
                Ok(())
            }
            Kept::Folder(f) => {
                let id: Option<i64> = self.t.prepare_cached("SELECT id FROM folders WHERE parent = ? AND name = ?")?.query_row(params![parent, name], |r| r.get(0)).optional()?;
                id.map_or(Ok(()), |id| f.inside.iter().try_for_each(|(n, k)| self.hold(id, n, k, runs)))
            }
        }
    }
}

fn has_files(e: &Entry) -> bool {
    match e {
        Entry::File(_) => true,
        Entry::Dir(d) => d.entries.values().any(has_files),
    }
}

/// Changes when something is damaged, or isn't anymore.
fn signs(damaged: &HashSet<(String, String)>) -> String {
    let mut all: Vec<_> = damaged.iter().collect();
    all.sort();
    if all.is_empty() {
        return String::new();
    }
    let mut h = DefaultHasher::new();
    all.hash(&mut h);
    format!("{} {:x}", all.len(), h.finish())
}

/// Changes when anything in the folder does that the database holds.
fn fingerprint(dir: &Dir, name: &str) -> i64 {
    fn go(d: &Dir, h: &mut DefaultHasher) {
        origin(d).hash(h);
        for (n, e) in &d.entries {
            n.hash(h);
            match e {
                Entry::File(f) => (0, f.length, f.times.modified.seconds).hash(h),
                Entry::Dir(d) => {
                    1.hash(h);
                    go(d, h);
                }
            }
        }
        2.hash(h);
    }
    let mut h = DefaultHasher::new();
    name.hash(&mut h);
    go(dir, &mut h);
    h.finish() as i64
}

/// Writes the database again without the gaps, if that's worth it: when a quarter of it is empty, or it has doubled since the
/// last time. New files leave gaps as well, because they go in between others. That way, all of this together writes about as
/// much as the database is large.
fn tighten(db: &Connection) -> Done<bool> {
    let pages = |what: &str| db.query_row(&format!("PRAGMA {what}"), [], |r| r.get::<_, i64>(0));
    let (all, empty) = (pages("page_count")?, pages("freelist_count")?);
    let before: i64 = db.query_row("SELECT value FROM facts WHERE name = 'tight'", [], |r| r.get::<_, String>(0)).optional()?.and_then(|n| n.parse().ok()).unwrap_or(0);
    if all < WORTH_IT || empty * 4 < all && all < before * 2 {
        return Ok(false);
    }
    db.execute_batch("VACUUM;")?;
    db.execute("INSERT OR REPLACE INTO facts VALUES('tight', ?)", [pages("page_count")?.to_string()])?;
    // The file only gets smaller now.
    db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
    Ok(true)
}

/// Works out what's shown about each file and folder from the copies.
/// What files take on tape together, and nothing if it isn't known for one of them.
const TOOK: &str = "CASE WHEN count(took) = count(*) THEN coalesce(sum(took), 0) END";

fn add_up(t: &Transaction<'_>) -> Done {
    t.execute_batch(
        "DELETE FROM files WHERE id IN (SELECT file FROM touched) AND NOT EXISTS (SELECT 1 FROM copies c WHERE c.file = files.id);
         UPDATE files SET versions = a.versions, latest = a.latest FROM (
             SELECT c.file, count(DISTINCT c.size || ' ' || c.modified) versions, max(c.latest) latest
             FROM touched x JOIN copies c ON c.file = x.file GROUP BY c.file) a WHERE a.file = files.id;
         -- With max() alone, SQLite takes the other columns from the row that has it.
         UPDATE files SET size = a.size, took = a.took, modified = a.modified, made = a.made FROM (
             SELECT c.file, c.size, c.took, c.modified, max(r.made) made FROM touched x JOIN copies c ON c.file = x.file JOIN runs r ON r.id = c.run GROUP BY c.file) a WHERE a.file = files.id;
         -- Only good copies of the newest version count. A practice tape is on this computer's own disk, so it doesn't count
         -- as another tape next to a real one.
         UPDATE files SET spread = (
             SELECT coalesce(nullif(count(DISTINCT CASE WHEN t.real THEN t.id END), 0), count(DISTINCT t.id))
             FROM copies c JOIN runs r ON r.id = c.run JOIN tapes t ON t.id = r.tape WHERE c.file = files.id AND c.size = files.size AND c.modified = files.modified AND NOT c.bad) WHERE id IN (SELECT file FROM touched);",
    )?;
    #[derive(Default)]
    struct Sum {
        parent: i64,
        files: i64,
        bytes: i64,
        /// Nothing if it isn't known for one of the files.
        took: Option<i64>,
        made: i64,
        tapes: BTreeSet<String>,
    }
    let mut all: HashMap<i64, Sum> = t.prepare("SELECT id, parent FROM folders")?.query_map([], |r| Ok((r.get(0)?, Sum { parent: r.get(1)?, took: Some(0), ..Sum::default() })))?.collect::<Done<_>>()?;
    let own: Vec<(i64, i64, i64, i64, Option<i64>)> = t.prepare(&format!("SELECT folder, count(*), sum(size), max(made), {TOOK} FROM files GROUP BY folder"))?.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?.collect::<Done<_>>()?;
    let on: Vec<(i64, String)> = t.prepare("SELECT DISTINCT f.folder, t.serial FROM copies c JOIN files f ON f.id = c.file JOIN runs r ON r.id = c.run JOIN tapes t ON t.id = r.tape")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Done<_>>()?;
    let up = |all: &mut HashMap<i64, Sum>, from: i64, change: &dyn Fn(&mut Sum)| {
        let mut at = from;
        while let Some(s) = all.get_mut(&at) {
            change(s);
            at = s.parent;
        }
    };
    for (folder, files, bytes, made, took) in own {
        up(&mut all, folder, &|s| (s.files, s.bytes, s.made, s.took) = (s.files + files, s.bytes + bytes, s.made.max(made), s.took.zip(took).map(|(a, b)| a + b)));
    }
    for (folder, serial) in on {
        up(&mut all, folder, &|s| {
            s.tapes.insert(serial.clone());
        });
    }
    let mut set = t.prepare("UPDATE folders SET files = ?2, bytes = ?3, newest = ?4, tapes = ?5, took = ?6 WHERE id = ?1 AND (files, bytes, newest, tapes, coalesce(took, -1)) <> (?2, ?3, ?4, ?5, coalesce(?6, -1))")?;
    for (id, s) in &all {
        if s.files == 0 {
            t.prepare_cached("DELETE FROM folders WHERE id = ?")?.execute([id])?;
        } else {
            set.execute(params![id, s.files, s.bytes, s.made, json!(s.tapes).to_string(), s.took])?;
        }
    }
    facts(t)
}

/// The numbers for the whole screen. Adding them up takes a moment with many files, so that's done once.
fn facts(db: &Connection) -> Done {
    let types: Vec<Value> = db.prepare("SELECT type, count(*) n, sum(size) FROM files GROUP BY type ORDER BY 3 DESC, 1")?.query_map([], |r| Ok(json!({ "type": r.get::<_, String>(0)?, "files": r.get::<_, i64>(1)?, "bytes": r.get::<_, i64>(2)? })))?.collect::<Done<_>>()?;
    let all = db.query_row("SELECT count(*), coalesce(sum(size), 0), coalesce(sum(spread < 2), 0), coalesce(sum(versions > 1), 0), coalesce(sum(latest = 0), 0), coalesce(sum(CASE WHEN spread < 2 THEN size END), 0), CASE WHEN count(took) = count(*) THEN coalesce(sum(took), 0) END FROM files", [], |r| {
        Ok(json!({ "files": r.get::<_, i64>(0)?, "bytes": r.get::<_, i64>(1)?, "one_tape": r.get::<_, i64>(2)?, "versions": r.get::<_, i64>(3)?, "gone": r.get::<_, i64>(4)?, "one_tape_bytes": r.get::<_, i64>(5)?, "took": r.get::<_, Option<i64>>(6)? }))
    })?;
    let mut put = db.prepare("INSERT OR REPLACE INTO facts VALUES(?, ?)")?;
    put.execute(params!["types", json!(types).to_string()])?;
    put.execute(params!["all", all.to_string()]).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_database_gets_smaller_again() {
        let dir = std::env::temp_dir().join(format!("openlto-tight-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let c = Catalog::new(&dir);
        let db = c.open().unwrap();
        let size = || std::fs::metadata(dir.join("catalog.db")).unwrap().len();
        let add = |from: i64, to: i64| db.execute("WITH RECURSIVE n(i) AS (SELECT ?1 UNION ALL SELECT i + 1 FROM n WHERE i < ?2) INSERT INTO files(folder, name, key, type) SELECT i * 7919 % 1000, 'file number ' || i, 'file number ' || i, '.jpg' FROM n", params![from, to - 1]).unwrap();
        add(0, 5_000);
        assert!(!tighten(&db).unwrap(), "that's small enough");
        add(5_000, 60_000);
        assert!(tighten(&db).unwrap());
        let full = size();
        assert!(full > 4_000_000 && !tighten(&db).unwrap(), "{full}");
        // A few more or less aren't worth it.
        add(60_000, 70_000);
        db.execute("DELETE FROM files WHERE id % 10 = 0", []).unwrap();
        assert!(!tighten(&db).unwrap());
        // An erased tape is.
        db.execute("DELETE FROM files WHERE id > 25000", []).unwrap();
        assert!(tighten(&db).unwrap());
        assert!(size() < full / 2, "{} of {full}", size());
        assert_eq!(db.query_row("SELECT count(*), max(id) FROM files", [], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))).unwrap(), (22_500, 24_999));
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn main_folders() {
        for (path, main) in [
            (r"D:\Photos\2024\Beach\RAW", r"D:\Photos\2024"), (r"D:\Photos\2024", r"D:\Photos\2024"), (r"D:\Photos", r"D:\Photos"), (r"D:\", r"D:\"),
            (r"\\nas\share\Films\Old\More", r"\\nas\share\Films\Old"), (r"\\nas\share\Films", r"\\nas\share\Films"), ("/home/me/things/deep", "/home/me"), ("/", "/"), ("Other files on T/Films/x/y", "Other files on T/Films/x"),
        ] {
            assert_eq!(main_folder(path), main);
        }
    }
}
