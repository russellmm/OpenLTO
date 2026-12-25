//! What goes on the tape, what doesn't, and why not.

use crate::web::{self, Listing, Sum, Web, WebFile};
use crate::{paths, Problem};
use openlto_ltfs::{name, Time};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What a person picked. An empty rule rules nothing out.
#[derive(Debug, Clone, Default)]
pub struct Choice {
    /// Drives, folders and single files. Also addresses on the internet: see [`crate::web`].
    pub include: Vec<PathBuf>,
    /// Unchecked folders and files. Something inside one of these can be in `include` again: the closest one counts.
    pub leave_out: Vec<PathBuf>,
    /// Folders with these names, wherever they are. `*` and `?` stand for anything and for any one character.
    pub folder_names: Vec<String>,
    /// File types, as in `.tmp`.
    pub types: Vec<String>,
    /// Files larger than this many bytes.
    pub larger_than: Option<u64>,
    /// Files that haven't changed since.
    pub older_than: Option<Time>,
    pub skip_hidden: bool,
    pub skip_system: bool,
    /// For files from the internet.
    pub web: Option<Arc<dyn Web>>,
    /// The checksums somebody gave for links, by their address.
    pub sums: BTreeMap<String, Sum>,
}

/// Why something was left out.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Why {
    Unchecked(PathBuf),
    FolderName(String),
    Type(String),
    TooLarge,
    TooOld,
    /// With its name, or with the name of the folder it's in if that's the hidden one.
    Hidden(String),
    /// The same for something Windows made for itself.
    System(String),
    /// A link to something elsewhere. Following it could go round in circles or copy things twice.
    Link,
    /// Not on this disk. Reading it would download it first.
    OnlyInCloud,
}

