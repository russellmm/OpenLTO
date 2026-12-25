//! Which files on the computer could be deleted, because they're safe on tape: this very version, on two real tapes, and
//! verified on both. OpenLTO only says so. It never deletes any of them.

use crate::catalog::{Catalog, OnTape};
use crate::library::Library;
use crate::{lock, say, Answer};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

/// How a file is doing, the safest first. The window knows them by these numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    Safe,
    /// On two tapes, but not read back from both.
    NotVerified,
    OneTape,
    /// Only older or newer versions are on tape.
    OtherVersion,
    NotOnTape,
}

const STATES: usize = 5;
const MOST_SHOWN: usize = 500;

struct Found {
    /// Below the folder that was chosen.
    path: String,
    size: u64,
    state: State,
}

/// What came of one request.
struct Looked {
    id: u64,
    folder: PathBuf,
    found: Answer<Vec<Found>>,
}

impl Safe {
    /// Gives up on what it's looking for.
    pub fn stop(&self) {
        *lock(&self.result) = None;
        self.stopped.store(self.newest.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
    }
}

#[derive(Default)]
pub struct Safe {
    newest: AtomicU64,
    seen: AtomicU64,
    /// This one was never begun, only the one before it ended.
    stopped: AtomicU64,
    result: Mutex<Option<Looked>>,
}

/// Every file in a folder. Links aren't followed: deleting a link deletes nothing.
fn walk(top: &Path, stop: &dyn Fn() -> bool, each: &mut dyn FnMut(PathBuf, std::fs::Metadata)) -> std::io::Result<()> {
    let mut open = vec![std::fs::read_dir(top)?];
    while let Some(dir) = open.last_mut() {
        if stop() {
            return Ok(());
        }
        let Some(e) = dir.next() else {
            open.pop();
            continue;
        };
        let Ok(e) = e else { continue };
        // Of the entry itself, and not of what a link leads to.
        let Ok(m) = e.metadata() else { continue };
        if m.is_dir() {
            if let Ok(d) = std::fs::read_dir(e.path()) {
                open.push(d);
            }
        } else if m.is_file() {
            each(e.path(), m);
        }
    }
    Ok(())
}

/// The way folders are compared: Windows doesn't tell upper case from lower case.
pub fn fold(path: &str) -> String {
    if cfg!(windows) { path.to_lowercase() } else { path.into() }
}

fn judge(size: u64, modified: i64, copies: Option<&Vec<OnTape>>, verified: &dyn Fn(&str, &str, i64) -> bool) -> State {
    let Some(copies) = copies.filter(|c| !c.is_empty()) else { return State::NotOnTape };
    let same: Vec<&OnTape> = copies.iter().filter(|c| c.size as u64 == size && c.modified == modified).collect();
    if same.is_empty() {
        return State::OtherVersion;
    }
    let tapes: HashSet<&str> = same.iter().map(|c| c.tape.as_str()).collect();
    if tapes.len() < 2 {
        return State::OneTape;
    }
    let sure: HashSet<&str> = same.iter().filter(|c| verified(&c.tape, &c.run, c.made)).map(|c| c.tape.as_str()).collect();
    if sure.len() < 2 { State::NotVerified } else { State::Safe }
}

impl Safe {
    /// Looks through a folder in the background. A newer request ends an older one.
    pub fn begin(self: &Arc<Self>, folder: &str, catalog: &Arc<Catalog>, library: &Arc<Library>) -> Answer<u64> {
        let folder = PathBuf::from(folder.trim());
        if !folder.is_absolute() {
            return Err("Choose a folder, with its full path.".into());
        }
        std::fs::read_dir(&folder).map_err(|e| format!("That folder can't be opened: {e}."))?;
        let id = self.newest.fetch_add(1, Ordering::SeqCst) + 1;
        self.seen.store(0, Ordering::SeqCst);
        let (me, catalog, library) = (self.clone(), catalog.clone(), library.clone());
        std::thread::spawn(move || {
            let outdated = || me.newest.load(Ordering::SeqCst) != id;
            // What's on the tapes has to be up to date first.
            catalog.refresh(&library);
            while catalog.busy() && !outdated() {
                std::thread::sleep(Duration::from_millis(50));
            }
            let r = me.look(&folder, &catalog, &library, &outdated);
            if !outdated() {
                *lock(&me.result) = Some(Looked { id, folder, found: r });
            }
        });
        Ok(id)
    }

