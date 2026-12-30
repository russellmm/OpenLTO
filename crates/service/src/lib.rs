//! Everything OpenLTO's window can ask for. The window sends a name and some JSON, and gets JSON back.
//!
//! This runs inside the window's own process, with its user's rights. The tape drive is reached through `openlto-bridge`.
//! Practice tapes are folders that behave like tapes.

pub mod admin;
mod catalog;
mod disk;
mod export;
mod health;
pub mod home;
mod job;
mod keys;
mod library;
mod notes;
mod online;
pub mod real;
mod scan;
mod previews;
pub use openlto_engine::VERSION;
pub use previews::maker as pictures;
mod quality;
mod room;
mod safe;
pub mod schedule;
pub mod snapshot;
mod tools;

use catalog::{Catalog, Check, Place, Wish};
use job::Running;
use keys::Keys;
use previews::Previews;
use library::{Amounts, KnownJob, Library};
pub use library::Settings;
use openlto_engine::web::is_address;
use openlto_engine::{Choice, Existing};
use real::{Computer, Door, Real};
use safe::Safe;
use scan::Scan;
use schedule::{News, Planner, When};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

pub type Answer<T = Value> = Result<T, String>;

/// A sentence for a person.
fn say(e: impl std::fmt::Display) -> String {
    let mut s = e.to_string();
    if !s.ends_with(['.', '?', '!']) {
        s.push('.');
    }
    s
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a person chose to back up, as the window has it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Wanted {
    pub include: Vec<String>,
    pub leave_out: Vec<String>,
    pub folder_names: Vec<String>,
    pub types: Vec<String>,
    pub larger_than: Option<u64>,
    /// Only files changed since this date, as in 2024-01-31.
    pub changed_since: Option<String>,
    pub skip_hidden: bool,
    pub skip_system: bool,
    /// The checksums somebody gave for links, by their address. Versions before 1.1 don't know this.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub sums: BTreeMap<String, String>,
}

impl Wanted {
    fn choice(&self, library: &Library) -> Answer<Choice> {
        let practice = library.practice_folder();
        let own = |p: &str| Path::new(p).starts_with(&practice);
        if self.include.iter().any(|p| own(p)) {
            return Err("OpenLTO's own practice tapes can't be backed up.".into());
        }
        let older_than = match &self.changed_since {
            Some(d) => Some(openlto_engine::now::midnight(d).ok_or("That isn't a date.")?),
            None => None,
        };
        // A tape that's being written to must never be a part of what's written.
        let leave_out = self.leave_out.iter().filter(|p| !own(p)).map(PathBuf::from).chain([practice.clone()]).collect();
        Ok(Choice {
            include: self.include.iter().map(PathBuf::from).collect(),
            leave_out,
            folder_names: self.folder_names.clone(),
            types: self.types.clone(),
            larger_than: self.larger_than,
            older_than,
            skip_hidden: self.skip_hidden,
            skip_system: self.skip_system,
            web: Some(library.online.net.clone()),
            sums: online::sums(&self.sums)?,
        })
    }
}

#[derive(Deserialize)]
struct Backup {
    name: String,
    wanted: Wanted,
    tape: String,
    /// For a second copy.
    #[serde(default)]
    second: String,
    check: bool,
    /// Write everything each time.
    #[serde(default)]
    everything: bool,
    /// Write everything this time.
    #[serde(default)]
    fresh: bool,
    #[serde(default)]
    when: When,
}

impl Backup {
    fn job(self) -> Answer<KnownJob> {
        self.when.check()?;
        Ok(KnownJob { name: self.name.trim().into(), wanted: self.wanted, tape: self.tape, second: self.second, check: self.check, everything: self.everything, when: self.when })
    }
}

#[derive(Deserialize)]
struct Pick {
    tape: String,
    path: String,
}

#[derive(Deserialize)]
struct Restore {
    picks: Vec<Pick>,
    /// Nothing means the original places.
    to: Option<String>,
    existing: String,
    /// Also what was picked on the Files screen.
    #[serde(default)]
    files: bool,
}

pub struct Service {
    library: Arc<Library>,
    running: Arc<Running>,
    scan: Arc<Scan>,
    catalog: Arc<Catalog>,
    planner: Arc<Planner>,
    previews: Arc<Previews>,
    safe: Arc<Safe>,
}

impl Service {
    /// `folder` is where OpenLTO keeps its own files.
    pub fn new(folder: &Path) -> std::io::Result<Service> {
        Self::with_drive(folder, Box::new(Computer))
    }

    /// With some other tape drive than this computer's.
    pub fn with_drive(folder: &Path, door: Box<dyn Door>) -> std::io::Result<Service> {
        Self::at(folder, folder, door)
    }

    /// `own` is this computer's own folder. Its snapshots and temporary files mean nothing to another one.
    fn at(folder: &Path, own: &Path, door: Box<dyn Door>) -> std::io::Result<Service> {
        let (library, running) = (Arc::new(Library::open(folder, own, Real::new(door, Keys::open(folder)?))?), Arc::default());
        Ok(Service { planner: Arc::new(Planner::new(&library, &running)), library, running, scan: Arc::default(), catalog: Arc::new(Catalog::new(folder)), previews: Arc::new(Previews::new(folder)), safe: Arc::default() })
    }

    /// Makes sure that nothing writes in OpenLTO's folder anymore, for moving it. For as long as the answer is kept.
    fn quiet(&self) -> Answer<job::Alone> {
        let alone = self.running.alone()?;
        self.safe.stop();
        self.previews.close();
        while self.catalog.busy() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        Ok(alone)
    }

    fn has_no_keys(&self) -> bool {
        self.library.real.keys.list().as_array().is_none_or(Vec::is_empty)
    }

    /// Starts what's due, and says what there's to tell. Tests have a clock of their own.
    pub fn at_this_time(&self, now: i64) -> Vec<News> {
        self.planner.tick(now);
        self.planner.news()
    }

    pub fn settings(&self) -> Settings {
        self.library.settings()
    }

    pub fn in_background(&self) -> bool {
        self.settings().background
    }

    /// The usual place for that.
    pub fn usual_folder() -> PathBuf {
        let set = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        if let Some(f) = set("OPENLTO_DATA") {
            return f;
        }
        #[cfg(windows)]
        let base = disk::own_folder().or_else(|| set("LOCALAPPDATA"));
        #[cfg(not(windows))]
        let base = set("XDG_DATA_HOME").or_else(|| set("HOME").map(|h| h.join(".local/share")));
        base.unwrap_or_else(std::env::temp_dir).join("OpenLTO")
    }

    /// Whether something is being written or read right now.
    pub fn busy(&self) -> bool {
        self.running.busy()
    }

    pub fn call(&self, name: &str, args: Value) -> Answer {
        fn get<T: for<'a> Deserialize<'a>>(args: Value) -> Answer<T> {
            serde_json::from_value(args).map_err(|e| format!("OpenLTO's window asked for something in the wrong way: {e}."))
        }
        fn text(args: &Value, name: &str) -> Answer<String> {
            args[name].as_str().map(String::from).ok_or_else(|| format!("OpenLTO's window left out \"{name}\"."))
        }
        let l = &self.library;
        match name {
            "everything" => Ok(json!({
                "version": openlto_engine::VERSION,
                "windows": cfg!(windows),
                "job": self.running.now(),
                "jobs": l.jobs().iter().map(|j| {
                    let mut v = json!(j);
                    v["copies"] = json!(l.copies(j));
                    v["elsewhere"] = json!(j.elsewhere());
                    // The tapes with files of it that weren't read back yet.
                    let mut left: Vec<String> = l.to_verify(j).into_iter().map(|p| p.tape).collect();
                    left.dedup();
                    v["to_verify"] = json!(left);
                    v
                }).collect::<Vec<_>>(),
                "tapes": l.tapes().iter().map(|t| {
                    let mut v = json!(t);
                    v["verified"] = json!(l.verified_state(&t.serial));
                    v
                }).collect::<Vec<_>>(),
                "activity": l.activity().iter().enumerate().map(|(i, r)| {
                    let mut v = json!(r);
                    // The Overview screen tells about the newest one.
                    if i == 0 && l.gone(r) {
                        v["gone"] = json!(true);
                    }
                    v
                }).collect::<Vec<_>>(),
                "tested": quality::tapes(l),
                // The best tape first.
                "compared": health::compared(l).into_iter().map(|c| c.serial).collect::<Vec<_>>(),
                "health": health::tapes(l),
                "warnings": health::warnings(l),
                "settings": l.settings(),
                "keys": l.real.keys.list(),
                "online": l.online.state(),
                "practice_folder": l.practice_folder(),
                "temporary": home::temporary(l.own_folder()),
            })),
            "set_temporary" => home::choose_temporary(l.own_folder(), args["folder"].as_str().map(str::trim).filter(|f| !f.is_empty()).map(Path::new)).map(|()| Value::Null),
            "new_key" => l.real.keys.make().map(|id| json!(id)),
            // With the secret in it, for the person to keep.
            "key_sheet" => l.real.keys.sheet(&text(&args, "id")?).map(|s| json!(s)),
            "save_key" => {
                let (sheet, path) = (l.real.keys.sheet(&text(&args, "id")?)?, PathBuf::from(text(&args, "path")?));
                if !path.is_absolute() {
                    return Err("Choose where to save it, with the full path.".into());
                }
                disk::write(&path, sheet.replace('\n', if cfg!(windows) { "\r\n" } else { "\n" }), disk::For::Owner).map_err(|e| format!("The key couldn't be saved there: {e}."))?;
                Ok(json!(path))
            }
            "confirm_key" => l.real.keys.confirm(&text(&args, "id")?, &text(&args, "typed")?).map(|()| Value::Null),
            "add_key" => {
                let given = match args["path"].as_str() {
                    Some(p) => std::fs::read_to_string(p).map_err(|e| format!("That file couldn't be read: {e}."))?,
                    None => text(&args, "text")?,
                };
                l.real.keys.take(&given).map(|id| json!(id))
            }
            "job" => Ok(json!(self.running.now())),
            // How many files are on two tapes.
            "safety" => {
                self.catalog.refresh(l);
                self.catalog.safety()
            }
            "drive" => Ok(l.real.look(self.running.uses_drive(), self.running.degrees())),
            "eject" => {
                let _hands = self.running.hands()?;
                l.real.eject().map(|()| Value::Null)
            }
            "read_tape" => {
                let _hands = self.running.hands()?;
                l.read_tape().map(|s| json!(s))
            }
            "prepare_tape" => {
                let _hands = self.running.hands()?;
                self.running.leave_alone(&text(&args, "tape")?)?;
                l.prepare_tape(&text(&args, "tape")?, &text(&args, "typed")?, &text(&args, "name")?, args["key"].as_str()).map(|()| Value::Null)
            }
            "stop" => {
                self.running.stop();
                Ok(Value::Null)
            }
            "folder" if args["path"].as_str().is_some_and(is_address) => l.online.list(&text(&args, "path")?),
            "web_look" => l.online.look(&text(&args, "text")?, args["datasets"] == true),
            "web_token" => l.online.set_token(&text(&args, "token")?),
            "web_memory" => l.online.set_memory(args["gb"].as_u64().unwrap_or(0)),
            "folder" => {
                admin::wait_for_drives(std::time::Duration::from_secs(4));
                disk::list(args["path"].as_str(), &l.practice_folder())
            }
            "scan" => Ok(json!(self.scan.begin(get::<Wanted>(args)?.choice(l)?))),
            "scanned" => Ok(self.scan.state()),
            // What the next backup of this job would write, if there's one to compare with on the tape. That's about what
            // was added up last.
            "changes" => {
                let tape = text(&args, "tape")?;
                let Some((base, history)) = l.last_backup(&tape, &text(&args, "name")?)? else { return Ok(Value::Null) };
                let Some(c) = self.scan.compare(&history, &l.damaged()) else { return Ok(Value::Null) };
                Ok(json!({ "when": l.when(&tape, &base.path), "write": Amounts::from(c.new_or_changed), "same": Amounts::from(c.unchanged), "gone": Amounts::from(c.gone), "nothing": c.nothing }))
            }
            // How much room that takes on a real tape, all of it or only what's new or changed.
            "guess" => {
                if args["changes"] != true {
                    return Ok(self.scan.guess(None));
                }
                let tape = text(&args, "tape")?;
                let Some((base, history)) = l.last_backup(&tape, &text(&args, "name")?)? else { return Ok(Value::Null) };
                Ok(self.scan.guess(Some((&format!("{tape} {} {}", base.path, base.generation), &history, &l.damaged()))))
            }
            // The tape a waiting backup goes on with.
            "next_tape" => job::go_on(&self.running, l, &text(&args, "tape")?).map(|()| Value::Null),
            "needed_by" => l.needed_by(&text(&args, "tape")?),
            "sizes" => Ok(self.scan.sizes(&get::<Vec<String>>(args["paths"].clone())?)),
            "find" => Ok(self.scan.find(&text(&args, "text")?)),
            "new_tape" => {
                let _hands = self.running.hands()?;
                l.new_tape(&text(&args, "name")?, args["gb"].as_u64().unwrap_or(0)).map(|s| json!(s))
            }
            "erase" => {
                let _alone = self.running.alone()?;
                l.erase(&text(&args, "tape")?, &text(&args, "typed")?, &text(&args, "name")?, args["key"].as_str()).map(|()| Value::Null)
            }
            // Before anything else looks at the drive, which would only say that somebody has it.
            "backup" | "check" | "restore" | "test_drive" | "copy_tape" if self.running.busy() => Err(job::BUSY.into()),
            "backup" => {
                let b: Backup = get(args)?;
                if let Some(system) = l.jobs().iter().find(|j| j.name == b.name && j.wanted == b.wanted).and_then(KnownJob::elsewhere) {
                    return Err(format!("\"{}\" was set up in {system}, and backs up folders there. Start {system} to run it.", b.name));
                }
                admin::wait_for_drives(std::time::Duration::from_secs(30));
                let choice = b.wanted.choice(l)?;
                let fresh = b.fresh;
                job::backup(&self.running, l, b.job()?, choice, fresh, None).map(|()| Value::Null)
            }
            // Without starting it.
            "save_backup" => {
                let job = get::<Backup>(args)?.job()?;
                if job.name.is_empty() || job.name.chars().count() > 80 {
                    return Err("Give the backup a name of up to 80 characters.".into());
                }
                l.tape(&job.tape)?;
                l.remember_job(job).map(|()| Value::Null)
            }
            "plans" => Ok(self.planner.plans()),
            "start_now" => {
                self.planner.start_now();
                Ok(Value::Null)
            }
            "not_now" => {
                self.planner.not_now();
                Ok(Value::Null)
            }
            // Everything on one tape to another one, by way of a folder on a disk.
            "copy_tape" => {
                let wish = job::copy::Wish { from: text(&args, "from")?, to: text(&args, "to")?, memory: args["memory"].as_u64(), folder: PathBuf::from(args["folder"].as_str().unwrap_or_default()), most: args["most"].as_u64() };
                job::copy::start(&self.running, l, wish).map(|()| Value::Null)
            }
            // How much of it a copy could use, and how much this computer has.
            "memory" => Ok(json!({ "free": job::copy::free_memory(), "all": disk::memory().map(|m| m.1) })),
            "check" => {
                self.catalog.refresh(l);
                let sights = l.settings().previews.then(|| (self.catalog.clone(), self.previews.clone()));
                let which = match (args["backup"].as_str(), args["rest"] == true) {
                    (Some(name), _) => job::Which::Backup(name.into()),
                    (None, true) => job::Which::Rest,
                    (None, false) => job::Which::Everything,
                };
                job::check(&self.running, l, &text(&args, "tape")?, which, sights).map(|()| Value::Null)
            }
            // Only reads.
            "check_drive" => {
                let _hands = self.running.hands()?;
                tools::check(l)
            }
            // Erases a tape.
            "test_drive" => {
                let wish = job::trial::Wish { tape: text(&args, "tape")?, typed: text(&args, "typed")?, name: text(&args, "name")?, gb: args["gb"].as_u64().unwrap_or(0) };
                job::trial::start(&self.running, l, wish).map(|()| Value::Null)
            }
            "save_report" => {
                let _hands = self.running.hands()?;
                tools::save_report(l, Path::new(&text(&args, "path")?))
            }
            "restore" => {
                let r: Restore = get(args)?;
                admin::wait_for_drives(std::time::Duration::from_secs(30));
                let existing = match r.existing.as_str() {
                    "both" => Existing::KeepBoth,
                    "newer" => Existing::KeepNewer,
                    "skip" => Existing::Skip,
                    "replace" => Existing::Overwrite,
                    _ => return Err("OpenLTO doesn't know what to do with files that already exist.".into()),
                };
                let picks = r.picks.into_iter().map(|p| (p.tape, p.path)).collect();
                let files = if r.files { self.catalog.picked_copies()? } else { vec![] };
                job::restore(&self.running, l, picks, &files, r.to.map(PathBuf::from), existing)?;
                if r.files {
                    self.catalog.unpick();
                }
                Ok(Value::Null)
            }
            // Every file on every tape. It's brought up to date first if it has to be, and says so.
            "files" => {
                let mut args = args;
                let basket: Vec<Place> = args.as_object_mut().and_then(|a| a.remove("basket")).map_or(Ok(vec![]), get)?;
                let wish: Wish = get(args)?;
                self.catalog.refresh(l);
                self.catalog.files(&wish, &basket, l)
            }
            // Small pictures, by the numbers of their files. What isn't there is left out.
            "previews" => {
                use base64::Engine as _;
                let ids: Vec<i64> = get(args["ids"].clone())?;
                let mut found = serde_json::Map::new();
                for (id, w) in self.catalog.wanted(&ids[..ids.len().min(300)])? {
                    if let Some(jpg) = self.previews.get(&w) {
                        found.insert(id.to_string(), json!(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(jpg))));
                    }
                }
                Ok(Value::Object(found))
            }
            // Why a file has none. Null if it has one.
            "why_no_preview" => {
                let id = args["id"].as_i64().unwrap_or_default();
                admin::wait_for_drives(std::time::Duration::from_secs(4));
                Ok(json!(self.catalog.wanted(&[id])?.first().and_then(|(_, w)| self.previews.why_not(w))))
            }
            "previews_state" => {
                // Before it starts looking again, which it does even if there's nothing left to do.
                let state = self.previews.state();
                if l.settings().previews && !self.catalog.busy() {
                    self.previews.make(&self.catalog, &self.running);
                }
                Ok(state)
            }
            // Which files in a folder on this computer are safe on two tapes.
            "safe_begin" => {
                admin::wait_for_drives(std::time::Duration::from_secs(10));
                self.safe.begin(&text(&args, "folder")?, &self.catalog, l).map(|id| json!(id))
            }
            "safe_state" => Ok(self.safe.state(args["below"].as_str().unwrap_or_default())),
            "clear_previews" => self.previews.clear().map(|()| Value::Null),
            "pick_files" => self.catalog.check(&get::<Check>(args)?, l),
            "picked_files" => self.catalog.picked(l),
            "picked_in" => self.catalog.picked_in(&get::<Vec<Place>>(args["places"].clone())?, l),
            "unpick_files" => {
                self.catalog.unpick();
                self.catalog.picked(l)
            }
            "save_list" => {
                let (count, path) = export::save(&self.catalog, l, &get::<Wish>(args["wish"].clone())?, Path::new(&text(&args, "path")?))?;
                Ok(json!({ "files": count, "path": path }))
            }
            "remove_tape" => {
                let _hands = self.running.hands()?;
                let tape = text(&args, "tape")?;
                self.running.leave_alone(&tape)?;
                l.remove_tape(&tape, &text(&args, "typed")?).map(|()| Value::Null)
            }
            "rename_tape" => {
                let tape = text(&args, "tape")?;
                if self.running.uses(&tape) {
                    return Err("OpenLTO is using that tape for the current job. You can rename it when that's done.".into());
                }
                l.rename_tape(&tape, &text(&args, "name")?)?;
                // While something else has the drive, the chip has to wait for the next backup. That's no reason to complain.
                if let Ok(_hands) = self.running.hands() {
                    let _ = l.name_chip(&tape);
                }
                Ok(Value::Null)
            }
            "describe_tape" => l.describe_tape(&text(&args, "tape")?, &text(&args, "kept")?, &text(&args, "notes")?).map(|()| Value::Null),
            "file" => {
                let basket: Vec<Place> = args.get("basket").cloned().map_or(Ok(vec![]), get)?;
                self.catalog.file(args["id"].as_i64().unwrap_or(0), &basket, l)
            }
            "newest_place" => self.catalog.newest_place(args["folder"].as_i64().unwrap_or(0)),
            "forget_job" => l.forget_job(&text(&args, "name")?).map(|()| Value::Null),
            "tape_folders" => self.catalog.tape_folders(&text(&args, "tape")?),
            "backups" => l.backups(),
            "contents" => l.contents(&text(&args, "tape")?, &text(&args, "path")?),
            "search" => l.search(&text(&args, "text")?),
            "problems" => l.problems(args["id"].as_u64().unwrap_or(0)),
            "set" => {
                if args["previews"] == false {
                    self.previews.rest();
                }
                l.set(get(args)?).map(|()| Value::Null)
            }
            _ => Err(format!("OpenLTO's window asked for \"{name}\", which doesn't exist.")),
        }
    }
}
