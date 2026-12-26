//! The Tools screen: the quick check, which reads and changes nothing, and the report.

use crate::library::Library;
use crate::{say, Answer};
use openlto_drive::heat::TOO_WARM;
use openlto_drive::{Need, Report, Severity, State};
use serde::Serialize;
use serde_json::{json, Value};
use std::path::Path;

/// Reading the drive's memory is slower than reading a tape: 175 to 230 MB/s on the owner's drive, which reads tapes at up to
/// 387. So the number is only a minimum, and only one far below that means something.
const ENOUGH: f64 = 110e6;

#[derive(Debug, Serialize)]
pub struct Line {
    /// good, warn, bad or plain.
    level: &'static str,
    what: &'static str,
    text: String,
}

pub fn check(library: &Library) -> Answer {
    let (report, speed) = library.real.check()?;
    Ok(json!({ "lines": lines(&report, speed, library.real.card()) }))
}

fn lines(r: &Report, speed: Option<f64>, card: Option<i32>) -> Vec<Line> {
    let mut all = vec![];
    let mut add = |level, what, text: String| all.push(Line { level, what, text });
    match speed.map(|s| (s, (s / 1e6).round())) {
        Some((s, mb)) if s >= ENOUGH => add("good", "Connection", format!("OK, at least {mb} MB/s.")),
        Some((_, mb)) => add("warn", "Connection", format!("Only {mb} MB/s, which may be too slow for the tape. Check the cable, and what else is connected to the same port.")),
        None => add("plain", "Connection", "The drive answers, but its speed couldn't be measured right now.".into()),
    }
    if let State::Problem(p) = &r.state {
        add("bad", "Drive", say(p));
    }
    match r.warnings() {
        None => add("plain", "Warnings", "Not reported by the drive.".into()),
        Some(a) if a.is_empty() && r.false_capacity_warning().is_none() => add("good", "Warnings", "None.".into()),
        Some(a) => {
            for (severity, meaning, what_to_do) in a {
                let level = match severity {
                    Severity::Information => "plain",
                    Severity::Warning => "warn",
                    Severity::Critical => "bad",
                };
                add(level, "Warning", format!("{meaning} {what_to_do}"));
            }
        }
    }
    if let Some((holds, new)) = r.false_capacity_warning() {
        let tb = |b: u64| format!("{:.2} TB", b as f64 / 1e12);
        add("plain", "Warning 49", format!("\"Diminished Native Capacity\": the drive thinks this tape holds less than it should. But it also reports a capacity of {}, and a new tape holds {}, so this looks like a false alarm.", tb(holds), tb(new)));
    }
    match r.cleaning_need {
        Some(Need::No) => add("good", "Cleaning", "Not needed.".into()),
        Some(Need::Due) => add("warn", "Cleaning", "Due soon.".into()),
        Some(Need::Now) => add("bad", "Cleaning", "Needed now.".into()),
        None => add("plain", "Cleaning", "The drive didn't report whether it needs cleaning.".into()),
    }
    match r.temperature {
        Some(t) if t >= TOO_WARM => add("warn", "Drive temperature", format!("{t} °C. That's too warm. Make sure air can get to the drive.")),
        Some(t) => add("good", "Drive temperature", format!("{t} °C.")),
        None => add("plain", "Drive temperature", "Not reported by the drive.".into()),
    }
    match (r.was_too_hot, r.power_on_hours.zip(r.too_hot_at_hours)) {
        (Some(false), _) => add("good", "Overheating", "Never, according to the drive.".into()),
        (Some(true), Some((now, then))) => add("plain", "Overheating", match now.saturating_sub(then) {
            0 => "The drive was too hot within the last hour.".into(),
            n => format!("The drive has been too hot before. Since the last time, it has been on for {n} hour{}.", if n == 1 { "" } else { "s" }),
        }),
        (Some(true), None) => add("plain", "Overheating", "The drive has been too hot before.".into()),
        (None, _) => {}
    }
    if let Some(t) = card {
        let hot = t >= 90;
        add(if hot { "warn" } else { "good" }, "SAS card temperature", format!("{t} °C.{}", if hot { " That's very warm. Point a fan at it." } else { "" }));
    }
    if let (Some(w), Some(n)) = (r.hard_write_errors, r.hard_read_errors) {
        let times = |n: u64, what: &str| format!("{n} failed {what}{}", if n == 1 { "" } else { "s" });
        match w + n {
            0 => add("good", "Failures", "None since the drive was made.".into()),
            _ => add("plain", "Failures", format!("{} and {} since the drive was made. A few are normal.", times(w, "write"), times(n, "read"))),
        }
    }
    all
}

