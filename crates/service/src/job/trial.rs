//! The full test of the drive: erases a tape, fills a part of it with test data, and reads everything back.

use super::{begin, only_ours, Ending, Now, Reporter, Running};
use crate::health::Point;
use crate::library::{KnownTape, Library, Record, Tested};
use crate::quality::{grade, Grade};
use crate::{say, Answer};
use openlto_drive::tape::{Writer, BLOCK_SIZE};
use openlto_drive::trial::{self, Options, Speed, Stage, Step, Summary};
use openlto_drive::{Alert, Severity};
use openlto_engine::choose::Amount;
use openlto_engine::{Progress, Watch as _};
use openlto_scsi::Error;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// An LTO-6 drive writes 160 MB/s of data that can't be compressed. In a short test, starting and stopping count too much.
const SLOW: f64 = 100e6;
const LONG_ENOUGH: u64 = 20;

/// What somebody chose, and what they typed to show they mean it.
pub struct Wish {
    pub tape: String,
    pub typed: String,
    /// What the tape is called afterward.
    pub name: String,
    pub gb: u64,
}

/// **Erases the tape.** Afterward it's empty and ready for backups, however the test went.
pub fn start(running: &Arc<Running>, library: &Arc<Library>, wish: Wish) -> Answer<()> {
    if !(1..=2000).contains(&wish.gb) {
        return Err("A test can write 1 to 2,000 GB.".into());
    }
    let alone = running.alone()?;
    let now = library.real.look(false, None);
    let t = &now["tape"];
    if now["state"] != "ready" || t["serial"] != wish.tape.as_str() {
        return Err("The tape you chose isn't in the drive anymore, so nothing was erased.".into());
    }
    let text = |name: &str| t[name].as_str().unwrap_or_default().to_string();
    let known: Option<KnownTape> = library.tape(&wish.tape).ok();
    if let Some(k) = &known {
        only_ours(k)?;
    }
    if t["kind"] == "other" {
        return Err("OpenLTO doesn't recognize this tape, so it won't use it for a test. Use another one, or erase this one on the Drive screen first.".into());
    }
    let label = match &known {
        Some(k) => k.name.clone(),
        None if text("label").is_empty() => wish.tape.clone(),
        None => text("label"),
    };
    library.real.may_write(&wish.tape, &label)?;
    if t["kind"] != "blank" && wish.typed != label {
        return Err("What you typed doesn't match the tape, so nothing was erased.".into());
    }
    let name = library.free_name(&wish.name, Some(&wish.tape))?;
    let room = t["total"].as_u64().unwrap_or(0);
    let bytes = wish.gb * 1_000_000_000;
    if bytes > room / 10 * 9 {
        return Err("The tape is too small for a test of that size.".into());
    }
    let first = Now { kind: "test".into(), name: "Drive test".into(), tape_name: name.clone(), step: "getting-ready".into(), ..Now::default() };
    let serial = wish.tape.clone();
    begin(alone, running, library, first, wish.tape, move |library, watch| run(library, watch, &serial, &label, &name, bytes, room))
}

