//! Adds up what was chosen, in the background, starting over whenever the choice changes.

use crate::{lock, say};
use openlto_engine::history::{Changes, Damaged};
use openlto_engine::web::is_hub;
use openlto_engine::{choose::Amount, paths, Choice, History, Plan, Why};
use serde_json::{json, Value};
use openlto_engine::shrink::{self, Guess};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
pub struct Scan {
    /// The number of the newest one. An older one that's still going notices and gives up.
    newest: AtomicU64,
    /// Folders looked through so far.
    folders: AtomicU64,
    result: Mutex<Option<Finished>>,
    /// How far what was added up shrinks: which one that was, and the backup it was compared with.
    guess: Mutex<Vec<(u64, String, Guess)>>,
}

struct Finished {
    id: u64,
    plan: Result<Arc<Plan>, String>,
    /// How much of each folder goes on the tape, with everything in it.
    sizes: HashMap<String, Amount>,
}

impl Scan {
    pub fn begin(self: &Arc<Self>, choice: Choice) -> u64 {
        let id = self.newest.fetch_add(1, Ordering::SeqCst) + 1;
        self.folders.store(0, Ordering::Relaxed);
        let me = self.clone();
        std::thread::spawn(move || {
            let outdated = || me.newest.load(Ordering::SeqCst) != id;
            // Whatever happens, the window has to hear that it's over.
            let work = std::panic::AssertUnwindSafe(|| Plan::make(&choice, &|| {
                me.folders.fetch_add(1, Ordering::Relaxed);
                outdated()
            }));
            let plan = std::panic::catch_unwind(work).unwrap_or_else(|_| Err(std::io::Error::other("OpenLTO made a mistake while adding this up. This is a bug")));
            if outdated() {
                return;
            }
            let plan = plan.map(Arc::new).map_err(say);
            let sizes = plan.as_ref().map(|p| add_up(p)).unwrap_or_default();
            let mut result = lock(&me.result);
            if !outdated() {
                *result = Some(Finished { id, plan, sizes });
            }
        });
        id
    }

    pub fn state(&self) -> Value {
        let result = lock(&self.result);
        let newest = self.newest.load(Ordering::SeqCst);
        let Some(done) = result.as_ref().filter(|r| r.id == newest) else {
            return json!({ "id": newest, "busy": true, "folders": self.folders.load(Ordering::Relaxed) });
        };
        let plan = match &done.plan {
            Ok(p) => p,
            Err(e) => return json!({ "id": newest, "busy": false, "error": e }),
        };
        let amount = |a: &Amount| json!({ "files": a.files, "bytes": a.bytes });
        // Hidden files can have thousands of names.
        const MOST: usize = 200;
        let mut out: Vec<_> = plan.left_out.iter().collect();
        out.sort_by_key(|(_, a)| std::cmp::Reverse((a.bytes, a.files)));
        let all_out = out.iter().fold(Amount::default(), |s, (_, a)| Amount { files: s.files + a.files, bytes: s.bytes + a.bytes });
        let left_out: Vec<Value> = out.iter().take(MOST).map(|(why, a)| json!({ "what": why.to_string(), "why": reason(why), "amount": amount(a) })).collect();
        let types: Vec<Value> = plan.types.iter().map(|(t, a)| json!({ "type": t, "amount": amount(a) })).collect();
        json!({
            "id": newest, "busy": false, "total": amount(&plan.total), "left_out": left_out, "all_out": amount(&all_out), "more_out": out.len().saturating_sub(MOST), "types": types,
            "problems": plan.problems.iter().take(200).map(|p| json!({ "path": p.path, "what": say(&p.what) })).collect::<Vec<_>>(),
            "problem_count": plan.problems.len(),
        })
    }

    /// What's different from a backup, once everything has been added up.
    pub fn compare(&self, before: &History, damaged: &Damaged) -> Option<Changes> {
        let plan = lock(&self.result).as_ref().filter(|r| r.id == self.newest.load(Ordering::SeqCst))?.plan.clone().ok()?;
        Some(plan.compare(before, damaged))
    }

