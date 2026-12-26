//! Backups that start by themselves: at certain times, or when somebody puts in their tape. Also the news about all jobs,
//! for the messages Windows shows when OpenLTO's window isn't in front.

use crate::job::{self, Running};
use crate::library::{now, KnownJob, Library};
use crate::{admin, lock, Answer};
use openlto_engine::now::{from_local, local};
use openlto_ltfs::Time;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// When a backup starts by itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct When {
    /// 0 is Sunday. None for no fixed times.
    pub days: Vec<u8>,
    /// By the clock on the wall, as in 02:30.
    pub at: String,
    /// Somebody puts in one of its tapes. Then only that tape is brought up to date.
    pub on_tape: bool,
    /// When this was chosen. What would have been before that isn't made up for.
    pub since: i64,
}

impl When {
    /// Complains about something nobody can mean. The window's own fields don't allow it.
    pub fn check(&self) -> Answer<()> {
        if self.days.iter().any(|d| *d > 6) || !self.days.is_empty() && self.minutes().is_none() {
            return Err("Choose at least one day, and a time such as 02:30.".into());
        }
        Ok(())
    }

    fn minutes(&self) -> Option<i64> {
        let (h, m) = self.at.split_once(':')?;
        let (h, m): (i64, i64) = (h.parse().ok()?, m.parse().ok()?);
        ((0..24).contains(&h) && (0..60).contains(&m)).then_some(h * 60 + m)
    }

    /// The newest time it should have started by itself. A change of the clocks doesn't confuse it.
    fn last_time(&self, now: i64) -> Option<i64> {
        let minutes = self.minutes()?;
        let today = on_the_wall(now).div_euclid(DAY);
        (0..=7).map(|back| today - back).filter(|d| self.days.contains(&((d + 4).rem_euclid(7) as u8))).map(|d| from_local(d * DAY + minutes * 60).seconds).find(|t| *t <= now)
    }

    /// The next time it starts, for showing it.
    pub fn next_time(&self, now: i64) -> Option<i64> {
        let minutes = self.minutes()?;
        let today = on_the_wall(now).div_euclid(DAY);
        (0..=7).map(|ahead| today + ahead).filter(|d| self.days.contains(&((d + 4).rem_euclid(7) as u8))).map(|d| from_local(d * DAY + minutes * 60).seconds).find(|t| *t > now)
    }
}

const DAY: i64 = 86_400;

/// What a clock on the wall shows, as if it were UTC.
fn on_the_wall(t: i64) -> i64 {
    let [y, mo, d, h, mi, s] = local(Time { seconds: t, nanos: 0 });
    Time::parse(&format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")).map_or(t, |t| t.seconds)
}

/// Long enough to say no, for somebody who put the tape in for something else.
const GRACE: i64 = 30;

/// A backup that's about to start.
#[derive(Debug, Clone, Serialize)]
struct Coming {
    name: String,
    at: i64,
    /// The tape somebody put in. Nothing if it's time for it.
    tape: Option<String>,
    tape_name: String,
}

/// Something to tell people about.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct News {
    pub title: String,
    pub text: String,
}

#[derive(Default)]
struct State {
    /// The tape in the drive at the last look. The outer one is missing before the first look.
    tape: Option<Option<String>>,
    coming: Option<Coming>,
    /// Backups whose time has come, but whose tape isn't there: the job and its tapes' names.
    waiting: Vec<(String, Vec<String>)>,
    /// Said no to, or couldn't start: not again for the same time.
    skipped: HashMap<String, i64>,
    /// The newest line in the history that was told about.
    told: Option<u64>,
    /// The tape that a running job asked for, so that it's only told once.
    asked: Option<String>,
    news: Vec<News>,
}

pub struct Planner {
    library: Arc<Library>,
    running: Arc<Running>,
    state: Mutex<State>,
}

impl Planner {
    pub fn new(library: &Arc<Library>, running: &Arc<Running>) -> Planner {
        Planner { library: library.clone(), running: running.clone(), state: Mutex::default() }
    }

    /// For the window.
    pub fn plans(&self) -> Value {
        let s = lock(&self.state);
        let next: HashMap<String, i64> = self.library.jobs().into_iter().filter(|j| j.elsewhere().is_none()).filter_map(|j| Some((j.name, j.when.next_time(now())?))).collect();
        json!({ "coming": s.coming, "waiting": s.waiting.iter().map(|(name, tapes)| json!({ "name": name, "tapes": tapes })).collect::<Vec<_>>(), "next": next, "busy": self.running.busy(), "now": now() })
    }

    /// What there is to tell since the last time somebody asked.
    pub fn news(&self) -> Vec<News> {
        std::mem::take(&mut lock(&self.state).news)
    }

