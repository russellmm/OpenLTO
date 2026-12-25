//! How good each tape is, going by the full tests it had.

use crate::library::{Library, Record, Tested};
use serde_json::{json, Value};

/// Pieces in a data set, all of which the drive reads back while it writes. From the owner's drive: 26 written twice per set
/// went with 14% more tape used, 4.5 with 2.7%.
pub const PIECES: f64 = 192.0;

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

/// Up to 1% is what HP counts on for its own speeds. The other limits are OpenLTO's.
pub fn grade(t: &Tested) -> Grade {
    let Some(share) = t.rewrites.map(twice) else { return Grade::Unknown };
    let by_writing = match share {
        s if s < 0.01 => Grade::Excellent,
        s if s < 0.05 => Grade::Good,
        s if s < 0.15 => Grade::Fair,
        _ => Grade::Poor,
    };
    let some = |n: Option<u64>| n.is_some_and(|n| n > 0);
    // Having to stop and try again is rarer and worse than writing some pieces twice along the way.
    let tries = if some(t.write_retries) || some(t.read_retries) || some(t.read_again) { Grade::Fair } else { Grade::Excellent };
    let past = if some(t.failed_writes) || some(t.failed_reads) { Grade::Good } else { Grade::Excellent };
    by_writing.max(tries).max(past)
}

fn describe(r: &Record, t: &Tested) -> Value {
    let mut v = json!(t);
    v["id"] = json!(r.id);
    v["when"] = json!(r.started);
    v["bytes"] = json!(r.done.bytes);
    v["grade"] = json!(grade(t).name());
    v["twice"] = json!(t.rewrites.map(twice));
    v["steps"] = t.steps.iter().map(|s| json!({ "bytes": s.0, "speed": s.1, "twice": s.2.map(twice) })).collect();
    v
}

/// Every tape on the list that was tested, the best one first. Its newest test comes first, and that's the one that counts.
pub fn tapes(library: &Library) -> Value {
    let (all, names) = (library.activity(), library.tapes());
    let mut found: Vec<(Grade, f64, String, Value)> = vec![];
    for r in all.iter().filter(|r| r.kind == "test" && r.tested.is_some()) {
        if found.iter().any(|f| f.2 == r.tape) {
            continue;
        }
        let tests: Vec<Value> = all.iter().filter(|x| x.kind == "test" && x.tape == r.tape).filter_map(|x| Some(describe(x, x.tested.as_ref()?))).collect();
        let Some(newest) = &r.tested else { continue };
        let Some(name) = names.iter().find(|t| t.serial == r.tape).map(|t| &t.name) else { continue };
        let (grade, share) = (grade(newest), newest.rewrites.map_or(f64::MAX, twice));
        found.push((grade, share, r.tape.clone(), json!({ "serial": r.tape, "name": name, "grade": grade.name(), "tests": tests })));
    }
    found.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    found.into_iter().map(|f| f.3).collect()
}

/// The same as text, for the report.
pub fn list(library: &Library) -> String {
    let all = tapes(library);
    let lines = all.as_array().into_iter().flatten().map(|t| {
        let (newest, tests) = (&t["tests"][0], t["tests"].as_array().map_or(0, Vec::len));
        let share = newest["twice"].as_f64().map_or("not known".into(), |s| format!("{:.1}%", s * 100.0));
        let gb = newest["bytes"].as_f64().unwrap_or(0.0) / 1e9;
        format!("  {:<11}{} ({}): {share} rewritten in {gb:.0} GB, {tests} test{}\n", t["grade"].as_str().unwrap_or_default(), t["name"].as_str().unwrap_or_default(), t["serial"].as_str().unwrap_or_default(), if tests == 1 { "" } else { "s" })
    });
    lines.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grades() {
        let t = |rewrites| Tested { rewrites, ..Tested::default() };
        // All of these are from the owner's drive.
        for (pieces, expected) in [(0.003, Grade::Excellent), (4.5, Grade::Good), (26.0, Grade::Fair), (141.0, Grade::Poor)] {
            assert_eq!(grade(&t(Some(pieces))), expected, "{pieces}");
        }
        assert_eq!(grade(&t(None)), Grade::Unknown);
        assert_eq!(grade(&Tested { read_again: Some(1), ..t(Some(0.0)) }), Grade::Fair);
        assert_eq!(grade(&Tested { failed_reads: Some(1), ..t(Some(0.0)) }), Grade::Good);
        assert_eq!(grade(&Tested { failed_reads: Some(1), ..t(Some(141.0)) }), Grade::Poor);
    }
}
