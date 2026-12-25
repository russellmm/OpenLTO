//! How good each tape is, going by the full tests it had.

use crate::library::{Library, Record, Tested};
use serde_json::{json, Value};

/// Pieces in a data set, all of which the drive reads back while it writes. From the owner's drive: 26 written twice per set
/// went with 14% more tape used, 4.5 with 2.7%.
pub const PIECES: f64 = 192.0;

/// How often a drive has to stop and try again on tapes that are fine: about once per TiB written or read. Somebody measured
/// 1.1 on 51 LTO-8 tapes (ursecta.com, 2026-08-23), and the chips of the owner's LTO-6 tapes say 0 to 1.5 for their whole lives.
const USUAL: f64 = 1.0;
/// Among those 51, all the ones with more than this had been in air that was too dry or in a drive that was too hot.
const TOO_OFTEN: f64 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Grade {
    Excellent,
    Good,
    Fair,
    Poor,
    Unknown,
}

impl Grade {
    pub fn name(self) -> &'static str {
        match self {
            Grade::Excellent => "excellent",
            Grade::Good => "good",
            Grade::Fair => "fair",
            Grade::Poor => "poor",
            Grade::Unknown => "unknown",
        }
    }
}

/// The share of the data that was written twice, because it didn't read back well right after writing. 0.05 is 5%.
fn twice(pieces: f64) -> f64 {
    pieces / PIECES
}

/// How much is written twice: under 1% is very good, up to 5% normal, up to 10% less normal, up to 20% a reason to think about
/// cleaning, and more is a reason to worry. That's what HP's tape support said in their forum in January 2006, about LTO-2 and
/// LTO-3. HP measured 0.2% on new LTO-6 tapes, which have 5% to spare for it: with more, they hold less than they should.
/// `moved` is how many bytes were written and read.
pub fn grade(t: &Tested, moved: u64) -> Grade {
    let Some(share) = t.rewrites.map(twice) else { return Grade::Unknown };
    let by_writing = match share {
        s if s < 0.01 => Grade::Excellent,
        s if s < 0.05 => Grade::Good,
        s if s < 0.20 => Grade::Fair,
        _ => Grade::Poor,
    };
    let some = |n: Option<u64>| n.is_some_and(|n| n > 0);
    let tries = match t.write_retries.unwrap_or(0) + t.read_retries.unwrap_or(0).max(t.read_again.unwrap_or(0)) {
        n if n as f64 <= tib(moved) * USUAL => Grade::Excellent,
        n if !too_often(n, moved) => Grade::Good,
        _ => Grade::Fair,
    };
    let past = if some(t.failed_writes) || some(t.failed_reads) { Grade::Good } else { Grade::Excellent };
    by_writing.max(tries).max(past)
}

fn tib(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 40) as f64
}

/// Whether the drive had to try again clearly more often than it should. One time alone can be chance, unless it's in very
/// little data: a tape at the limit would do as badly as this less than 1 time in 10.
pub fn too_often(tries: u64, moved: u64) -> bool {
    let expected = tib(moved) * TOO_OFTEN;
    if expected > 500.0 {
        // Chance hardly matters anymore, and the numbers below would get too small.
        return tries as f64 > expected * 1.1;
    }
    let (mut one, mut fewer) = ((-expected).exp(), 0.0);
    for n in 0..tries.min(1000) {
        fewer += one;
        one *= expected / (n + 1) as f64;
    }
    tries > 0 && 1.0 - fewer < 0.1
}

fn describe(r: &Record, t: &Tested) -> Value {
    let mut v = json!(t);
    v["id"] = json!(r.id);
    v["when"] = json!(r.started);
    v["bytes"] = json!(r.done.bytes);
    v["grade"] = json!(grade(t, r.done.bytes * 2).name());
    v["twice"] = json!(t.rewrites.map(twice));
    v["steps"] = t.steps.iter().map(|s| json!({ "bytes": s.0, "speed": s.1, "twice": s.2.map(twice) })).collect();
    v
}