fn run(library: &Arc<Library>, watch: &mut Reporter, serial: &str, label: &str, name: &str, bytes: u64, room: u64) -> Answer<Ending> {
    let (mut drive, _) = library.real.with_locked(serial, label, Some(watch.listener(serial)))?;
    if drive.encrypts().map_err(say)? {
        drive.use_key(None).map_err(say)?;
    }
    let bytes = bytes.div_ceil(BLOCK_SIZE as u64) * BLOCK_SIZE as u64;
    let running = watch.running.clone();
    let fill = bytes as f64 / room as f64;
    let (mut lines, mut stage, mut most) = (String::new(), None, 0);
    let result = trial::run(
        &mut drive,
        &Options { serial: serial.into(), bytes },
        &mut |line| {
            lines += line;
            lines.push('\n');
        },
        &mut |now, done| {
            if stage != Some(now) {
                stage = Some(now);
                if now == Stage::Erasing {
                    library.forget_files(serial);
                }
                watch.trail.clear();
                match now {
                    Stage::Writing => watch.wind(0.0, fill, bytes),
                    // It begins at the front again, and counts on from what was written.
                    Stage::Reading => watch.reel.0 = -fill,
                    _ => {}
                }
                let step = match now {
                    Stage::Erasing => "erasing",
                    Stage::Basics => "basics",
                    Stage::Writing => "writing",
                    Stage::Reading => "checking",
                    Stage::Jumping => "jumping",
                };
                watch.change(|n| (n.step, n.speed, n.seconds_left) = (step.into(), None, None));
            }
            if matches!(now, Stage::Writing | Stage::Reading) {
                let mut p = Progress::default();
                (p.bytes, p.all_bytes) = (if now == Stage::Reading { bytes + done } else { done }, 2 * bytes);
                most = most.max(done);
                watch.progress(&p);
            }
        },
        &|| running.stop.load(Ordering::SeqCst),
    );
    if let Err(e) = &result {
        lines += &format!("{e}\n");
        if e.to_string().starts_with(trial::STOPPED_HOT) {
            running.too_hot();
        }
    }
    library.keep_test(&lines);
    if stage.is_none() {
        // Nothing was erased, so nothing has to be put right.
        return match result {
            _ if watch.stop() => Ok(Ending::new("warn", "Stopped before anything was erased")),
            Err(e) => Err(say(e)),
            Ok(_) => Err("The test ended before it began. This is a bug.".into()),
        };
    }
    let ready = match &result {
        Err(e @ (Error::Disconnected | Error::TapeChanged | Error::Io(_))) => return Err(say(e)),
        // It has to cool down first.
        _ if running.hot.load(Ordering::SeqCst) => Err("the drive was too hot".to_string()),
        _ => {
            watch.change(|n| (n.step, n.speed, n.seconds_left) = ("finishing".into(), None, None));
            empty_again(library, &mut drive, serial, name)
        }
    };
    // A test can go well and still show that the tape is wearing out. The drive only says so at the end.
    let mut warnings: Vec<Alert> = drive.alerts().unwrap_or_default().into_iter().filter(|a| a.severity() != Severity::Information || a.0 == Alert::LESS_ROOM).collect();
    let marked = warnings.iter().any(|a| a.0 == Alert::LESS_ROOM) && result.as_ref().is_ok_and(|s| s.full == Some(true));
    if marked {
        warnings.retain(|a| a.0 != Alert::LESS_ROOM);
        let when = if result.as_ref().is_ok_and(|s| s.early.contains(&Alert(Alert::LESS_ROOM))) { "right after formatting, before any test data" } else { "while testing" };
        lines += &format!("The drive raised warning 49, Diminished Native Capacity, {when}. It also reports the full capacity, so this looks like a false alarm\n");
    }
    for a in &warnings {
        lines += &format!("Warning from the drive: {} {}\n", a.meaning(), a.what_to_do());
    }
    library.keep_test(&lines);
    let done = Amount { files: 0, bytes: most };
    let not_ready = if ready.is_ok() { "" } else { ". The tape has to be erased before you can use it" };
    if watch.stop() {
        return Ok(Ending { done, ..Ending::new("warn", format!("Stopped early{not_ready}")) });
    }
    let s = result.map_err(|e| format!("{} {}", say(e), if ready.is_ok() { "" } else { "The tape has to be erased before you can use it." }).trim_end().to_string())?;
    let tested = Tested { marked, ..numbers(&s, &warnings) };
    let (result, text) = judge(&tested, bytes);
    let done_so = Record { tested: Some(tested.clone()), done: done.into(), ..watch.record.clone() };
    if let Some(p) = Point::from_record(&done_so) {
        library.keep_health(serial, p);
    }
    Ok(Ending { done, checked: true, tested: Some(tested), ..Ending::new(if ready.is_ok() { result } else { "warn" }, format!("{text}{not_ready}")) })
}