impl std::fmt::Display for Why {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Why::Unchecked(p) => write!(f, "{}", p.display()),
            Why::FolderName(n) => write!(f, "Folders named \"{n}\""),
            Why::Type(t) => write!(f, "{t} files"),
            Why::TooLarge => f.write_str("Files that are too large"),
            Why::TooOld => f.write_str("Files that haven't changed for too long"),
            Why::Hidden(n) | Why::System(n) => f.write_str(n),
            Why::Link => f.write_str("Links to other places"),
            Why::OnlyInCloud => f.write_str("Files that are only in the cloud"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Amount {
    pub files: u64,
    pub bytes: u64,
}

impl Amount {
    pub(crate) fn add(&mut self, bytes: u64) {
        self.files += 1;
        self.bytes += bytes;
    }
}

/// A folder or file to be backed up.
#[derive(Debug, Clone)]
pub struct Item {
    pub from: PathBuf,
    /// Where it goes, under the backup's own folder.
    pub to: Vec<String>,
    pub dir: bool,
    pub size: u64,
    pub created: Option<Time>,
    pub modified: Time,
    pub read_only: bool,
    /// For a drive or share itself: what its folder on tape was called on disk.
    pub origin: Option<String>,
    /// For a folder: names that were in it at the last backup and aren't anymore.
    pub gone: Vec<String>,
    /// For a file that has to be downloaded.
    pub web: Option<Arc<WebFile>>,
    /// The version of a model's folder.
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// Folders come before what's in them.
    pub items: Vec<Item>,
    pub total: Amount,
    pub left_out: BTreeMap<Why, Amount>,
    /// Every type among the files that only their type could leave out, or does.
    pub types: BTreeMap<String, Amount>,
    /// Things that couldn't even be looked at.
    pub problems: Vec<Problem>,
    /// The backup this one continues. Then the items are only what's new or changed since.
    pub base: Option<crate::Base>,
    /// Whole drives and shares that are gone since then.
    pub gone: Vec<String>,
    /// Files that are the same as in that backup, so they aren't written again.
    pub unchanged: Amount,
    /// Files that were in that backup and don't exist anymore.
    pub removed: Amount,
    /// It would say nothing that backup doesn't.
    pub nothing_new: bool,
    /// How files from the internet are fetched.
    pub web: Option<Arc<dyn Web>>,
}

impl Plan {
    /// Goes through everything that was chosen. `stop` is asked now and then, since a large disk takes a while.
    pub fn make(choice: &Choice, stop: &dyn Fn() -> bool) -> io::Result<Plan> {
        let exact = |list: &[PathBuf]| list.iter().filter(|p| !web::is_web(p)).map(|p| paths::exact(p)).collect::<io::Result<Vec<_>>>();
        let mut walk = Walk {
            include: exact(&choice.include)?.into_iter().map(paths::as_on_disk).collect(),
            leave_out: exact(&choice.leave_out)?,
            choice,
            types: choice.types.iter().map(|t| if t == NO_TYPE { t.clone() } else { format!(".{}", t.trim_start_matches(['*', '.']).to_lowercase()) }).collect(),
            plan: Plan::default(),
            made: HashSet::new(),
            stop,
        };
        // A folder inside another chosen one is reached through that one.
        let mut starts = walk.include.clone();
        starts.sort();
        starts.dedup();
        for start in &starts {
            if starts.iter().any(|o| o != start && below(start, o)) && !walk.leave_out.iter().any(|o| below(start, o)) {
                continue;
            }
            if walk.plan.items.iter().any(|i| i.from == *start) {
                continue;
            }
            walk.start(start)?;
        }
        walk.online()?;
        walk.plan.tidy_names();
        Ok(walk.plan)
    }

    /// Two names that differ on disk can be the same to LTFS, such as é written in two ways. Both files are kept, and one
    /// gets a number.
    fn tidy_names(&mut self) {
        if self.items.iter().all(|i| i.to.last().is_none_or(|n| name::tidy(n) == *n)) {
            return;
        }
        // What has each name, and whether that's a folder. Two folders become one, with everything that's in either.
        let mut taken: HashMap<Vec<String>, bool> = HashMap::new();
        // Folders that got a number, by what they're called on disk.
        let mut moved: HashMap<Vec<String>, Vec<String>> = HashMap::new();
        for i in &mut self.items {
            let tidy = |names: &[String]| -> Vec<String> { names.iter().map(|n| name::tidy(n)).collect() };
            let Some((own, above)) = i.to.split_last() else { continue };
            let (own, above) = (name::tidy(own), moved.get(above).cloned().unwrap_or_else(|| tidy(above)));
            let mut place = [&above[..], std::slice::from_ref(&own)].concat();
            for n in 2.. {
                if taken.get(&place).is_none_or(|folder| *folder && i.dir) {
                    break;
                }
                place[above.len()] = paths::numbered(&own, n);
            }
            if i.dir && place != tidy(&i.to) {
                if place[above.len()] != own {
                    self.problems.push(Problem { path: paths::plain(&i.from), what: format!("On tape, this folder has the same name as a file next to it, so it was saved as \"{}\"", place[above.len()]) });
                }
                moved.insert(i.to.clone(), place.clone());
            }
            taken.insert(place.clone(), i.dir);
            i.to = place;
        }
    }
}

/// Windows takes `A` and `a` for the same name.
fn same(a: &std::ffi::OsStr, b: &std::ffi::OsStr) -> bool {
    a == b || cfg!(windows) && a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

/// Whether `path` is `top` or somewhere in it.
fn below(path: &Path, top: &Path) -> bool {
    let mut p = path.components();
    top.components().all(|t| p.next().is_some_and(|c| same(c.as_os_str(), t.as_os_str())))
}

/// `*` and `?`, ignoring case.
fn fits(pattern: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.to_lowercase().chars().collect(), name.to_lowercase().chars().collect());
    let (mut i, mut j, mut star) = (0, 0, None);
    while j < n.len() {
        if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            (i, j) = (i + 1, j + 1);
        } else if let Some((at, from)) = star {
            // Let the last star take one more character.
            star = Some((at, from + 1));
            (i, j) = (at + 1, from + 1);
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == '*')
}

/// What `file_type` says about a name without one.
pub const NO_TYPE: &str = "No type";

/// `.jpg` for `Photo.JPG`, and "No type" for a name without one.
pub fn file_type(name: &str) -> String {
    match name.rsplit_once('.') {
        Some((before, t)) if !before.is_empty() && !t.is_empty() && !t.contains(' ') => format!(".{}", t.to_lowercase()),
        _ => NO_TYPE.into(),
    }
}

/// The type of a folder that's one thing to the program it belongs to, such as Lightroom's previews. What's inside has
/// names that say nothing, or types like `.log` that look unimportant, and is only of use together.
pub fn whole_folder(name: &str) -> Option<&'static str> {
    [".lrdata", ".lrcat-data"].into_iter().find(|t| name.len() > t.len() && name.is_char_boundary(name.len() - t.len()) && name[name.len() - t.len()..].eq_ignore_ascii_case(t))
}

/// The type of a file, whose place is given with its own name last.
fn type_at(place: &[String]) -> String {
    let Some((name, folders)) = place.split_last() else { return NO_TYPE.into() };
    folders.iter().find_map(|f| whole_folder(f)).map_or_else(|| file_type(name), String::from)
}

struct Walk<'a> {
    include: Vec<PathBuf>,
    leave_out: Vec<PathBuf>,
    choice: &'a Choice,
    types: Vec<String>,
    plan: Plan,
    /// The folders on tape so far.
    made: HashSet<Vec<String>>,
    stop: &'a dyn Fn() -> bool,
}