    fn look(&self, folder: &Path, catalog: &Catalog, library: &Library, stop: &dyn Fn() -> bool) -> Answer<Vec<Found>> {
        let on_tape: HashMap<String, Vec<OnTape>> = catalog.below(&folder.display().to_string())?;
        let known = library.verified_runs();
        let verified = |tape: &str, run: &str, made: i64| known.runs.contains(&(tape.to_string(), run.to_string())) || known.whole.get(tape).is_some_and(|t| *t >= made);
        let mut all = vec![];
        walk(folder, stop, &mut |path, m| {
            self.seen.fetch_add(1, Ordering::Relaxed);
            let modified = m.modified().map_or(0, |t| t.duration_since(UNIX_EPOCH).map_or_else(|e| -(e.duration().as_secs() as i64), |d| d.as_secs() as i64));
            let state = judge(m.len(), modified, on_tape.get(&fold(&path.display().to_string())), &verified);
            let below = path.strip_prefix(folder).unwrap_or(&path).display().to_string();
            all.push(Found { path: below, size: m.len(), state });
        }).map_err(say)?;
        all.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(all)
    }

    /// What was found in a folder below the chosen one, one line for each folder and file in it.
    pub fn state(&self, below: &str) -> Value {
        let newest = self.newest.load(Ordering::SeqCst);
        let result = lock(&self.result);
        if newest == self.stopped.load(Ordering::SeqCst) {
            // As if nobody had asked for anything yet.
            return json!({ "id": 0, "busy": false, "seen": 0 });
        }
        let Some(Looked { folder, found, .. }) = result.as_ref().filter(|r| r.id == newest) else {
            return json!({ "id": newest, "busy": newest > 0, "seen": self.seen.load(Ordering::Relaxed) });
        };
        let found = match found {
            Ok(f) => f,
            Err(e) => return json!({ "id": newest, "busy": false, "error": e }),
        };
        type Sums = [(u64, u64); STATES];
        let add = |s: &mut Sums, f: &Found| {
            let at = &mut s[f.state as usize];
            *at = (at.0 + 1, at.1 + f.size);
        };
        let slash = std::path::MAIN_SEPARATOR;
        let prefix = if below.is_empty() { String::new() } else { format!("{below}{slash}") };
        let (mut all, mut here) = (Sums::default(), Sums::default());
        let mut folders: BTreeMap<String, Sums> = BTreeMap::new();
        let (mut files, mut count) = (vec![], 0);
        for f in found {
            add(&mut all, f);
            let Some(rest) = f.path.strip_prefix(&prefix) else { continue };
            add(&mut here, f);
            match rest.split_once(slash) {
                Some((name, _)) => add(folders.entry(name.into()).or_default(), f),
                None => {
                    count += 1;
                    if files.len() < MOST_SHOWN {
                        files.push(json!({ "name": rest, "size": f.size, "state": f.state as u8 }));
                    }
                }
            }
        }
        let sums = |s: &Sums| json!(s.iter().map(|(files, bytes)| json!({ "files": files, "bytes": bytes })).collect::<Vec<_>>());
        json!({
            "id": newest, "busy": false, "folder": folder, "below": below, "all": sums(&all), "here": sums(&here), "files": files, "file_count": count,
            "folders": folders.iter().map(|(name, s)| json!({ "name": name, "sums": sums(s) })).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_two_verified_copies_of_this_version_count() {
        let c = |tape: &str, size, modified| OnTape { tape: tape.into(), run: format!("run on {tape}"), made: 100, size, modified };
        let state = |copies: &[OnTape], sure: &[&str]| judge(10, 5, Some(&copies.to_vec()), &|tape, _, _| sure.contains(&tape));
        assert_eq!(judge(10, 5, None, &|_, _, _| true), State::NotOnTape);
        assert_eq!(state(&[c("A", 10, 5), c("B", 10, 5)], &["A", "B"]), State::Safe);
        assert_eq!(state(&[c("A", 10, 5), c("B", 10, 5)], &["A"]), State::NotVerified);
        // Twice on the same tape is one tape.
        assert_eq!(state(&[c("A", 10, 5), c("A", 10, 5)], &["A"]), State::OneTape);
        // Another date or size is another version.
        assert_eq!(state(&[c("A", 10, 5), c("B", 10, 4)], &["A", "B"]), State::OneTape);
        assert_eq!(state(&[c("A", 11, 5), c("B", 10, 4)], &["A", "B"]), State::OtherVersion);
        // Three copies, two of them verified.
        assert_eq!(state(&[c("A", 10, 5), c("B", 10, 5), c("C", 10, 5)], &["A", "C"]), State::Safe);
    }
}
