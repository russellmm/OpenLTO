//! How each tape does over the years: what the drive counted during every backup, check, restore and test.

use crate::library::{now, KnownTape, Library, Record, Tested};
use crate::quality::{grade, too_often, Grade, PIECES};
use crate::real::warning;
use openlto_drive::health::Wear;
use openlto_drive::Alert;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// What one job was like for one tape.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Point {
    pub when: i64,
    /// backup, check, restore or test.
    pub kind: String,
    pub name: String,
    /// Bytes of files.
    pub wrote: u64,
    pub read: u64,
    /// The share that was written twice: 0.05 is 5%.
    pub twice: Option<f64>,
    pub write_retries: Option<u64>,
    pub read_retries: Option<u64>,
    pub read_again: Option<u64>,
    /// Stronger corrections for every 1,000 data sets read.
    pub corrections: Option<f64>,
    /// Data that couldn't be written or read at all.
    pub failed: Option<u64>,
    pub hottest: u64,
    /// What the drive warned about, by number, if it was about the tape.
    pub alerts: Vec<u8>,
    // From the tape's chip, over its whole life.
    pub loads: Option<u64>,
    pub life_written: Option<u64>,
    pub life_read: Option<u64>,
    /// It was too hot in a drive at some point.
    pub was_too_hot: Option<bool>,
    /// Everything on the tape was read back.
    pub whole: bool,
    /// And all of it matched its checksums. Another program may not have stored any.
    pub sure: bool,
}

/// Whether a job read a whole tape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Whole {
    No,
    /// But not everything had a checksum to compare with.
    Read,
    Matched,
}

impl Whole {
    pub fn new(whole: bool, unknown: u64) -> Whole {
        match (whole, unknown) {
            (false, _) => Whole::No,
            (true, 0) => Whole::Matched,
            _ => Whole::Read,
        }
    }
}

/// How a job is going so far, for the tape that's in the drive.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SoFar {
    /// The share that was written twice. Like `corrections`, it's missing while it would say more about chance.
    pub twice: Option<f64>,
    pub retries: u64,
    /// Stronger corrections for every 1,000 data sets read.
    pub corrections: Option<f64>,
}

impl SoFar {
    pub fn new(w: &Wear) -> SoFar {
        /// About a GB.
        const SOME: u64 = 400;
        SoFar {
            twice: w.rewrites.filter(|_| w.sets_written >= SOME).map(|p| p / PIECES),
            retries: w.write_retries.unwrap_or(0) + tries(w.read_retries, w.read_again),
            corrections: w.corrections.filter(|_| w.sets_read >= SOME),
        }
    }
}

/// The drive counts the same thing in two places.
fn tries(read_retries: Option<u64>, read_again: Option<u64>) -> u64 {
    read_retries.unwrap_or(0).max(read_again.unwrap_or(0))
}

/// By the tape's serial number, the oldest first.
pub type Health = BTreeMap<String, Vec<Point>>;

/// An LTO-6 data set, for a job that broke off without saying how much it did.
const SET: u64 = 2_472_960;
/// With less than this, a grade would say more about chance than about the tape.
const ENOUGH: u64 = 4_000_000_000;
/// As much as the usual full test. That's more than twice along the whole tape, so what came before says nothing new.
const LATELY: u64 = 45_000_000_000;
/// How far to look back for whether the drive has to try again too often. It's so rare that it takes a lot of data to tell.
const LONG: u64 = 1 << 40;
/// Enough to have been along the whole tape at least once.
const PLENTY: u64 = 20_000_000_000;
const MOST: usize = 1000;
const MONTH: i64 = 2_629_800;

impl Point {
    pub fn new(r: &Record, w: &Wear, wrote: u64, read: u64, hottest: u64, whole: Whole) -> Point {
        Point {
            when: r.started,
            kind: r.kind.clone(),
            name: r.name.clone(),
            wrote: if wrote == 0 { w.sets_written.saturating_mul(SET) } else { wrote },
            read: if read == 0 { w.sets_read.saturating_mul(SET) } else { read },
            twice: w.rewrites.map(|p| p / PIECES),
            write_retries: w.write_retries,
            read_retries: w.read_retries,
            read_again: w.read_again,
            corrections: w.corrections,
            failed: w.failed,
            hottest,
            alerts: vec![],
            was_too_hot: w.was_too_hot,
            loads: w.loads,
            life_written: w.written_mb.map(|n| n << 20),
            life_read: w.read_mb.map(|n| n << 20),
            whole: whole != Whole::No,
            sure: whole == Whole::Matched,
        }
    }

