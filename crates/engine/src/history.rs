//! Backups that only hold what's new or changed since the one before, and what the folders looked like at each of them.
//!
//! Such a backup says in its folder on tape which one it continues. A folder in it lists the names that are gone from it.
//! Both are in the tape's own list of files, so every computer that reads the tape knows them. Laid over each other from
//! the oldest to the newest, the backups give the folders as they were.

use crate::backup::{refs, ORIGIN, TOP};
use crate::choose::{Amount, Item, Plan};
use crate::paths;
use crate::web::NOTE;
use openlto_ltfs::index::Xattr;
use openlto_ltfs::{name, Dir, Entry, Index, Time};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

/// On a backup's folder: the backup it continues.
pub const BASED_ON: &str = "openlto.based-on";
/// On any folder in a backup: the names that aren't in it anymore. More of them go in "openlto.gone.2" and so on, because
/// the standard LTFS program can't show attributes above 4,096 bytes.
const GONE: &str = "openlto.gone";
const LONGEST_NOTE: usize = 4000;

/// A backup that another one continues.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Base {
    /// The number LTFS gave the tape when it was formatted. Erasing the tape changes it.
    pub volume: String,
    pub serial: String,
    /// What the tape is called.
    pub tape: String,
    /// Where the backup is on that tape.
    pub path: String,
    /// The state the tape was in when this was looked up. Not written to the tape.
    #[serde(skip)]
    pub generation: u64,
}

impl Base {
    pub fn new(tape: &Index, serial: &str, run: &[&str]) -> Base {
        Base { volume: tape.uuid.clone(), serial: serial.into(), tape: tape.name.clone(), path: run.join("/"), generation: tape.generation }
    }

    pub(crate) fn note(&self) -> Xattr {
        Xattr { key: BASED_ON.into(), value: serde_json::to_vec(self).unwrap_or_default() }
    }
}

/// The backup this one continues, if it doesn't hold everything itself.
pub fn based_on(run: &Dir) -> Option<Base> {
    let note = run.xattrs.iter().find(|x| x.key == BASED_ON)?;
    // One that can't be read still says that something is missing.
    Some(serde_json::from_slice(&note.value).unwrap_or(Base { volume: String::new(), serial: String::new(), tape: String::new(), path: String::new(), generation: 0 }))
}

/// The newest backup of a job on a tape.
pub fn newest(tape: &Index, job: &str) -> Option<Vec<String>> {
    let job = crate::backup::job_folder(job)?;
    let Some(Entry::Dir(runs)) = tape.find(&[TOP, &job]) else { return None };
    let runs = runs.entries.iter().filter_map(|(n, e)| if let Entry::Dir(d) = e { Some((d.times.created, n)) } else { None });
    runs.max().map(|(_, n)| vec![TOP.into(), job.clone(), n.clone()])
}

pub(crate) fn gone_notes(names: &[String]) -> Vec<Xattr> {
    let (mut notes, mut list, mut long) = (vec![], vec![], 0);
    let mut put = |list: &mut Vec<&String>| {
        let key = if notes.is_empty() { GONE.into() } else { format!("{GONE}.{}", notes.len() + 1) };
        notes.push(Xattr { key, value: serde_json::to_vec(&std::mem::take(list)).unwrap_or_default() });
    };
    for n in names {
        let more = serde_json::to_string(n).map_or(0, |s| s.len()) + 1;
        if long + more > LONGEST_NOTE && !list.is_empty() {
            put(&mut list);
            long = 0;
        }
        list.push(n);
        long += more;
    }
    if !list.is_empty() {
        put(&mut list);
    }
    notes
}

fn gone_in(dir: &Dir) -> impl Iterator<Item = String> + '_ {
    let notes = dir.xattrs.iter().filter(|x| x.key.strip_prefix(GONE).is_some_and(|r| r.is_empty() || r.starts_with('.')));
    notes.flat_map(|x| serde_json::from_slice::<Vec<String>>(&x.value).unwrap_or_default())
}

/// A backup, and the tape it's on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub volume: String,
    pub path: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum Kept {
    File {
        /// Which of the history's runs holds it. It has the same place in there as in the whole.
        run: usize,
        length: u64,
        modified: Time,
        /// The checksum it has on Hugging Face, if it came from there.
        web: Option<String>,
    },
    Folder(Folder),
}