    /// Doesn't wait any longer.
    pub fn start_now(&self) {
        if let Some(c) = &mut lock(&self.state).coming {
            c.at = 0;
        }
    }

    pub fn not_now(&self) {
        let mut s = lock(&self.state);
        if let Some(c) = s.coming.take() {
            s.skipped.insert(c.name, now());
        }
    }

    /// Looks whether there's something to do, every few seconds.
    pub fn tick(&self, now: i64) {
        let mut s = lock(&self.state);
        self.tell(&mut s);
        if self.running.busy() {
            s.coming = None;
            return;
        }
        let jobs: Vec<KnownJob> = self.library.jobs().into_iter().filter(|j| j.elsewhere().is_none()).collect();
        s.skipped.retain(|name, _| jobs.iter().any(|j| j.name == *name));
        let due = |s: &State| -> Vec<&KnownJob> { jobs.iter().filter(|j| self.is_due(j, now, s.skipped.get(&j.name).copied())).collect() };
        let watched = jobs.iter().any(|j| j.when.on_tape) || due(&s).iter().any(|j| self.library.tape(&j.tape).is_ok_and(|t| t.real));
        if !watched {
            s.tape = None;
        }
        // The drive can take a while to answer, and the window mustn't wait for that.
        drop(s);
        let there = if watched { self.in_drive() } else { None };
        let mut s = lock(&self.state);
        if self.running.busy() {
            s.coming = None;
            return;
        }
        let due = due(&s);
        let before = if watched { s.tape.replace(there.clone()) } else { None };

        // Taken out again, so that wasn't meant.
        if s.coming.as_ref().is_some_and(|c| c.tape.is_some() && c.tape != there) {
            s.coming = None;
        }
        // What's in the drive when OpenLTO starts wasn't put in just now.
        if let (Some(before), Some(tape)) = (before, &there) {
            if before.as_ref() != Some(tape) && s.coming.is_none() {
                if let Some(j) = jobs.iter().find(|j| j.when.on_tape && (j.tape == *tape || j.second == *tape)) {
                    s.coming = Some(Coming { name: j.name.clone(), at: now + GRACE, tape: Some(tape.clone()), tape_name: self.name(tape) });
                    let news = News { title: format!("{} starts in 30 seconds", j.name), text: format!("You inserted \"{}\". To cancel, open OpenLTO.", self.name(tape)) };
                    s.news.push(news);
                }
            }
        }
        let at_hand = |j: &KnownJob| [&j.tape, &j.second].into_iter().any(|t| self.library.tape(t).is_ok_and(|k| !k.real || Some(t) == there.as_ref()));
        let (ready, missing): (Vec<&KnownJob>, Vec<&KnownJob>) = due.into_iter().partition(|j| at_hand(j));
        if let (None, Some(j)) = (&s.coming, ready.first()) {
            s.coming = Some(Coming { name: j.name.clone(), at: now + GRACE, tape: None, tape_name: String::new() });
        }
        let waiting: Vec<(String, Vec<String>)> = missing.iter().map(|j| (j.name.clone(), [&j.tape, &j.second].into_iter().filter_map(|t| Some(self.library.tape(t).ok()?.name)).collect())).collect();
        for (name, tapes) in &waiting {
            if !s.waiting.iter().any(|w| w.0 == *name) {
                let which = tapes.iter().map(|t| format!("\"{t}\"")).collect::<Vec<_>>().join(" or ");
                let text = if tapes.is_empty() { "Its tape isn't in OpenLTO's list anymore. Choose another one.".into() } else { format!("Put {which} in the drive, and it starts automatically.") };
                s.news.push(News { title: format!("It's time for {}", name), text });
            }
        }
        s.waiting = waiting;

        if let Some(c) = s.coming.take_if(|c| c.at <= now) {
            // Whatever comes of it, that was it for this time.
            s.skipped.insert(c.name.clone(), now);
            drop(s);
            if let Err(e) = self.start(&c) {
                lock(&self.state).news.push(News { title: format!("{} couldn't start", c.name), text: e });
            }
        }
    }

    fn start(&self, c: &Coming) -> Answer<()> {
        let job = self.library.jobs().into_iter().find(|j| j.name == c.name).ok_or("It isn't in your saved backups anymore.")?;
        admin::wait_for_drives(Duration::from_secs(30));
        let choice = job.wanted.choice(&self.library)?;
        job::backup(&self.running, &self.library, job, choice, false, c.tape.as_deref())
    }

    /// Whether its time has come and nobody has run it since.
    fn is_due(&self, j: &KnownJob, now: i64, skipped: Option<i64>) -> bool {
        let Some(time) = j.when.last_time(now).filter(|t| *t >= j.when.since && skipped.is_none_or(|s| s < *t)) else { return false };
        !self.library.activity().iter().any(|r| r.kind == "backup" && r.name == j.name && r.started >= time)
    }