    /// From the history: a full test, or a check from before OpenLTO kept these numbers.
    pub fn from_record(r: &Record) -> Option<Point> {
        let blank = Point { when: r.started, kind: r.kind.clone(), name: r.name.clone(), read: r.done.bytes, whole: true, sure: r.result == "good", ..Point::default() };
        match (&r.tested, r.kind.as_str()) {
            (Some(t), "test") => Some(Point {
                wrote: r.done.bytes,
                twice: t.rewrites.map(|p| p / PIECES),
                write_retries: t.write_retries,
                read_retries: t.read_retries,
                read_again: t.read_again,
                corrections: t.corrections,
                hottest: t.hottest,
                loads: t.loads,
                life_written: t.life_written,
                life_read: t.life_read,
                ..blank
            }),
            (_, "check") if matches!(r.result.as_str(), "good" | "warn") && !r.text.starts_with("Stopped") => Some(blank),
            _ => None,
        }
    }

    fn read_tries(&self) -> u64 {
        tries(self.read_retries, self.read_again)
    }
}

/// How a tape did lately, in all kinds of jobs together. Larger ones count for more.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Lately {
    /// Nothing if there wasn't enough data to tell.
    pub grade: Option<&'static str>,
    pub twice: Option<f64>,
    pub retries: u64,
    pub corrections: Option<f64>,
    pub failed: u64,
    pub wrote: u64,
    pub read: u64,
    /// How many jobs of each kind wrote that much.
    pub jobs: BTreeMap<String, u64>,
    #[serde(skip)]
    order: Option<Grade>,
}

/// Goes back from the newest job until there's as much data as in a full test: once for writing, and once for reading.
pub fn lately(points: &[Point]) -> Lately {
    let mut l = Lately::default();
    let (mut twice, mut corrections, mut corrected) = (0.0, 0.0, 0u64);
    for p in points.iter().rev() {
        let (writing, reading) = (l.wrote < LATELY, l.read < LATELY);
        if !writing && !reading {
            break;
        }
        l.failed += p.failed.unwrap_or(0);
        if let (true, true, Some(t)) = (writing, p.wrote > 0, p.twice) {
            twice += t * p.wrote as f64;
            l.wrote += p.wrote;
            l.retries += p.write_retries.unwrap_or(0);
            *l.jobs.entry(p.kind.clone()).or_default() += 1;
        }
        if reading && (p.read > 0 || p.read_tries() > 0) {
            l.read += p.read;
            l.retries += p.read_tries();
            if let Some(c) = p.corrections {
                corrections += c * p.read as f64;
                corrected += p.read;
            }
        }
    }
    l.twice = (l.wrote > 0).then(|| twice / l.wrote as f64);
    l.corrections = (corrected > 0).then(|| corrections / corrected as f64);
    let often = l.retries > 0 && (too_often(l.retries, l.wrote + l.read) || often_before(points));
    l.order = if l.failed > 0 {
        Some(Grade::Poor)
    } else if l.wrote >= ENOUGH {
        let now = grade(&Tested { rewrites: l.twice.map(|t| t * PIECES), write_retries: Some(l.retries), ..Tested::default() }, l.wrote + l.read);
        Some(if often { now.max(Grade::Fair) } else { now })
    } else {
        // Reading alone can show that a tape has problems, but not that it's a good one to write to.
        (often && l.wrote + l.read >= ENOUGH).then_some(Grade::Fair)
    };
    l.grade = l.order.map(Grade::name);
    l
}

/// One time in each backup looks like chance, until there have been a few.
fn often_before(points: &[Point]) -> bool {
    let (mut tries, mut moved) = (0, 0);
    for p in points.iter().rev() {
        if moved >= LONG {
            break;
        }
        tries += p.write_retries.unwrap_or(0) + p.read_tries();
        moved += p.wrote + p.read;
    }
    too_often(tries, moved)
}

/// A real tape that OpenLTO knows enough about.
pub struct Compared {
    pub serial: String,
    /// Nothing if it isn't on the list, such as after somebody took it off. What it did still counts: it's the same tape if
    /// it comes back, whatever is on it by then.
    pub name: Option<String>,
    pub lately: Lately,
}