#[derive(Debug, Clone, Default)]
pub struct Folder {
    /// The newest run that has something about it.
    pub run: usize,
    pub modified: Time,
    /// For a drive or share: what it was called on disk.
    pub origin: Option<String>,
    pub inside: BTreeMap<String, Kept>,
}

impl Kept {
    pub fn amount(&self) -> Amount {
        match self {
            Kept::File { length, .. } => Amount { files: 1, bytes: *length },
            Kept::Folder(f) => f.amount(),
        }
    }
}

impl Folder {
    pub fn amount(&self) -> Amount {
        self.inside.values().map(Kept::amount).fold(Amount::default(), |a, b| Amount { files: a.files + b.files, bytes: a.bytes + b.bytes })
    }

    /// Something in it, by the names on the way there.
    pub fn find<S: AsRef<str>>(&self, path: &[S]) -> Option<&Kept> {
        let (last, way) = path.split_last()?;
        let mut folder = self;
        for n in way {
            match folder.inside.get(n.as_ref())? {
                Kept::Folder(f) => folder = f,
                Kept::File { .. } => return None,
            }
        }
        folder.inside.get(last.as_ref())
    }

    /// Puts a newer backup's folder on top of this one.
    fn cover(&mut self, dir: &Dir, run: usize) {
        (self.run, self.modified) = (run, dir.times.modified);
        self.origin = dir.xattrs.iter().find(|x| x.key == ORIGIN).map(|x| String::from_utf8_lossy(&x.value).into_owned()).or(self.origin.take());
        for name in gone_in(dir) {
            self.inside.remove(&name);
        }
        for (name, entry) in &dir.entries {
            match entry {
                Entry::File(f) => {
                    self.inside.insert(name.clone(), Kept::File { run, length: f.length, modified: f.times.modified, web: f.xattrs.iter().find(|x| x.key == NOTE).map(|x| String::from_utf8_lossy(&x.value).into_owned()) });
                }
                Entry::Dir(d) => match self.inside.get_mut(name) {
                    Some(Kept::Folder(old)) => old.cover(d, run),
                    _ => {
                        let mut new = Folder::default();
                        new.cover(d, run);
                        self.inside.insert(name.clone(), Kept::Folder(new));
                    }
                },
            }
        }
    }
}

/// Everything as it was at one backup.
#[derive(Debug, Clone, Default)]
pub struct History {
    /// The backups that hold the files, the oldest first.
    pub runs: Vec<Run>,
    /// Where it goes on, if that isn't on any of the tapes. Files that are only there aren't in `files`.
    pub missing: Option<Base>,
    pub files: Folder,
}

impl History {
    /// `tapes` are the lists of files of the tapes that are known. Nothing if there's no such backup.
    pub fn of(tapes: &[&Index], volume: &str, run: &[&str]) -> Option<History> {
        let mut chain: Vec<(Run, &Dir)> = vec![];
        let mut missing = None;
        let mut next = Base { volume: volume.into(), serial: String::new(), tape: String::new(), path: run.join("/"), generation: 0 };
        loop {
            // The same name can be written in two ways, and has to be known again in either.
            let path: Vec<String> = next.path.split('/').map(name::tidy).collect();
            let found = tapes.iter().find(|t| t.uuid == next.volume).and_then(|t| t.find(&refs(&path)));
            let known = chain.iter().any(|(r, _)| r.volume == next.volume && r.path == path);
            // No tape that OpenLTO wrote goes round in circles, but tapes can come from anywhere.
            let Some(Entry::Dir(d)) = found.filter(|_| !known) else {
                missing = Some(next);
                break;
            };
            chain.push((Run { volume: next.volume.clone(), path }, d));
            match based_on(d) {
                Some(b) => next = b,
                None => break,
            }
        }
        if chain.is_empty() {
            return None;
        }
        chain.reverse();
        let mut files = Folder::default();
        for (n, (_, dir)) in chain.iter().enumerate() {
            files.cover(dir, n);
        }
        Some(History { runs: chain.into_iter().map(|c| c.0).collect(), missing, files })
    }

    /// Where a file really is: the tape, and its path there. `inside` is its place in the backup.
    pub fn place<S: AsRef<str>>(&self, run: usize, inside: &[S]) -> (&str, Vec<String>) {
        let r = &self.runs[run];
        (&r.volume, r.path.iter().cloned().chain(inside.iter().map(|n| n.as_ref().to_string())).collect())
    }
}

/// Files that turned out to be damaged: the tape's volume, and the path on it.
pub type Damaged = HashSet<(String, String)>;