    /// How much room it takes on a real tape, or only what's different from a backup, whose place is `than`. It reads
    /// pieces of the files, which takes a few seconds at most. Nothing if it doesn't know.
    pub fn guess(&self, before: Option<(&str, &History, &Damaged)>) -> Value {
        let id = self.newest.load(Ordering::SeqCst);
        let Some(plan) = lock(&self.result).as_ref().filter(|r| r.id == id).and_then(|r| r.plan.clone().ok()) else { return Value::Null };
        let changes = before.map(|(_, history, damaged)| plan.compare(history, damaged));
        let bytes = changes.as_ref().map_or(plan.total.bytes, |c| c.new_or_changed.bytes);
        let than = before.map_or("", |b| b.0).to_string();
        let known = lock(&self.guess).iter().find(|(i, t, _)| *i == id && *t == than).map(|g| g.2);
        let guess = known.or_else(|| {
            let files = plan.items.iter().enumerate().filter(|(n, _)| changes.as_ref().is_none_or(|c| c.writes(*n))).map(|(_, i)| i);
            shrink::guess_items(files, Duration::from_secs(6), &|| self.newest.load(Ordering::SeqCst) != id)
        });
        let Some(g) = guess else { return Value::Null };
        if known.is_none() {
            let mut all = lock(&self.guess);
            all.retain(|(i, ..)| *i == id);
            all.push((id, than, g));
        }
        json!({ "bytes": (bytes as f64 * g.share) as u64, "most": (bytes as f64 * g.most) as u64 })
    }

    pub fn sizes(&self, paths: &[String]) -> Value {
        let result = lock(&self.result);
        let Some(done) = result.as_ref() else { return json!({}) };
        paths.iter().filter_map(|p| done.sizes.get(p).map(|a| (p.clone(), json!({ "files": a.files, "bytes": a.bytes })))).collect::<serde_json::Map<_, _>>().into()
    }

    /// Files and folders by name, among those that go on the tape.
    pub fn find(&self, text: &str) -> Value {
        const MOST: usize = 200;
        let text = text.trim().to_lowercase();
        let result = lock(&self.result);
        let Some(Ok(plan)) = result.as_ref().map(|r| &r.plan) else { return json!({ "hits": [], "count": 0 }) };
        let (mut hits, mut count) = (vec![], 0);
        for i in &plan.items {
            let Some(name) = i.to.last().filter(|n| n.to_lowercase().contains(&text)) else { continue };
            count += 1;
            if hits.len() < MOST {
                hits.push(json!({ "name": name, "path": paths::plain(&i.from), "file": !i.dir, "size": i.size }));
            }
        }
        json!({ "hits": hits, "count": count })
    }
}

fn reason(why: &Why) -> &'static str {
    match why {
        Why::Unchecked(_) => "You unchecked it",
        Why::FolderName(_) => "Folder name",
        Why::Type(_) => "File type",
        Why::TooLarge => "File size",
        Why::TooOld => "Date",
        Why::Hidden(_) => "Hidden",
        Why::System(_) => "System file",
        Why::Link => "Not followed",
        Why::OnlyInCloud => "Not on this computer",
    }
}

fn add_up(plan: &Plan) -> HashMap<String, Amount> {
    // Folders come before what's in them, so going backward, each one is complete before it's added to the one above.
    let mut by_place: HashMap<&[String], Amount> = HashMap::new();
    let mut sizes = HashMap::new();
    for i in plan.items.iter().rev() {
        let own = if i.dir { by_place.remove(&i.to[..]).unwrap_or_default() } else { Amount { files: 1, bytes: i.size } };
        // A link stands at the top, like a folder.
        if i.dir || i.web.is_some() && !i.from.to_str().is_some_and(is_hub) {
            sizes.insert(paths::plain(&i.from).display().to_string(), own);
        }
        if i.to.len() > 1 {
            let above = by_place.entry(&i.to[..i.to.len() - 1]).or_default();
            (above.files, above.bytes) = (above.files + own.files, above.bytes + own.bytes);
        }
    }
    sizes
}