/// All of those, the best one first.
pub fn compared(library: &Library) -> Vec<Compared> {
    let known = library.tapes();
    let mut found: Vec<_> = library.health().iter().filter_map(|(serial, points)| {
        let l = lately(points);
        let name = known.iter().find(|t| t.serial == *serial).map(|t| t.name.clone());
        (l.order.is_some() || l.wrote + l.read >= ENOUGH).then(|| Compared { serial: serial.clone(), name, lately: l })
    }).collect();
    found.sort_by(|a, b| best_first(&a.lately, &b.lately));
    found
}

fn best_first(a: &Lately, b: &Lately) -> std::cmp::Ordering {
    let known = |l: &Lately| l.order.unwrap_or(Grade::Unknown);
    // Next to nothing is as good as nothing: then error correction decides.
    let share = |l: &Lately| l.twice.map_or(u64::MAX, |t| (t * 1000.0).round() as u64);
    let fixes = |l: &Lately| l.corrections.unwrap_or(f64::MAX);
    known(a).cmp(&known(b)).then(share(a).cmp(&share(b))).then(a.retries.cmp(&b.retries)).then(fixes(a).total_cmp(&fixes(b)))
}

/// Adds one from the history, unless it's there already.
pub fn add_old(all: &mut Health, tape: &str, p: Point) -> bool {
    let list = all.entry(tape.into()).or_default();
    if list.iter().any(|o| (o.when, &o.kind) == (p.when, &p.kind)) {
        return false;
    }
    list.push(p);
    list.sort_by_key(|p| p.when);
    let extra = list.len().saturating_sub(MOST);
    list.drain(..extra);
    true
}

/// Adds what a job did. If it's the same job with the same tape again, such as a copy that's read back, both count as one.
pub fn add(all: &mut Health, tape: &str, p: Point) {
    let list = all.entry(tape.into()).or_default();
    if let Some(o) = list.iter_mut().find(|o| (o.when, &o.kind) == (p.when, &p.kind)) {
        *o = together(o, &p);
    } else {
        add_old(all, tape, p);
    }
}

fn together(a: &Point, b: &Point) -> Point {
    let sum = |x: Option<u64>, y: Option<u64>| x.map_or(y, |x| Some(x + y.unwrap_or(0)));
    // Each counts by how much data it's about.
    let mean = |x: Option<f64>, n: u64, y: Option<f64>, m: u64| match (x, y) {
        (Some(x), Some(y)) if n + m > 0 => Some((x * n as f64 + y * m as f64) / (n + m) as f64),
        _ => x.or(y),
    };
    let mut alerts = [&a.alerts[..], &b.alerts].concat();
    alerts.sort_unstable();
    alerts.dedup();
    Point {
        alerts,
        wrote: a.wrote + b.wrote,
        read: a.read + b.read,
        twice: mean(a.twice, a.wrote, b.twice, b.wrote),
        write_retries: sum(a.write_retries, b.write_retries),
        read_retries: sum(a.read_retries, b.read_retries),
        read_again: sum(a.read_again, b.read_again),
        corrections: mean(a.corrections, a.read, b.corrections, b.read),
        failed: sum(a.failed, b.failed),
        hottest: a.hottest.max(b.hottest),
        whole: a.whole || b.whole,
        sure: a.sure || b.sure,
        ..b.clone()
    }
}

/// The same as text, for the report.
pub fn list(library: &Library) -> String {
    let gb = |n: u64| n as f64 / 1e9;
    let line = |Compared { serial, name, lately: l }: Compared| {
        let written = l.twice.map_or(String::new(), |s| format!("{:.1}% rewritten in {:.0} GB, ", s * 100.0, gb(l.wrote)));
        let corrected = l.corrections.map_or(String::new(), |c| format!(", {c:.0} of 1,000 data sets corrected in {:.0} GB read", gb(l.read)));
        format!("  {:<11}{} ({}): {written}{} retries{corrected}\n", l.grade.unwrap_or("not known"), name.as_deref().unwrap_or("not in the list"), serial, l.retries)
    };
    compared(library).into_iter().map(line).collect()
}