/// What a backup would write, compared with the one before.
#[derive(Debug, Clone, Default)]
pub struct Changes {
    pub new_or_changed: Amount,
    pub unchanged: Amount,
    pub gone: Amount,
    /// Whether another backup would say nothing the last one doesn't. A folder's date alone isn't worth one.
    pub nothing: bool,
    /// For each item in the plan, whether it goes on the tape.
    keep: Vec<bool>,
    /// The names that are gone, by the folder they were in.
    names: HashMap<Vec<String>, Vec<String>>,
    /// Folders that aren't in the plan, but have to say what's gone from them.
    extra: Vec<Item>,
}

impl Changes {
    /// Whether this item of the plan goes on the tape.
    pub fn writes(&self, item: usize) -> bool {
        self.keep.get(item).copied().unwrap_or(false)
    }
}

fn starts_with(path: &[String], top: &[String]) -> bool {
    // A chosen place that doesn't exist right now has the name somebody typed.
    let same = |a: &String, b: &String| a == b || cfg!(windows) && a.to_lowercase() == b.to_lowercase();
    path.len() >= top.len() && path.iter().zip(top).all(|(a, b)| same(a, b))
}

impl Plan {
    /// A file counts as changed if its size or its date is different. One on Hugging Face goes by its checksum there.
    pub fn compare(&self, before: &History, damaged: &Damaged) -> Changes {
        let mut c = Changes { keep: vec![false; self.items.len()], nothing: true, ..Changes::default() };
        // What's in the plan again, and whether to look inside for things that are gone.
        let mut seen: HashMap<*const Kept, bool> = HashMap::new();
        for (i, item) in self.items.iter().enumerate() {
            let old = before.files.find(&item.to);
            if let Some(k) = old {
                seen.insert(k, item.dir && matches!(k, Kept::Folder(_)));
            }
            c.keep[i] = match old {
                Some(Kept::Folder(f)) if item.dir => f.modified != item.modified,
                Some(Kept::File { run, length, modified, web }) if !item.dir => {
                    let bad = !damaged.is_empty() && {
                        let (volume, path) = before.place(*run, &item.to);
                        damaged.contains(&(volume.to_string(), path.join("/")))
                    };
                    let changed = if item.web.is_some() { *web != item.note } else { *modified != item.modified };
                    *length != item.size || changed || bad
                }
                _ => true,
            };
            c.nothing &= !c.keep[i] || item.dir && matches!(old, Some(Kept::Folder(_)));
            if !item.dir {
                let sum = if c.keep[i] { &mut c.new_or_changed } else { &mut c.unchanged };
                sum.add(item.size);
            }
        }
        // Something that couldn't be read, or is on a disk that isn't connected, isn't gone.
        let unsure: Vec<Vec<String>> = self.problems.iter().filter_map(|p| Some(paths::on_tape(&p.path)?.0.iter().map(|n| name::tidy(n)).collect())).collect();
        gone(&before.files, &mut vec![], &seen, &unsure, &mut c);
        c.nothing &= c.names.is_empty();

        let mut needed: HashSet<&[String]> = c.names.keys().map(Vec::as_slice).collect();
        let planned: HashSet<&[String]> = if unsure.is_empty() { HashSet::new() } else { self.items.iter().filter(|i| i.dir).map(|i| &i.to[..]).collect() };
        let mut extra: BTreeMap<&[String], Item> = BTreeMap::new();
        if !unsure.is_empty() {
            for path in c.names.keys() {
                for depth in 1..=path.len() {
                    let to = &path[..depth];
                    let Some(Kept::Folder(f)) = before.files.find(to).filter(|_| !planned.contains(to)) else { continue };
                    extra.insert(to, Item { from: to.iter().collect::<PathBuf>(), to: to.to_vec(), dir: true, size: 0, created: None, modified: f.modified, read_only: false, origin: f.origin.clone(), gone: vec![], web: None, note: None });
                    needed.insert(&path[..depth - 1]);
                }
            }
        }
        // Going backward, everything in a folder comes before the folder itself.
        for (i, item) in self.items.iter().enumerate().rev() {
            c.keep[i] |= item.dir && needed.contains(&item.to[..]);
            if c.keep[i] {
                needed.insert(&item.to[..item.to.len() - 1]);
            }
        }
        drop(needed);
        let extra = extra.into_values().collect();
        c.extra = extra;
        c
    }