impl Walk<'_> {
    fn problem(&mut self, path: &Path, what: impl Into<String>) {
        self.plan.problems.push(Problem { path: paths::plain(path), what: what.into() });
    }

    /// Starts at something a person chose, after the folders on the way to it, which carry no files of their own.
    fn start(&mut self, path: &Path) -> io::Result<()> {
        let meta = match fs::metadata(path) {
            Ok(m) => m,
            Err(e) => {
                self.problem(path, e.to_string());
                return Ok(());
            }
        };
        let Some((to, origin)) = paths::on_tape(path) else {
            self.problem(path, "This place can't be backed up");
            return Ok(());
        };
        self.above(path, &to, &origin);
        if meta.is_dir() {
            let whole = (to.len() == 1).then_some(origin);
            self.dir(path.into(), to.clone(), Some(&meta), whole);
            self.folder(path, &to, None)
        } else {
            let name = to.last().cloned().unwrap_or_default();
            self.file(path.into(), &name, to, &meta, None);
            Ok(())
        }
    }

    /// Adds the folders on the way to `to` that aren't there yet.
    fn above(&mut self, path: &Path, to: &[String], origin: &str) {
        for depth in 1..to.len() {
            if self.made.contains(&to[..depth]) {
                continue;
            }
            let from = path.ancestors().nth(to.len() - depth).unwrap_or(path).to_path_buf();
            let meta = fs::metadata(&from).ok();
            self.dir(from, to[..depth].to_vec(), meta.as_ref(), (depth == 1).then(|| origin.into()));
        }
    }

    fn dir(&mut self, from: PathBuf, to: Vec<String>, meta: Option<&Metadata>, origin: Option<String>) {
        let modified = meta.and_then(|m| m.modified().ok()).map_or_else(Time::now, Time::from);
        let created = meta.and_then(|m| m.created().ok()).map(Time::from);
        self.made.insert(to.clone());
        self.plan.items.push(Item { from, to, dir: true, size: 0, created, modified, read_only: false, origin, gone: vec![], web: None, note: None });
    }

    fn chosen_itself(&self, path: &Path) -> bool {
        self.include.iter().any(|p| below(path, p) && below(p, path))
    }

    /// The closest thing above that was checked or unchecked decides.
    fn unchecked(&self, path: &Path) -> Option<PathBuf> {
        let depth = |list: &[PathBuf]| list.iter().filter(|p| below(path, p)).max_by_key(|p| p.components().count()).cloned();
        let (yes, no) = (depth(&self.include), depth(&self.leave_out)?);
        let deeper = yes.is_none_or(|y| y.components().count() < no.components().count());
        deeper.then_some(no)
    }

    /// `out` is why everything in here is left out, if it is. It's still counted, so a person can see how much that is.
    fn folder(&mut self, path: &Path, to: &[String], out: Option<&Why>) -> io::Result<()> {
        if (self.stop)() {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "Stopped"));
        }
        let entries = match fs::read_dir(path) {
            Ok(e) => e,
            Err(e) => {
                if out.is_none() {
                    self.problem(path, e.to_string());
                }
                return Ok(());
            }
        };
        let mut entries: Vec<_> = entries.filter_map(|e| e.map_err(|e| self.problem(path, e.to_string())).ok()).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let from = e.path();
            let raw = e.file_name();
            let Some(n) = raw.to_str() else {
                self.problem(&from, "The name isn't valid text, so no other program could read it from the tape");
                continue;
            };
            // On Windows this comes with the listing, so it costs nothing.
            let meta = match e.metadata() {
                Ok(m) => m,
                Err(e) => {
                    self.problem(&from, e.to_string());
                    continue;
                }
            };
            let mut place = to.to_vec();
            place.push(n.into());
            // Something checked by itself inside a folder that's left out.
            let back = out.is_some() && self.chosen_itself(&from);
            let why = if back { None } else { out.cloned() }.or_else(|| self.why_not(&from, &place, &meta));
            if back && why.is_none() {
                self.above(&from, &place, "");
            }
            if meta.is_dir() && !meta.is_symlink() {
                if let Some(problem) = name::problem(n).filter(|_| why.is_none()) {
                    self.problem(&from, format!("The folder can't be stored: {problem}"));
                    continue;
                }
                if why.is_none() {
                    // The listing's date for a folder can be behind on Windows, so this asks the folder itself.
                    let meta = fs::metadata(&from).unwrap_or(meta);
                    self.dir(from.clone(), place.clone(), Some(&meta), None);
                }
                self.folder(&from, &place, why.as_ref())?;
            } else {
                self.file(from, n, place, &meta, why);
            }
        }
        Ok(())
    }

    fn why_not(&self, path: &Path, place: &[String], meta: &Metadata) -> Option<Why> {
        let name = place.last().map_or("", |n| n);
        if let Some(p) = self.unchecked(path) {
            return Some(Why::Unchecked(paths::plain(&p)));
        }
        if meta.is_symlink() {
            return Some(Why::Link);
        }
        // Somebody who checked exactly this wants it, whatever the rules say about its name.
        if self.chosen_itself(path) {
            return None;
        }
        let c = self.choice;
        let (hidden, system, cloud) = marks(name, meta);
        if c.skip_system && system {
            return Some(Why::System(name.into()));
        }
        if c.skip_hidden && hidden {
            return Some(Why::Hidden(name.into()));
        }
        if meta.is_dir() {
            let named = c.folder_names.iter().find(|p| fits(p, name)).map(|p| Why::FolderName(p.clone()));
            return named.or_else(|| whole_folder(name).filter(|t| self.types.iter().any(|x| x == t)).map(|t| Why::Type(t.into())));
        }
        if cloud {
            return Some(Why::OnlyInCloud);
        }
        if c.larger_than.is_some_and(|n| meta.len() > n) {
            return Some(Why::TooLarge);
        }
        if c.older_than.is_some_and(|limit| meta.modified().is_ok_and(|m| Time::from(m) < limit)) {
            return Some(Why::TooOld);
        }
        // Last, so the list of types only has files that are backed up when their type is checked.
        let t = type_at(place);
        self.types.contains(&t).then_some(Why::Type(t))
    }

    /// Adds what was chosen on the internet.
    fn online(&mut self) -> io::Result<()> {
        let texts = |list: &[PathBuf]| -> Vec<String> { list.iter().filter_map(|p| p.to_str().filter(|p| web::is_hub(p)).map(|p| p.trim_end_matches('/').to_string())).collect() };
        let links: Vec<String> = self.choice.include.iter().filter_map(|p| p.to_str().filter(|p| web::is_address(p) && !web::is_hub(p)).map(String::from)).collect();
        if links.is_empty() && !self.choice.include.iter().any(|p| web::is_web(p)) {
            return Ok(());
        }
        let source = self.choice.web.clone().ok_or_else(|| io::Error::other("Files from the internet can't be backed up here"))?;
        self.plan.web = Some(source.clone());
        let picks = Picks { yes: texts(&self.choice.include), no: texts(&self.choice.leave_out) };
        let mut repos: Vec<&str> = vec![];
        for p in &picks.yes {
            let (repo, _) = web::repo(p).ok_or_else(|| io::Error::other(format!("OpenLTO doesn't know what this address is: {p}")))?;
            repos.push(repo);
        }
        repos.sort_unstable();
        repos.dedup();
        for repo in repos {
            let listing = source.list(repo, self.stop)?;
            if (self.stop)() {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "Stopped"));
            }
            self.repo(repo, listing, &picks);
        }
        for address in links {
            let sum = self.choice.sums.get(&address).cloned().unwrap_or(Sum::Unknown);
            let file = source.link(&address, sum, self.stop)?;
            self.link(address, file);
        }
        Ok(())
    }

    /// One file, which goes where its address says. Rules don't apply: somebody chose exactly this one.
    fn link(&mut self, address: String, file: WebFile) {
        let names: Vec<String> = file.path.split('/').map(String::from).collect();
        if let Some((n, problem)) = names.iter().find_map(|n| Some((n, name::problem(n)?))) {
            self.plan.problems.push(Problem { path: address.into(), what: format!("It can't be stored: \"{n}\" {problem}") });
            return;
        }
        let site = web::place(&address).map(|p| p.1).unwrap_or_default();
        for depth in 1..names.len() {
            self.web_dir(&site, names[..depth].to_vec(), file.modified, None);
        }
        self.web_file(address, names, file);
    }

    fn web_dir(&mut self, site: &str, to: Vec<String>, modified: Time, note: Option<String>) {
        if self.made.insert(to.clone()) {
            let from = format!("{site}{}", to[1..].join("/"));
            let origin = (to.len() == 1).then(|| site.to_string());
            self.plan.items.push(Item { from: from.into(), to, dir: true, size: 0, created: None, modified, read_only: false, origin, gone: vec![], web: None, note });
        }
    }

    fn web_file(&mut self, address: String, to: Vec<String>, f: WebFile) {
        self.plan.types.entry(type_at(&to)).or_default().add(f.size);
        self.plan.total.add(f.size);
        let (size, modified, note) = (f.size, f.modified, Some(f.version.clone()));
        self.plan.items.push(Item { from: address.into(), to, dir: false, size, created: None, modified, read_only: false, origin: None, gone: vec![], web: Some(Arc::new(f)), note });
    }

    fn repo(&mut self, repo: &str, listing: Listing, picks: &Picks) {
        let Some((top, _)) = paths::on_tape(Path::new(repo)) else { return };
        let Listing { mut files, commit, modified } = listing;
        // The files of a folder stay together, and come before the folders in it.
        files.sort_by_cached_key(|f| {
            let mut names: Vec<(bool, String)> = f.path.split('/').map(|n| (true, n.to_string())).collect();
            if let Some(last) = names.last_mut() {
                last.0 = false;
            }
            names
        });
        for f in files {
            let whole = format!("{repo}/{}", f.path);
            let names: Vec<String> = f.path.split('/').map(String::from).collect();
            // It comes from somewhere else, and must not lead anywhere on a tape or a disk.
            if names.iter().any(|n| matches!(n.as_str(), "" | "." | "..")) {
                self.plan.problems.push(Problem { path: whole.into(), what: "Its name can't be used as a path".into() });
                continue;
            }
            let why = match picks.closest(&whole) {
                None => continue,
                Some((false, at)) => Some(Why::Unchecked(at.into())),
                // Rules don't apply to something somebody checked by itself.
                Some((true, at)) => self.why_not_online(&f, &names, repo, at),
            };
            let to = [&top[..], &names].concat();
            if let Some(why) = why {
                if matches!(why, Why::Type(_)) {
                    self.plan.types.entry(type_at(&to)).or_default().add(f.size);
                }
                self.plan.left_out.entry(why).or_default().add(f.size);
                continue;
            }
            if let Some((n, problem)) = names.iter().find_map(|n| Some((n, name::problem(n)?))) {
                self.plan.problems.push(Problem { path: whole.into(), what: format!("It can't be stored: \"{n}\" {problem}") });
                continue;
            }
            // The folders on the way there.
            for depth in 1..to.len() {
                self.web_dir(web::SITE, to[..depth].to_vec(), modified, (depth == top.len()).then(|| commit.clone()));
            }
            self.web_file(whole, to, f);
        }
    }

    /// `at` is what was checked that this file is in.
    fn why_not_online(&self, f: &WebFile, names: &[String], repo: &str, at: &str) -> Option<Why> {
        let (c, own) = (self.choice, at.strip_prefix(repo).unwrap_or_default().split('/').filter(|n| !n.is_empty()).count());
        if own == names.len() {
            return None;
        }
        if let Some(p) = names[own..names.len() - 1].iter().find_map(|n| c.folder_names.iter().find(|p| fits(p, n))) {
            return Some(Why::FolderName(p.clone()));
        }
        if c.larger_than.is_some_and(|n| f.size > n) {
            return Some(Why::TooLarge);
        }
        if c.older_than.is_some_and(|limit| f.modified < limit) {
            return Some(Why::TooOld);
        }
        let t = type_at(names);
        self.types.contains(&t).then_some(Why::Type(t))
    }

    fn file(&mut self, from: PathBuf, name: &str, to: Vec<String>, meta: &Metadata, why: Option<Why>) {
        if !meta.is_file() && !meta.is_symlink() {
            // Sockets, pipes and devices have no contents to keep.
            return;
        }
        let size = meta.len();
        if matches!(why, None | Some(Why::Type(_))) {
            self.plan.types.entry(type_at(&to)).or_default().add(size);
        }
        if let Some(why) = why {
            self.plan.left_out.entry(why).or_default().add(size);
            return;
        }
        if let Some(problem) = name::problem(name) {
            return self.problem(&from, format!("It can't be stored: {problem}"));
        }
        self.plan.total.add(size);
        let modified = meta.modified().map_or_else(|_| Time::now(), Time::from);
        let created = meta.created().ok().map(Time::from);
        self.plan.items.push(Item { from, to, dir: false, size, created, modified, read_only: meta.permissions().readonly(), origin: None, gone: vec![], web: None, note: None });
    }
}