/// Every tape that was tested, the best one first. One that isn't on the list anymore is called by its serial number. Its newest test comes first, and that's the one that counts.
pub fn tapes(library: &Library) -> Value {
    let (all, names) = (library.activity(), library.tapes());
    let mut found: Vec<(Grade, f64, String, Value)> = vec![];
    for r in all.iter().filter(|r| r.kind == "test" && r.tested.is_some()) {
        if found.iter().any(|f| f.2 == r.tape) {
            continue;
        }
        let tests: Vec<Value> = all.iter().filter(|x| x.kind == "test" && x.tape == r.tape).filter_map(|x| Some(describe(x, x.tested.as_ref()?))).collect();
        let Some(newest) = &r.tested else { continue };
        let name = names.iter().find(|t| t.serial == r.tape).map_or(&r.tape, |t| &t.name);
        let (grade, share) = (grade(newest, r.done.bytes * 2), newest.rewrites.map_or(f64::MAX, twice));
        found.push((grade, share, r.tape.clone(), json!({ "serial": r.tape, "name": name, "grade": grade.name(), "tests": tests })));
    }
    found.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    found.into_iter().map(|f| f.3).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grades() {
        let t = |rewrites| Tested { rewrites, ..Tested::default() };
        let grade = |t: &Tested| super::grade(t, 5_000_000_000);
        // All of these are from the owner's drive.
        for (pieces, expected) in [(0.003, Grade::Excellent), (4.5, Grade::Good), (26.0, Grade::Fair), (141.0, Grade::Poor)] {
            assert_eq!(grade(&t(Some(pieces))), expected, "{pieces}");
        }
        assert_eq!([0.009, 0.049, 0.199, 0.2].map(|s| grade(&t(Some(s * PIECES)))), [Grade::Excellent, Grade::Good, Grade::Fair, Grade::Poor]);
        assert_eq!(grade(&t(None)), Grade::Unknown);
        assert_eq!(grade(&Tested { read_again: Some(1), ..t(Some(0.0)) }), Grade::Fair);
        assert_eq!(grade(&Tested { failed_reads: Some(1), ..t(Some(0.0)) }), Grade::Good);
        assert_eq!(grade(&Tested { failed_reads: Some(1), ..t(Some(141.0)) }), Grade::Poor);
        // One in a full test may be chance, and three aren't.
        let full = |t: Tested| super::grade(&t, 100_000_595_968);
        assert_eq!(full(Tested { read_again: Some(1), read_retries: Some(1), ..t(Some(0.0)) }), Grade::Good);
        assert_eq!(full(Tested { write_retries: Some(1), ..t(Some(0.0)) }), Grade::Good);
        assert_eq!(full(Tested { read_again: Some(1), ..t(Some(26.0)) }), Grade::Fair);
        assert_eq!(full(Tested { write_retries: Some(1), read_retries: Some(2), ..t(Some(0.0)) }), Grade::Fair);
    }

    #[test]
    fn how_often_is_too_often() {
        const GB: u64 = 1_000_000_000;
        // In that much, this many are still fine, and one more isn't.
        for (gb, most) in [(5, 0), (100, 1), (230, 2), (1_100, 7), (5_000, 24)] {
            assert_eq!((too_often(most, gb * GB), too_often(most + 1, gb * GB)), (false, true), "{gb} GB");
        }
        assert!(!too_often(0, 0) && too_often(1, 0) && too_often(u64::MAX, u64::MAX));
        // A whole tape, written and read: a few are what's usual.
        let whole = |n| grade(&Tested { rewrites: Some(0.0), read_retries: Some(n), ..Tested::default() }, 5_000 * GB);
        assert_eq!([4, 5, 40].map(whole), [Grade::Excellent, Grade::Good, Grade::Fair]);
    }
}