fn empty_again(library: &Library, drive: &mut crate::real::AnyDrive, serial: &str, name: &str) -> Answer<()> {
    let (mut w, _) = Writer::begin(drive, serial).map_err(say)?;
    let v = openlto_ltfs::format_with(&mut w, name, "", library.settings().block()).map_err(say)?;
    library.real.keys.note(serial, None)?;
    library.introduce(serial, name);
    library.learn(serial, drive, v)
}

fn judge(t: &Tested, bytes: u64) -> (&'static str, &'static str) {
    if grade(t, bytes * 2) == Grade::Poor {
        ("warn", "Passed, with many rewrites")
    } else if !t.warnings.is_empty() {
        ("warn", "Passed, with a warning")
    } else if bytes >= LONG_ENOUGH * 1_000_000_000 && t.write.min(t.read) < SLOW {
        ("warn", "Passed, but slow")
    } else {
        ("good", "Passed")
    }
}

/// At most 60 stretches, which is enough for a picture. The worst of those that are put together counts.
fn fewer(steps: &[Step]) -> Vec<(u64, f64, Option<f64>)> {
    let most = |a: Option<f64>, b: Option<f64>| if a.unwrap_or(-1.0) >= b.unwrap_or(-1.0) { a } else { b };
    let together = |c: &[Step]| Some((c.last()?.bytes, c.iter().map(|s| s.speed).fold(f64::MAX, f64::min) * 1e6, c.iter().map(|s| s.rewrites).fold(None, most)));
    steps.chunks(steps.len().div_ceil(60).max(1)).filter_map(together).collect()
}

fn numbers(s: &Summary, warnings: &[Alert]) -> Tested {
    let warnings = warnings.iter().map(|a| format!("{} {}", a.meaning(), a.what_to_do())).collect();
    let (range, mb) = (|v: Speed| Some((v.slowest * 1e6, v.fastest * 1e6)), |n: Option<u64>| n.map(|n| n << 20));
    let l = s.life.clone();
    Tested {
        write: s.write.average * 1e6,
        read: s.read.average * 1e6,
        hottest: s.hottest,
        rewrites: s.rewrites,
        write_retries: s.write_retries,
        read_retries: s.read_retries,
        warnings,
        write_range: range(s.write),
        read_range: range(s.read),
        steps: fewer(&s.steps),
        took: mb(s.took_mb),
        corrections: s.corrections,
        read_again: s.read_again,
        marked: false,
        capacity: s.capacity,
        maker: l.maker,
        made: l.made,
        loads: l.loads,
        life_written: mb(l.written_mb),
        life_read: mb(l.read_mb),
        life_write_retries: l.write_retries,
        failed_writes: l.failed_writes,
        life_read_retries: l.read_retries,
        failed_reads: l.failed_reads,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_numbers_mean() {
        let t = |write: f64, read: f64, rewrites| Tested { write: write * 1e6, read: read * 1e6, rewrites, ..Tested::default() };
        let warned = |t| Tested { warnings: vec!["Something.".into()], ..t };
        let long = 50_000_000_000;
        assert_eq!(judge(&t(159.0, 165.0, Some(5.0)), long), ("good", "Passed"));
        assert_eq!(judge(&warned(t(159.0, 165.0, Some(5.0))), long), ("warn", "Passed, with a warning"));
        assert_eq!(judge(&warned(t(60.0, 165.0, Some(180.0))), long).1, "Passed, with many rewrites");
        assert_eq!(judge(&t(159.0, 60.0, None), long).1, "Passed, but slow");
        assert_eq!(judge(&t(60.0, 60.0, None), 5_000_000_000).1, "Passed", "too short to tell");
    }
}