    /// Leaves only what's new or changed since the backup in `base`, and what has to be said about what's gone.
    pub fn since(mut self, before: &History, damaged: &Damaged, base: Base) -> Plan {
        let mut c = self.compare(before, damaged);
        let mut keep = std::mem::take(&mut c.keep).into_iter();
        self.items.retain(|_| keep.next().unwrap_or(true));
        // Shorter paths come first in there, so each folder comes before those in it.
        self.items.append(&mut c.extra);
        self.gone = c.names.remove(&[][..]).unwrap_or_default();
        if !c.names.is_empty() {
            for item in self.items.iter_mut().filter(|i| i.dir) {
                item.gone = c.names.remove(&item.to).unwrap_or_default();
            }
        }
        (self.total, self.unchanged, self.removed, self.nothing_new, self.base) = (c.new_or_changed, c.unchanged, c.gone, c.nothing, Some(base));
        self
    }
}

fn gone(folder: &Folder, path: &mut Vec<String>, seen: &HashMap<*const Kept, bool>, unsure: &[Vec<String>], c: &mut Changes) {
    for (name, k) in &folder.inside {
        path.push(name.clone());
        let inside = match seen.get(&std::ptr::from_ref(k)) {
            Some(inside) => *inside,
            None if unsure.iter().any(|u| starts_with(path, u)) => false,
            // Only something in it isn't sure. The rest is gone.
            None if unsure.iter().any(|u| starts_with(u, path)) => true,
            None => {
                let a = k.amount();
                (c.gone.files, c.gone.bytes) = (c.gone.files + a.files, c.gone.bytes + a.bytes);
                c.names.entry(path[..path.len() - 1].to_vec()).or_default().push(name.clone());
                false
            }
        };
        if let Kept::Folder(f) = k {
            if inside {
                gone(f, path, seen, unsure, c);
            }
        }
        path.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lists_of_names_are_split() {
        assert!(gone_notes(&[]).is_empty());
        let names: Vec<String> = (0..500).map(|n| format!("{n} {}", "Ünï \"quoted\" ".repeat(n % 20))).collect();
        let notes = gone_notes(&names);
        assert!(notes.len() > 5 && notes.iter().all(|x| x.value.len() <= 4096));
        assert_eq!((notes[0].key.as_str(), notes[1].key.as_str()), ("openlto.gone", "openlto.gone.2"));
        let mut d = Dir::default();
        d.xattrs = notes;
        d.xattrs.push(Xattr { key: "openlto.goner".into(), value: b"[\"x\"]".to_vec() });
        assert_eq!(gone_in(&d).collect::<Vec<_>>(), names);
    }

    #[test]
    fn a_tape_that_goes_round_in_circles() {
        let mut tape = Index::new("u", "Odd");
        let base = Base::new(&tape, "S", &[TOP, "J", "1"]);
        let mut run = Dir::default();
        run.xattrs = vec![base.note()];
        let mut job = Dir::default();
        job.entries.insert("1".into(), Entry::Dir(run));
        let mut top = Dir::default();
        top.entries.insert("J".into(), Entry::Dir(job));
        tape.root.entries.insert(TOP.into(), Entry::Dir(top));
        let h = History::of(&[&tape], "u", &[TOP, "J", "1"]).unwrap();
        assert_eq!((h.runs.len(), h.missing.is_some()), (1, true));
        assert!(History::of(&[&tape], "u", &[TOP, "J", "2"]).is_none());
    }

    /// A backup that continues itself, under a name written the way a Mac does.
    #[test]
    fn round_in_circles() {
        let path = "OpenLTO/Cafe\u{301}/run";
        let mut index = Index::new("31278ec1-4569-46bf-abb5-3740b3921b39", "T");
        let mut run = Dir::new(3, Default::default());
        run.xattrs.push(Base { volume: index.uuid.clone(), serial: "S".into(), tape: "T".into(), path: path.into(), generation: 0 }.note());
        let mut inside = Entry::Dir(run);
        for n in ["run", "Caf\u{e9}", TOP] {
            let mut d = Dir::new(2, Default::default());
            d.entries.insert(n.into(), inside);
            inside = Entry::Dir(d);
        }
        let Entry::Dir(root) = inside else { unreachable!() };
        index.root = root;
        let h = History::of(&[&index], &index.uuid, &path.split('/').collect::<Vec<_>>()).unwrap();
        assert!(h.runs.len() == 1 && h.missing.is_some());
    }
}