fn middle(mut all: Vec<f64>) -> Option<f64> {
    all.sort_by(f64::total_cmp);
    all.get(all.len() / 2).copied()
}

/// What somebody should know about a tape. `first` is when the oldest files on it were written, `months` how long a tape may
/// go without being read, or 0 for as long as it likes.
fn notes(tape: &KnownTape, points: &[Point], first: Option<i64>, months: u32, today: i64) -> Vec<Value> {
    let mut notes = vec![];
    if let Some(p) = points.iter().rev().take(5).find(|p| p.failed.is_some_and(|n| n > 0)) {
        notes.push(json!({ "kind": "failed", "when": p.when }));
    }
    // Since everything on it was last read, so that it's gone after somebody has done that. Failures are said above.
    let since = points.iter().rposition(|p| p.whole).unwrap_or(0).max(points.len().saturating_sub(5));
    let said = |n: &u8| !(matches!(n, 3 | 5 | 6) && notes.iter().any(|n| n["kind"] == "failed"));
    let warned: Vec<Value> = points[since..].iter().rev().filter_map(|p| {
        let alerts: Vec<u8> = p.alerts.iter().copied().filter(said).collect();
        (!alerts.is_empty()).then(|| json!({ "kind": "alerts", "when": p.when, "alerts": alerts }))
    }).take(1).collect();
    notes.extend(warned);
    // Compared with what's usual for this tape, and only with enough data to tell.
    let usual = |of: &dyn Fn(&Point) -> Option<f64>| {
        let mut all: Vec<f64> = points.iter().filter_map(of).collect();
        let last = all.pop()?;
        Some((middle(all)?, last))
    };
    if let Some((from, to)) = usual(&|p| p.twice.filter(|_| p.wrote >= PLENTY)).filter(|(from, to)| *to >= 0.05 && to - from > 0.05) {
        notes.push(json!({ "kind": "writing", "from": from, "to": to }));
    }
    if let Some((from, to)) = usual(&|p| p.corrections.filter(|_| p.read >= PLENTY)).filter(|(from, to)| *to > 600.0 && *to > 3.0 * from) {
        notes.push(json!({ "kind": "reading", "from": from, "to": to }));
    }
    if let Some(since) = unread_since(tape, points, first).filter(|s| months > 0 && today - s > i64::from(months) * MONTH) {
        notes.push(json!({ "kind": "unread", "since": since }));
    }
    notes
}

/// When everything on it was last read, or else when it was written.
fn unread_since(tape: &KnownTape, points: &[Point], first: Option<i64>) -> Option<i64> {
    if tape.used.files == 0 {
        return None;
    }
    let whole = points.iter().rev().find(|p| p.whole).map(|p| p.when);
    whole.max(first.or(tape.written))
}

/// The drive's warnings in the history, by their numbers.
pub fn warnings(library: &Library) -> BTreeMap<u8, Value> {
    let (points, records) = (library.health(), library.activity());
    points.values().flatten().flat_map(|p| &p.alerts).chain(records.iter().flat_map(|r| &r.alerts)).map(|n| (*n, warning(Alert(*n)))).collect()
}

