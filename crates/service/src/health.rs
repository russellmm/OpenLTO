//! How each tape does over the years: what the drive counted during every backup, check, restore and test.

use crate::library::{now, KnownTape, Library, Record, Tested};
use crate::quality::{grade, Grade, PIECES};
use openlto_drive::health::Wear;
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
    // From the tape's chip, over its whole life.
    pub loads: Option<u64>,
    pub life_written: Option<u64>,
    pub life_read: Option<u64>,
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

/// By the tape's serial number, the oldest first.
pub type Health = BTreeMap<String, Vec<Point>>;

/// An LTO-6 data set, for a job that broke off without saying how much it did.
const SET: u64 = 2_472_960;
/// With less than this, a grade would say more about chance than about the tape.
const ENOUGH: u64 = 4_000_000_000;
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
            wrote: if wrote == 0 { w.sets_written * SET } else { wrote },
            read: if read == 0 { w.sets_read * SET } else { read },
            twice: w.rewrites.map(|p| p / PIECES),
            write_retries: w.write_retries,
            read_retries: w.read_retries,
            read_again: w.read_again,
            corrections: w.corrections,
            failed: w.failed,
            hottest,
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

    fn grade(&self) -> Option<Grade> {
        (self.wrote >= ENOUGH && self.twice.is_some()).then(|| {
            grade(&Tested { rewrites: self.twice.map(|t| t * PIECES), write_retries: self.write_retries, read_retries: self.read_retries, read_again: self.read_again, failed_reads: self.failed, ..Tested::default() })
        })
    }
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
    Point {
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

/// Every real tape on the list, and any others OpenLTO has used before, such as for a test.
pub fn tapes(library: &Library) -> Value {
    let (all, records, months) = (library.health(), library.activity(), library.settings().remind);
    let newest = |points: &[Point]| -> Vec<Value> {
        points.iter().rev().take(200).map(|p| {
            let mut v = json!(p);
            v["grade"] = json!(p.grade().map(Grade::name));
            v
        }).collect()
    };
    let graded = |points: &[Point]| points.iter().rev().find_map(Point::grade).map(Grade::name);
    let mut found = json!({});
    for (serial, points) in &all {
        found[serial] = json!({ "grade": graded(points), "points": newest(points), "read": null, "notes": [] });
    }
    for t in library.tapes().iter().filter(|t| t.real) {
        let points = all.get(&t.serial).map_or(&[][..], |p| p);
        let first = records.iter().filter(|r| r.kind == "backup" && r.tape == t.serial && r.done.files > 0 && r.started >= t.made).map(|r| r.started).min();
        found[&t.serial] = json!({ "grade": graded(points), "points": newest(points), "read": unread_since(t, points, first), "notes": notes(t, points, first, months, now()) });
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
    fn what_needs_a_look() {
        let p = |when, twice, corrections| Point { when, wrote: 50_000_000_000, read: 50_000_000_000, twice: Some(twice), corrections: Some(corrections), ..Point::default() };
        assert!(kinds(&[p(1, 0.02, 188.0)], 12, 2000).is_empty(), "nothing to compare with");
        assert!(kinds(&[p(1, 0.12, 150.0), p(2, 0.02, 200.0)], 12, 2000).is_empty(), "it got better");
        assert!(kinds(&[p(1, 0.02, 188.0), p(2, 0.04, 400.0)], 12, 2000).is_empty(), "that's still fine");
        assert_eq!(kinds(&[p(1, 0.02, 188.0), p(2, 0.0, 150.0), p(3, 0.12, 700.0)], 12, 2000), ["writing", "reading"]);
        let small = Point { wrote: 5_000_000_000, read: 0, ..p(3, 0.5, 900.0) };
        assert!(kinds(&[p(1, 0.02, 188.0), small], 12, 2000).is_empty(), "too little to tell");
        assert_eq!(kinds(&[Point { failed: Some(1), ..Point::default() }], 12, 2000), ["failed"]);

        let year = 13 * MONTH;
        assert_eq!(kinds(&[], 12, 1000 + year), ["unread"]);
        assert!(kinds(&[], 0, 1000 + year).is_empty() && kinds(&[], 24, 1000 + year).is_empty());
        assert!(kinds(&[Point { when: year, whole: true, ..Point::default() }], 12, 1000 + year).is_empty());
        assert_eq!(kinds(&[Point { when: year, whole: false, ..Point::default() }], 12, 1000 + year), ["unread"], "a restore reads only a part");
    }

    #[test]
    fn grades_need_enough_data() {
        let p = |wrote, twice| Point { wrote, twice: Some(twice), ..Point::default() };
        assert_eq!(p(1_000_000_000, 0.0).grade(), None);
        assert_eq!(p(50_000_000_000, 0.02).grade(), Some(Grade::Good));
        assert_eq!(Point { read_again: Some(2), ..p(50_000_000_000, 0.0) }.grade(), Some(Grade::Fair));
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