/// Everything the drive says about itself, the quick check and the last full test, as a text file.
pub fn save_report(library: &Library, path: &Path) -> Answer {
    if !path.is_absolute() {
        return Err("Choose where to save the report.".into());
    }
    let (report, speed) = library.real.check()?;
    let mut text = format!("OpenLTO {} on {}, {}\n\n{report}\nQuick check\n", env!("CARGO_PKG_VERSION"), std::env::consts::OS, openlto_engine::now::stamp());
    for l in lines(&report, speed, library.real.card()) {
        let mark = match l.level {
            "good" => "OK",
            "warn" => "LOOK",
            "bad" => "BAD",
            _ => "",
        };
        text += &format!("  {mark:<6}{:<18}{}\n", l.what, l.text);
    }
    text += &match library.last_test() {
        Some((when, lines)) => format!("\nLast full test, {when}\n{}", lines.lines().map(|l| format!("  {l}\n")).collect::<String>()),
        None => "\nNo full test yet.\n".into(),
    };
    let tapes = crate::health::list(library);
    if !tapes.is_empty() {
        text += &format!("\nHow the tapes did lately, best first\n{tapes}");
    }
    if cfg!(windows) {
        text = text.replace('\n', "\r\n");
    }
    std::fs::write(path, text).map_err(|e| format!("The report couldn't be saved: {}", say(e)))?;
    Ok(Value::from(path.to_string_lossy()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use openlto_drive::{status, Drive};
    use openlto_scsi::virt::VirtualDrive;
    use openlto_scsi::{Completion, Data, Transport};
    use std::time::Duration;

    struct Lent<'a>(&'a mut VirtualDrive);
    impl Transport for Lent<'_> {
        fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> openlto_scsi::Result<Completion> {
            self.0.execute(cdb, data, timeout)
        }
    }

    #[test]
    fn a_healthy_drive_and_a_sick_one() {
        let mut v = VirtualDrive::new();
        let level = |r: &Report, speed, card, what: &str| lines(r, speed, card).into_iter().find(|l| l.what == what).map(|l| l.level);
        let r = status(&mut Drive::new(Lent(&mut v))).unwrap();
        assert!(lines(&r, Some(400e6), Some(55)).iter().all(|l| matches!(l.level, "good" | "plain")), "{:?}", lines(&r, Some(400e6), Some(55)));
        assert_eq!((level(&r, Some(60e6), None, "Connection"), level(&r, None, None, "Connection"), level(&r, None, Some(95), "SAS card temperature")), (Some("warn"), Some("plain"), Some("warn")));
        v.temperature = 58;
        v.was_too_hot = true;
        v.alerts = 1 << (64 - 20);
        let r = status(&mut Drive::new(Lent(&mut v))).unwrap();
        assert_eq!((level(&r, None, None, "Drive temperature"), level(&r, None, None, "Warning"), level(&r, None, None, "Cleaning")), (Some("warn"), Some("bad"), Some("bad")));
        assert!(lines(&r, None, None).iter().any(|l| l.what == "Overheating" && l.text.ends_with("on for 1000 hours.")));
    }
}