    fn in_drive(&self) -> Option<String> {
        let d = self.library.real.look(self.running.uses_drive(), None);
        (d["state"] == "ready").then(|| d["tape"]["serial"].as_str().map(String::from)).flatten()
    }

    fn name(&self, tape: &str) -> String {
        self.library.tape(tape).map_or_else(|_| tape.into(), |t| t.name)
    }

    /// Collects what happened to jobs since the last look.
    fn tell(&self, s: &mut State) {
        let all = self.library.activity();
        let newest = all.iter().filter(|r| r.result != "run").map(|r| r.id).max().unwrap_or(0);
        let told = *s.told.get_or_insert(newest);
        let mut fresh: Vec<_> = all.iter().filter(|r| r.id > told && r.result != "run" && r.kind != "check_drive").collect();
        fresh.sort_by_key(|r| r.id);
        // One that's still running comes later, even if the one after it is done. That doesn't happen now, since they take turns.
        for r in fresh {
            s.told = Some(r.id);
            let what = called(&r.kind, &r.name, &r.tape_name);
            let title = match r.result.as_str() {
                "good" => format!("{what} is done"),
                "warn" => format!("{what} finished, but with a warning"),
                _ => format!("{what} didn't finish"),
            };
            let on = if r.kind == "backup" { format!(" on \"{}\"", r.tape_name) } else { String::new() };
            s.news.push(News { title, text: format!("{}{on}.{}", r.text.trim_end_matches('.'), if r.alerts.is_empty() { "" } else { " The drive gave a warning. OpenLTO shows what to do." }) });
        }
        let need = self.running.now().and_then(|n| n.need.map(|need| (called(&n.kind, &n.name, &n.tape_name), need)));
        let asked = need.as_ref().map(|(_, n)| format!("{} {}", n.tape, n.another));
        if asked != s.asked {
            if let Some((name, n)) = &need {
                s.news.push(if n.another {
                    News { title: format!("\"{}\" is full", n.name), text: format!("Put another tape in the drive to continue {name}.") }
                } else {
                    News { title: format!("Put in \"{}\"", n.name), text: format!("{} continues automatically once it's in the drive.{}", name, if n.kept.is_empty() { String::new() } else { format!(" You keep it here: {}.", n.kept) }) }
                });
            }
            s.asked = asked;
        }
    }
}

/// What a message calls a job. A restore's own name is that of a folder on the tape.
fn called(kind: &str, name: &str, tape: &str) -> String {
    match kind {
        "test" => format!("The test of \"{tape}\""),
        "check" => format!("The check of \"{tape}\""),
        "copy" => format!("The copy of \"{name}\""),
        "restore" => "Your restore".into(),
        _ => name.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openlto_engine::now::midnight;

    #[test]
    fn a_restore_is_not_called_by_its_folder() {
        assert_eq!(called("restore", "2026-12-24 19.52.36, incremental", "Home"), "Your restore");
        assert_eq!(called("backup", "Photos", "Home"), "Photos");
    }

    #[test]
    fn times() {
        let at = |day: &str, h: i64, m: i64| midnight(day).unwrap().seconds + h * 3600 + m * 60;
        let w = |days: &[u8], at: &str| When { days: days.to_vec(), at: at.into(), ..When::default() };
        // 2026-12-24 is a Thursday.
        let weekdays = w(&[1, 2, 3, 4, 5], "02:30");
        assert_eq!(weekdays.last_time(at("2026-12-24", 2, 30)), Some(at("2026-12-24", 2, 30)));
        assert_eq!(weekdays.last_time(at("2026-12-24", 2, 29)), Some(at("2026-12-23", 2, 30)));
        assert_eq!(weekdays.last_time(at("2026-12-28", 1, 0)), Some(at("2026-12-25", 2, 30)), "not on the weekend");
        assert_eq!(weekdays.next_time(at("2026-12-25", 2, 30)), Some(at("2026-12-28", 2, 30)));
        let sundays = w(&[0], "23:59");
        assert_eq!((sundays.last_time(at("2026-12-27", 23, 58)), sundays.next_time(at("2026-12-27", 23, 58))), (Some(at("2026-12-20", 23, 59)), Some(at("2026-12-27", 23, 59))));
        assert_eq!((w(&[], "02:30").last_time(1_800_000_000), w(&[], "").next_time(1_800_000_000)), (None, None));
        for bad in [w(&[7], "02:30"), w(&[1], ""), w(&[1], "24:00"), w(&[1], "2:60"), w(&[1], "now")] {
            assert!(bad.check().is_err(), "{bad:?}");
        }
        assert!(w(&[], "").check().is_ok() && weekdays.check().is_ok());
    }
}