/// Every real tape on the list, and any others OpenLTO has used before, such as for a test.
pub fn tapes(library: &Library) -> Value {
    let (all, records, months) = (library.health(), library.activity(), library.settings().remind);
    let newest = |points: &[Point]| -> Vec<Value> { points.iter().rev().take(200).map(|p| json!(p)).collect() };
    let mut found = json!({});
    for (serial, points) in &all {
        found[serial] = json!({ "lately": lately(points), "points": newest(points), "read": null, "notes": [] });
    }
    for t in library.tapes().iter().filter(|t| t.real) {
        let points = all.get(&t.serial).map_or(&[][..], |p| p);
        let first = records.iter().filter(|r| r.kind == "backup" && r.tape == t.serial && r.done.files > 0 && r.started >= t.made).map(|r| r.started).min();
        found[&t.serial] = json!({ "lately": lately(points), "points": newest(points), "read": unread_since(t, points, first), "notes": notes(t, points, first, months, now()) });
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(points: &[Point], months: u32, today: i64) -> Vec<String> {
        let mut t: KnownTape = serde_json::from_value(json!({ "serial": "T", "name": "T", "capacity": 1, "free": 1, "used": { "files": 1, "bytes": 1 }, "made": 0, "written": 1000, "cut_off": false, "real": true })).unwrap();
        t.written = Some(1000);
        notes(&t, points, None, months, today).iter().map(|n| n["kind"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn how_a_job_is_going() {
        let w = Wear { sets_written: 4000, sets_read: 399, rewrites: Some(1.92), write_retries: Some(2), read_retries: Some(1), read_again: Some(3), corrections: Some(50.0), ..Wear::default() };
        assert_eq!(SoFar::new(&w), SoFar { twice: Some(0.01), retries: 5, corrections: None });
        let w = Wear { sets_written: 1, sets_read: 400, ..w };
        assert_eq!(SoFar::new(&w), SoFar { twice: None, retries: 5, corrections: Some(50.0) });
    }

    #[test]
    fn what_needs_a_look() {
        let p = |when, twice, corrections| Point { when, wrote: 50_000_000_000, read: 50_000_000_000, twice: Some(twice), corrections: Some(corrections), ..Point::default() };
        assert!(kinds(&[p(1, 0.02, 188.0)], 12, 2000).is_empty(), "nothing to compare with");
        assert!(kinds(&[p(1, 0.12, 150.0), p(2, 0.02, 200.0)], 12, 2000).is_empty(), "it got better");
        assert!(kinds(&[p(1, 0.02, 188.0), p(2, 0.04, 400.0)], 12, 2000).is_empty(), "that's still fine");
        assert_eq!(kinds(&[p(1, 0.02, 188.0), p(2, 0.0, 150.0), p(3, 0.12, 700.0)], 12, 2000), ["writing", "reading"]);
        let small = Point { wrote: 5_000_000_000, read: 0, ..p(3, 0.5, 900.0) };
        assert!(kinds(&[p(1, 0.02, 188.0), small], 12, 2000).is_empty(), "too little to tell");
        assert_eq!(kinds(&[Point { failed: Some(1), ..Point::default() }], 12, 2000), ["failed"]);

        let warned = |when, whole, alerts: &[u8]| Point { when, whole, alerts: alerts.to_vec(), ..Point::default() };
        assert_eq!(kinds(&[warned(1, false, &[4]), warned(2, false, &[])], 12, 2000), ["alerts"]);
        assert_eq!(kinds(&[warned(1, false, &[18]), warned(2, true, &[4])], 12, 2000), ["alerts"], "the check itself");
        assert!(kinds(&[warned(1, false, &[18]), warned(2, true, &[]), warned(3, false, &[])], 12, 2000).is_empty(), "read since then");
        assert_eq!(kinds(&[Point { failed: Some(1), ..warned(1, false, &[3, 6]) }], 12, 2000), ["failed"], "not the same thing twice");

        let year = 13 * MONTH;
        assert_eq!(kinds(&[], 12, 1000 + year), ["unread"]);
        assert!(kinds(&[], 0, 1000 + year).is_empty() && kinds(&[], 24, 1000 + year).is_empty());
        assert!(kinds(&[Point { when: year, whole: true, ..Point::default() }], 12, 1000 + year).is_empty());
        assert_eq!(kinds(&[Point { when: year, whole: false, ..Point::default() }], 12, 1000 + year), ["unread"], "a restore reads only a part");
    }

    #[test]
    fn grades_need_enough_data() {
        const GB: u64 = 1_000_000_000;
        let p = |kind: &str, gb, twice| Point { kind: kind.into(), wrote: gb * GB, twice: Some(twice), ..Point::default() };
        let grade = |points: &[Point]| lately(points).grade;
        assert_eq!(grade(&[]), None);
        assert_eq!(grade(&[p("backup", 1, 0.0)]), None);
        assert_eq!(grade(&[p("backup", 2, 0.0), p("backup", 3, 0.0)]), Some("excellent"), "together it's enough");
        assert_eq!(grade(&[p("test", 50, 0.02)]), Some("good"));
        assert_eq!(grade(&[Point { read_again: Some(2), ..p("test", 50, 0.0) }]), Some("fair"));
    }

    #[test]
    fn every_kind_of_job_counts() {
        const GB: u64 = 1_000_000_000;
        let wrote = |kind: &str, gb, twice| Point { kind: kind.into(), wrote: gb * GB, twice: Some(twice), ..Point::default() };
        let read = |gb, tries, corrections| Point { kind: "restore".into(), read: gb * GB, read_retries: Some(tries), corrections: Some(corrections), ..Point::default() };
        // One small bad backup after a good full test hardly changes anything, and a large one does.
        let l = lately(&[wrote("test", 50, 0.0), wrote("backup", 1, 0.2)]);
        assert_eq!((l.grade, l.wrote, &l.jobs), (Some("excellent"), 51 * GB, &BTreeMap::from([("test".into(), 1), ("backup".into(), 1)])));
        assert_eq!(lately(&[wrote("test", 50, 0.0), wrote("backup", 40, 0.2)]).grade, Some("fair"));
        // After a full test's worth of data, what came before doesn't count anymore.
        assert_eq!(lately(&[wrote("test", 50, 0.3), wrote("test", 50, 0.0)]).grade, Some("excellent"));
        // Trouble while reading, for a tape that was fine to write.
        let bad = lately(&[wrote("test", 50, 0.0), read(10, 3, 100.0), read(30, 0, 200.0)]);
        assert_eq!((bad.grade, bad.retries, bad.corrections), (Some("fair"), 3, Some(175.0)));
        assert_eq!(lately(&[wrote("test", 50, 0.0), read(10, 3, 100.0), read(50, 0, 200.0)]).grade, Some("excellent"), "so much was read without trouble since then");
        assert_eq!(lately(&[wrote("test", 50, 0.0), Point { failed: Some(1), ..read(1, 0, 1.0) }]).grade, Some("poor"));
        // The best one first. Error correction decides between tapes where hardly anything was rewritten.
        let both = |twice, corrections| lately(&[wrote("backup", 10, twice), read(10, 0, corrections)]);
        let mut all = [lately(&[read(100, 0, 1.0)]), both(0.02, 40.0), both(0.0, 180.0), bad.clone(), both(0.0002, 50.0)];
        all.sort_by(best_first);
        assert_eq!(all.iter().map(|l| (l.grade, l.corrections)).collect::<Vec<_>>(), [(Some("excellent"), Some(50.0)), (Some("excellent"), Some(180.0)), (Some("good"), Some(40.0)), (Some("fair"), Some(175.0)), (None, Some(1.0))]);
        // Only read: that can't show that it's good.
        assert_eq!((lately(&[read(100, 0, 50.0)]).grade, lately(&[read(100, 3, 50.0)]).grade), (None, Some("fair")));
        // One spot read again in a large backup is nothing to worry about, but it isn't perfect either.
        let backup = |gb, tries| lately(&[Point { wrote: gb * GB, twice: Some(0.0), ..read(gb, tries, 52.0) }]);
        assert_eq!([(114, 1), (114, 4), (4, 1)].map(|(gb, tries)| backup(gb, tries).grade), [Some("good"), Some("fair"), Some("fair")]);
        // Unless it happens every time.
        let each = |n| lately(&vec![Point { wrote: 60 * GB, twice: Some(0.0), ..read(60, 1, 52.0) }; n]).grade;
        assert_eq!([1, 2, 6].map(each), [Some("good"), Some("good"), Some("fair")]);
        assert_eq!((backup(114, 1).retries, lately(&[read(100, 1, 50.0)]).grade), (1, None));
    }

    #[test]
    fn the_same_job_counts_once() {
        let mut all = Health::new();
        let p = |when| Point { when, kind: "test".into(), ..Point::default() };
        assert!(add_old(&mut all, "T", p(5)) && add_old(&mut all, "T", p(3)) && !add_old(&mut all, "T", p(5)));
        assert_eq!(all["T"].iter().map(|p| p.when).collect::<Vec<_>>(), [3, 5]);
        // Written and then read back, in the same job.
        let c = |wrote, read, twice, whole| Point { when: 9, kind: "copy".into(), wrote, read, twice, whole, write_retries: Some(1), ..Point::default() };
        add(&mut all, "T", c(100, 0, Some(0.1), false));
        add(&mut all, "T", c(300, 0, Some(0.02), false));
        add(&mut all, "T", c(0, 400, None, true));
        let both = all["T"].last().unwrap();
        assert_eq!((all["T"].len(), both.wrote, both.read, both.whole, both.write_retries), (3, 400, 400, true, Some(3)));
        assert!((both.twice.unwrap() - 0.04).abs() < 1e-9);
    }
}