/// Whether Windows made this for itself, as it did the Recycle Bin. It marks those both hidden and system, and Explorer goes
/// by both marks too. "System" alone says nothing: Lightroom marks the folders next to its catalogs that way, with a
/// person's edits in them, and Windows any folder that got an icon of its own.
#[cfg(windows)]
pub fn made_by_windows(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    const HIDDEN_AND_SYSTEM: u32 = 0x2 | 0x4;
    meta.file_attributes() & HIDDEN_AND_SYSTEM == HIDDEN_AND_SYSTEM
}

#[cfg(not(windows))]
pub fn made_by_windows(_: &Metadata) -> bool {
    false
}

/// What was checked and unchecked on Hugging Face.
struct Picks {
    yes: Vec<String>,
    no: Vec<String>,
}

impl Picks {
    /// The closest thing above that was checked or unchecked, and which it was.
    fn closest(&self, path: &str) -> Option<(bool, &str)> {
        let all = self.yes.iter().map(|p| (true, p)).chain(self.no.iter().map(|p| (false, p)));
        all.filter(|(_, p)| web::within(path, p)).max_by_key(|(yes, p)| (p.len(), *yes)).map(|(yes, p)| (yes, p.as_str()))
    }
}

/// Hidden, system, and only in the cloud.
#[cfg(windows)]
fn marks(_: &str, meta: &Metadata) -> (bool, bool, bool) {
    use std::os::windows::fs::MetadataExt as _;
    const HIDDEN: u32 = 0x2;
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    let a = meta.file_attributes();
    (a & HIDDEN != 0, made_by_windows(meta), a & (OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS) != 0)
}

#[cfg(not(windows))]
fn marks(name: &str, _: &Metadata) -> (bool, bool, bool) {
    (name.starts_with('.'), false, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_and_types() {
        for (p, n, yes) in [("node_modules", "Node_Modules", true), ("*.lrdata", "Main Previews.lrdata", true), ("*.lrdata", "lrdata", false), ("a*b*c", "aXbYbZc", true), ("a?c", "ac", false), ("*", "", true), ("", "x", false)] {
            assert_eq!(fits(p, n), yes, "{p} {n}");
        }
        for (n, t) in [("A.JPG", ".jpg"), (".gitignore", "No type"), ("x.", "No type"), ("Mr. Smith", "No type"), ("a.tar.gz", ".gz")] {
            assert_eq!(file_type(n), t);
        }
        for (n, t) in [("Trip Previews.lrdata", Some(".lrdata")), ("Trip.LRCAT-DATA", Some(".lrcat-data")), (".lrdata", None), ("Trip.lrcat", None), ("ü", None), ("日本語日本語", None)] {
            assert_eq!(whole_folder(n), t, "{n}");
        }
    }
}
