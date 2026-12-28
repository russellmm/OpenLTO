//! The one thing that can be going on at a time: a backup, a restore, a check or a test of the drive.

pub mod copy;
mod tally;
pub mod trial;

use crate::library::{NOT_ALL_COMPARED, CHECK_STOPPED, NOTHING_NEW_NOT_VERIFIED, NOT_ALL_VERIFIED, NOT_VERIFIED, PUT_OFF, now, Amounts, KnownJob, KnownTape, Library, OnTape, Record, Tested, Trouble, MOST_PROBLEMS};
use crate::health::{Point, SoFar, Whole};
use crate::catalog::Catalog;
use crate::previews::{FromTape, Previews};
use tally::{Left, Tallies, Web};
use crate::real::{warning, AnyDrive};
use crate::{lock, say, Answer};
use openlto_drive::health::{self, Counters};
use openlto_drive::heat::{Heard, Tell, COLD, TOO_HOT};
use openlto_drive::tape::Writer;
use openlto_drive::Alert;
use openlto_engine::backup::{Checked, End, Job};
use openlto_engine::choose::Amount;
use openlto_engine::uranium::open_any;
use openlto_engine::{paths, shrink, Choice, Destination, Existing, Fetch, Outcome, Plan, Problem, Progress, Watch};
use openlto_ltfs::{Index, State};
use serde::Serialize;
use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How it's going, for the window.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Now {
    pub kind: String,
    pub name: String,
    pub tape_name: String,
    /// getting-ready, looking, winding, writing, saving, finishing, checking, listing, restoring, ejecting or waiting. For a test of
    /// the drive also erasing, basics or jumping.
    pub step: String,
    pub done: Amounts,
    pub all: Amounts,
    /// Bytes per second over the last few seconds. Nothing while it's too early to say.
    pub speed: Option<f64>,
    /// And since the current part of the job began, which is copying or verifying.
    pub average: Option<f64>,
    /// For everything, going by the averages.
    pub seconds_left: Option<f64>,
    /// The time left for a job that does one thing, and for copying and verifying if it does both.
    pub left: Option<Left>,
    pub copying: Option<Left>,
    pub verifying: Option<Left>,
    pub buffer: f32,
    /// For files from the internet.
    pub download: Option<Download>,
    /// The file it's at, how large that is, and how much of it is done.
    pub file: String,
    pub file_size: u64,
    pub file_done: u64,
    pub started: i64,
    /// Seconds since the job began, and since its current part did, which is copying or verifying on a tape.
    pub elapsed: f64,
    pub elapsed_part: f64,
    /// When that was. A clock that's set in the meantime doesn't matter here.
    #[serde(skip)]
    pub began: Option<Instant>,
    #[serde(skip)]
    pub part_began: Option<Instant>,
    pub stopping: bool,
    /// Whether a check follows the writing.
    pub check: bool,
    /// For a check: it only reads what wasn't verified yet, of one backup or of a tape.
    pub part: bool,
    /// How much of the tape is wound off its cartridge, from 0 to 1, as far as OpenLTO can guess.
    pub reel: Option<f64>,
    /// The tape it's waiting for.
    pub need: Option<Need>,
    /// Which copy of a backup this is, if it's made twice: 1 or 2.
    pub copy: u8,
    /// What the drive has warned about since the job began, the way the window shows it.
    pub warnings: Vec<serde_json::Value>,
    /// What the drive has counted with the tape that's in it now. Nothing for practice tapes.
    pub so_far: Option<SoFar>,
    /// The tapes it's known to need from the start, besides the first one.
    #[serde(skip)]
    pub tapes: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Download {
    pub done: u64,
    pub all: u64,
    pub speed: Option<f64>,
    /// The tape waits until there's enough in memory.
    pub waiting: bool,
}

/// A tape somebody has to put in.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Need {
    /// Any other tape, because this one is full. If not, exactly this one.
    pub another: bool,
    /// It's for the second copy of a backup, which can also wait until some other day.
    pub copy: bool,
    /// For copying a tape to another: "read" for the old one, and "write" for the new one.
    pub role: &'static str,
    pub tape: String,
    pub name: String,
    pub kept: String,
    pub real: bool,
    /// The tapes that have to stay as they are.
    pub used: Vec<String>,
    /// What isn't done yet, or for exactly this tape, what has to come from it.
    pub left: Amounts,
}

#[derive(Default)]
pub struct Running {
    now: Mutex<Option<Now>>,
    /// Held by whatever uses a tape.
    taken: AtomicBool,
    stop: AtomicBool,
    /// How warm the real drive was last, during what's going on now. 0 if it isn't known.
    degrees: AtomicU64,
    /// The most that was.
    hottest: AtomicU64,
    /// It was stopped because the drive got too hot.
    hot: AtomicBool,
    warned: Mutex<Warned>,
    /// It waits for a tape, and doesn't use any.
    waiting: AtomicBool,
    /// Somebody does something with a tape while it waits.
    hands: AtomicBool,
    given: Mutex<Option<String>>,
    /// What a backup has downloaded, and since when the tape winds. The drive does nothing else then, so the backup can't say.
    arrived: Mutex<(Option<Instant>, Arc<AtomicU64>)>,
    /// The tapes that belong to what's going on now.
    tapes: Mutex<Vec<String>>,
}

/// The drive's warnings.
#[derive(Default)]
struct Warned {
    /// The ones it had at the last look, and for which tape. It keeps them after a job, and they aren't news to the next one.
    last: (String, Vec<Alert>),
    /// New ones since the job began, and with which tape.
    new: Vec<(String, Alert)>,
}

/// Said when something else can't start yet.
pub const BUSY: &str = "OpenLTO is still busy with a tape. Wait until it's done, or stop it first.";

/// Somebody doesn't have the tape that a restore asks for.
const LOST: &str = "";

/// How the result ends if the drive got too hot. The window looks for this.
const HOT: &str = ": the drive was too hot";

/// As long as this exists, nothing else can use a tape.
pub struct Alone(Arc<Running>);

/// Something done with a tape while a job waits for one.
pub struct Between(Arc<Running>);

impl Drop for Between {
    fn drop(&mut self) {
        self.0.hands.store(false, Ordering::SeqCst);
    }
}

impl Drop for Alone {
    fn drop(&mut self) {
        *lock(&self.0.now) = None;
        lock(&self.0.tapes).clear();
        // It doesn't wait for a tape anymore, whichever way it ended.
        self.0.waiting.store(false, Ordering::SeqCst);
        self.0.taken.store(false, Ordering::SeqCst);
    }
}

impl Running {
    pub fn alone(self: &Arc<Self>) -> Answer<Alone> {
        if self.taken.swap(true, Ordering::SeqCst) {
            return Err(BUSY.into());
        }
        self.stop.store(false, Ordering::SeqCst);
        self.hot.store(false, Ordering::SeqCst);
        self.degrees.store(0, Ordering::SeqCst);
        self.hottest.store(0, Ordering::SeqCst);
        lock(&self.warned).new.clear();
        Ok(Alone(self.clone()))
    }

    /// Nothing if no job is waiting for a tape, or somebody already does something in the meantime.
    fn between(self: &Arc<Self>) -> Option<Between> {
        if self.hands.swap(true, Ordering::SeqCst) {
            return None;
        }
        let b = Between(self.clone());
        self.waiting.load(Ordering::SeqCst).then_some(b)
    }

    /// The same for a person. The job looks for its tape every few seconds, and they shouldn't be turned away because of that.
    fn between_soon(self: &Arc<Self>) -> Option<Between> {
        let begun = Instant::now();
        loop {
            let b = self.between();
            if b.is_some() || !self.waiting.load(Ordering::SeqCst) || begun.elapsed() > Duration::from_secs(5) {
                return b;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// For the things a person does with tapes. They're also possible while a job waits for one.
    pub fn hands(self: &Arc<Self>) -> Answer<(Option<Between>, Option<Alone>)> {
        match self.between_soon() {
            Some(b) => Ok((Some(b), None)),
            None => Ok((None, Some(self.alone()?))),
        }
    }

    /// Complains if the waiting job has something on this tape.
    pub fn leave_alone(&self, tape: &str) -> Answer<()> {
        match lock(&self.now).as_ref().and_then(|n| n.need.as_ref()) {
            Some(n) if n.used.iter().any(|t| t == tape) => Err("OpenLTO is using that tape for the current job.".into()),
            _ => Ok(()),
        }
    }

    /// Whether the job that's running has anything to do with this tape.
    pub fn uses(&self, tape: &str) -> bool {
        lock(&self.tapes).iter().any(|t| t == tape)
    }

    /// Whether the drive can't be asked anything right now.
    pub fn uses_drive(&self) -> bool {
        self.busy() && !self.waiting.load(Ordering::SeqCst) || self.hands.load(Ordering::SeqCst)
    }

    pub fn busy(&self) -> bool {
        self.taken.load(Ordering::SeqCst)
    }

    pub fn now(&self) -> Option<Now> {
        let mut n = lock(&self.now).clone()?;
        n.stopping = self.stop.load(Ordering::SeqCst);
        let since = |t: Option<Instant>| t.map_or(0.0, |t| t.elapsed().as_secs_f64());
        (n.elapsed, n.elapsed_part) = (since(n.began), since(n.part_began));
        if let Some(d) = n.download.as_mut().filter(|_| n.step == "winding") {
            let (since, arrived) = lock(&self.arrived).clone();
            d.done = arrived.load(Ordering::Relaxed).min(d.all);
            d.speed = since.map(|s| s.elapsed().as_secs_f64()).filter(|s| *s >= 2.0).map(|s| d.done as f64 / s);
        }
        Some(n)
    }

    /// How warm the real drive is, if something is using it that asks.
    pub fn degrees(&self) -> Option<u64> {
        Some(self.degrees.load(Ordering::SeqCst)).filter(|d| *d > 0)
    }

    /// What the drive says while it works with this tape.
    fn hear(&self, tape: &str, heard: Heard) {
        match heard {
            Heard::Degrees(degrees) => {
                self.degrees.store(degrees, Ordering::SeqCst);
                self.hottest.fetch_max(degrees, Ordering::SeqCst);
                if degrees >= TOO_HOT {
                    self.too_hot();
                }
            }
            Heard::Alerts(alerts) => {
                // It knows better than OpenLTO when it's too hot.
                if alerts.contains(&Alert(Alert::TEMPERATURE)) && self.degrees().is_none_or(|d| d >= COLD) {
                    self.too_hot();
                }
                self.warned(tape, alerts);
            }
            // Only whoever knows where the counters began can say something about them. See `Reporter::listener`.
            Heard::Counted(_) => {}
        }
    }

    fn too_hot(&self) {
        // Somebody who already stopped it isn't told that it was the heat.
        if !self.stop.swap(true, Ordering::SeqCst) {
            self.hot.store(true, Ordering::SeqCst);
        }
    }

    fn warned(&self, tape: &str, alerts: Vec<Alert>) {
        let mut w = lock(&self.warned);
        let same = w.last.0 == tape;
        for a in alerts.iter().copied().filter(|a| a.worth_keeping()) {
            let old = w.last.1.contains(&a) && (same || !a.with_tape());
            if !old && !w.new.iter().any(|(t, n)| *n == a && (t == tape || !a.with_tape())) {
                w.new.push((tape.into(), a));
            }
        }
        w.last = (tape.into(), alerts);
        let new = unique(w.new.iter().map(|(_, a)| *a));
        drop(w);
        if let Some(n) = lock(&self.now).as_mut() {
            n.warnings = new.into_iter().map(warning).collect();
        }
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// Each one once, in order.
fn unique(alerts: impl Iterator<Item = Alert>) -> Vec<Alert> {
    let mut all: Vec<Alert> = alerts.collect();
    all.sort_by_key(|a| a.0);
    all.dedup();
    all
}

/// Passes on how it's going, but not for every half a megabyte.
struct Reporter {
    running: Arc<Running>,
    library: Arc<Library>,
    /// What the history says about it.
    record: Record,
    last: Instant,
    /// When, and how much was done by then, over the last few seconds.
    trail: VecDeque<(Instant, u64)>,
    /// The same for what's downloaded.
    web_trail: VecDeque<(Instant, u64)>,
    tallies: Tallies,
    /// Added to what's reported, for a job with several tapes.
    before: Amount,
    all: Option<Amount>,
    /// A backup reads back what it wrote on this tape.
    checking: bool,
    /// It has begun with that, and isn't at the next tape yet.
    verifying: bool,
    /// How much of the tape is wound off at the beginning, and how much more with each byte.
    reel: (f64, f64),
    /// A backup left its real tape in the drive.
    in_drive: bool,
}

impl Reporter {
    const EVERY: Duration = Duration::from_millis(100);
    const TRAIL: Duration = Duration::from_secs(5);
    /// A download comes in larger pieces.
    const WEB_TRAIL: Duration = Duration::from_secs(20);

    fn new(running: &Arc<Running>, library: &Arc<Library>, record: Record) -> Reporter {
        Reporter { running: running.clone(), library: library.clone(), record, last: Instant::now(), trail: VecDeque::new(), web_trail: VecDeque::new(), tallies: Tallies::default(), before: Amount::default(), all: None, checking: false, verifying: false, reel: (0.0, 0.0), in_drive: false }
    }

    /// Writes down how it went.
    fn close(&mut self, mut end: Ending) {
        // It may have become too hot at the very end, when everything was done already.
        if self.running.hot.load(Ordering::SeqCst) && end.text.starts_with("Stopped") {
            end.text += HOT;
        }
        if end.result == "bad" && self.record.kind == "backup" {
            self.library.refresh(&self.record.tape);
        }
        let record = &mut self.record;
        (record.result, record.text, record.done, record.folder, record.checked) = (end.result.into(), end.text, end.done.into(), end.folder, end.checked);
        record.unchanged = end.unchanged.map(Amounts::from);
        record.unproven = end.unproven;
        record.unknown = end.unknown;
        record.took = end.took;
        record.frozen = end.frozen;
        // A test says it by itself.
        record.alerts = if end.tested.is_some() { vec![] } else { unique(lock(&self.running.warned).new.iter().map(|(_, a)| *a)).iter().map(|a| a.0).collect() };
        record.tested = end.tested;
        record.problem_count = end.problems.len();
        record.problems = end.problems.into_iter().take(MOST_PROBLEMS).map(|p| Trouble { path: p.path.display().to_string(), what: say(p.what) }).collect();
        record.ended = Some(now());
        self.library.record(self.record.clone());
    }

    /// Begins with the second copy of a backup. It has a record of its own.
    fn second_copy(&mut self, tape: &KnownTape) {
        self.running.hottest.store(0, Ordering::SeqCst);
        lock(&self.running.warned).new.clear();
        let first = &self.record;
        let mut record = Record { kind: first.kind.clone(), name: first.name.clone(), pass: first.pass, tape: tape.serial.clone(), tape_name: tape.name.clone(), started: now(), result: "run".into(), text: "Running".into(), ..Record::default() };
        record.id = self.library.record(record.clone());
        (self.record, self.before, self.all, self.checking, self.reel) = (record, Amount::default(), None, false, (0.0, 0.0));
        (self.tallies, self.verifying) = (Tallies::default(), false);
        self.trail.clear();
        self.change(|n| *n = Now { kind: n.kind.clone(), name: n.name.clone(), check: n.check, started: n.started, began: n.began, part_began: Some(Instant::now()), tape_name: tape.name.clone(), step: "looking".into(), copy: 2, ..Now::default() });
    }

    /// Goes on with this tape, or begins with it.
    fn turn_to(&mut self, tape: &KnownTape) {
        self.change(|n| n.tape_name = tape.name.clone());
        let r = &mut self.record;
        if r.tapes.is_empty() {
            r.tapes.push(r.tape_name.clone());
        }
        if !r.tapes.contains(&tape.name) {
            r.tapes.push(tape.name.clone());
        }
        (r.tape, r.tape_name) = (tape.serial.clone(), tape.name.clone());
        lock(&self.running.tapes).push(tape.serial.clone());
        self.library.record(self.record.clone());
    }

    /// For the picture of the reels: the tape is wound this far, and this much more when `bytes` are done.
    fn wind(&mut self, from: f64, more: f64, bytes: u64) {
        self.reel = (from, if bytes == 0 { 0.0 } else { more / bytes as f64 });
        self.change(|n| n.reel = Some(from));
    }

    /// Waits until somebody puts in a tape, and says which one. Nothing if they stopped the job instead, and [`LOST`] if
    /// they don't have it.
    fn wait_for(&mut self, need: Need) -> Option<String> {
        const LOOK: Duration = Duration::from_secs(3);
        let running = self.running.clone();
        let exactly = (!need.another).then(|| need.tape.clone());
        let (done, all) = (self.before, self.all.unwrap_or_default());
        *lock(&running.given) = None;
        self.trail.clear();
        self.change(|n| (n.step, n.done, n.all, n.speed, n.seconds_left, n.need) = ("waiting".into(), done.into(), all.into(), None, None, Some(need)));
        running.waiting.store(true, Ordering::SeqCst);
        let mut looked: Option<Instant> = None;
        let found = loop {
            if self.stop() {
                break None;
            }
            let given = lock(&running.given).take();
            if given.is_some() {
                break given;
            }
            if let Some(tape) = exactly.as_ref().filter(|_| looked.is_none_or(|t| t.elapsed() > LOOK)) {
                if running.between().is_some_and(|_hands| self.library.real.holds(tape)) {
                    break exactly.clone();
                }
                looked = Some(Instant::now());
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        // Whoever is getting a tape ready right now finishes that first.
        while running.hands.swap(true, Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(50));
        }
        running.waiting.store(false, Ordering::SeqCst);
        running.hands.store(false, Ordering::SeqCst);
        self.change(|n| (n.step, n.need) = ("getting-ready".into(), None));
        found
    }

    /// Hands back a real tape that's done.
    fn eject(&mut self) {
        self.change(|n| (n.step, n.speed, n.seconds_left) = ("ejecting".into(), None, None));
        // If the drive doesn't want to, there's still its button.
        let _ = self.library.real.eject();
        self.in_drive = false;
    }

    /// Keeps what the drive counted since `before`, for the tape's own history. Says how many bytes it was given to write, and
    /// what was left of them after compressing.
    fn wear(&self, tape: &KnownTape, drive: &mut AnyDrive, before: &Counters, wrote: u64, read: u64, whole: Whole) -> Option<(u64, u64)> {
        if !tape.real {
            return None;
        }
        let w = health::since(drive, before)?;
        let packed = w.given.zip(w.left);
        {
            if let Ok(a) = drive.alerts() {
                self.running.hear(&tape.serial, Heard::Alerts(a));
            }
            let alerts = unique(lock(&self.running.warned).new.iter().filter(|(t, a)| *t == tape.serial && a.with_tape()).map(|(_, a)| *a));
            let mut p = Point::new(&self.record, &w, wrote, read, self.running.hottest.load(Ordering::SeqCst), whole);
            p.alerts = alerts.iter().map(|a| a.0).collect();
            self.library.keep_health(&tape.serial, p);
        }
        packed
    }

    /// For the drive with this tape: hears its temperature, its warnings and what it counts, and ends the job cleanly if it's
    /// too hot.
    fn listener(&self, tape: &str) -> Tell {
        let (running, tape) = (self.running.clone(), tape.to_string());
        let mut first: Option<Counters> = None;
        self.change(|n| n.so_far = None);
        Box::new(move |heard| match heard {
            Heard::Counted(now) => {
                let so_far = first.get_or_insert_with(|| now.clone()).until(&now).map(|w| SoFar::new(&w));
                if let Some(n) = lock(&running.now).as_mut() {
                    n.so_far = so_far;
                }
            }
            heard => running.hear(&tape, heard),
        })
    }

    /// Says how long it still takes. A restore may know that better (`known`).
    fn estimate(&self, known: Option<f64>) {
        let (t, copy) = (&self.tallies, self.record.kind == "copy");
        self.change(|n| {
            n.average = t.average();
            if copy || n.kind == "backup" && n.check {
                let (c, v) = (t.copying(copy), t.verifying());
                (n.copying, n.verifying) = (Some(c), Some(v));
                n.seconds_left = c.average.zip(v.average).map(|(c, v)| c + v);
            } else {
                let left = known.map_or_else(|| t.left(), |k| Left { average: Some(k), lately: None });
                (n.left, n.seconds_left) = (Some(left), left.average);
            }
            // While it's finishing, nobody knows.
            n.seconds_left = n.seconds_left.filter(|s| *s > 0.0);
        });
    }

    fn change(&self, f: impl FnOnce(&mut Now)) {
        if let Some(n) = lock(&self.running.now).as_mut() {
            f(n);
        }
    }
}

impl Watch for Reporter {
    fn step(&mut self, what: &str) {
        self.trail.clear();
        self.web_trail.clear();
        // The first numbers of a step count, however soon they come.
        self.last = Instant::now().checked_sub(Self::EVERY).unwrap_or(self.last);
        self.checking = what == "Checking" && matches!(self.record.kind.as_str(), "backup" | "copy");
        let step = match what {
            "Winding the tape" => "winding",
            "Writing" => "writing",
            "Saving the list of files" => "saving",
            "Finishing the tape" => "finishing",
            "Checking" => "checking",
            "Checking the list of files" => "listing",
            "Restoring" => "restoring",
            "Copying from the tape" => "reading",
            "Copying to the tape" => "copying",
            _ => "getting-ready",
        };
        if step == "winding" {
            lock(&self.running.arrived).0 = Some(Instant::now());
        }
        // A small backup is verified before the tape is finished. Anything else after verifying is for the next tape.
        let verifying = self.checking || self.verifying && matches!(step, "finishing" | "listing");
        let another_part = std::mem::replace(&mut self.verifying, verifying) != verifying;
        self.change(|n| {
            if another_part {
                n.part_began = Some(Instant::now());
            }
            if step == "checking" {
                n.done = Amounts::default();
            }
            (n.step, n.speed, n.download) = (step.into(), None, None);
            (n.file, n.file_size, n.file_done) = Default::default();
        });
        self.tallies.step(step);
        self.estimate(None);
    }

    fn progress(&mut self, p: &Progress) {
        if self.last.elapsed() < Self::EVERY {
            return;
        }
        let at = Instant::now();
        self.last = at;
        let before = if self.checking { Amount::default() } else { self.before };
        let done = Amounts { files: before.files + p.files, bytes: before.bytes + p.bytes };
        let reel = (self.reel.0 + self.reel.1 * p.bytes as f64).clamp(0.0, 1.0);
        let all = self.all.filter(|_| !self.checking).map_or(Amounts { files: p.all_files, bytes: p.all_bytes }, Amounts::from);
        self.trail.push_back((at, done.bytes));
        while self.trail.len() > 2 && at - self.trail[1].0 > Self::TRAIL {
            self.trail.pop_front();
        }
        let (since, from) = self.trail[0];
        let passed = (at - since).as_secs_f64();
        let speed = (passed >= 1.0).then(|| done.bytes.saturating_sub(from) as f64 / passed);
        let to_go = all.bytes.saturating_sub(done.bytes);
        // What's on other tapes comes on top, at a usual speed.
        let known = p.left.map(|left| left + to_go.saturating_sub(p.all_bytes.saturating_sub(p.bytes)) as f64 / 100e6);
        let download = p.fetched.filter(|_| p.to_fetch > 0).map(|got| {
            self.web_trail.push_back((at, got));
            while self.web_trail.len() > 2 && at - self.web_trail[1].0 > Self::WEB_TRAIL {
                self.web_trail.pop_front();
            }
            let (since, from) = self.web_trail[0];
            let passed = (at - since).as_secs_f64();
            Download { done: got.min(p.to_fetch), all: p.to_fetch, speed: (passed >= 2.0).then(|| got.saturating_sub(from) as f64 / passed), waiting: p.waiting }
        });
        let web = download.as_ref().map(|d| {
            let since = lock(&self.running.arrived).0.map_or(0.0, |s| s.elapsed().as_secs_f64());
            Web { to_go: d.all - d.done, average: (since >= 10.0 && d.done > 0).then(|| d.done as f64 / since), lately: d.speed.filter(|s| *s > 0.0) }
        });
        self.tallies.see(at, (p.bytes, p.all_bytes), (done.bytes, all.bytes), web);
        self.change(|n| (n.done, n.all, n.speed, n.buffer, n.download, n.file, n.reel) = (done, all, speed, p.buffer, download, p.now.clone(), Some(reel)));
        self.change(|n| (n.file_size, n.file_done) = (p.now_size, p.now_done()));
        self.estimate(known);
    }

    fn stop(&self) -> bool {
        self.running.stop.load(Ordering::SeqCst)
    }
}

/// How something ended: good, warn or bad, in words, and the rest of the record.
struct Ending {
    result: &'static str,
    text: String,
    done: Amount,
    problems: Vec<Problem>,
    /// Bytes of tape, if it's known for all of it.
    took: Option<u64>,
    folder: String,
    checked: bool,
    unproven: Vec<OnTape>,
    unknown: u64,
    unchanged: Option<Amount>,
    frozen: u64,
    tested: Option<Tested>,
}

impl Ending {
    fn new(result: &'static str, text: impl Into<String>) -> Ending {
        Ending { result, text: text.into(), done: Amount::default(), problems: vec![], took: None, folder: String::new(), checked: false, unproven: vec![], unknown: 0, unchanged: None, frozen: 0, tested: None }
    }
}

/// Does the work on a thread of its own and writes down how it went. `alone` is from before the first question to the drive, so
/// that nothing else can start meanwhile.
fn begin(alone: Alone, running: &Arc<Running>, library: &Arc<Library>, first: Now, tape: String, work: impl FnOnce(&Arc<Library>, &mut Reporter) -> Answer<Ending> + Send + 'static) -> Answer<()> {
    let mut record = Record {
        kind: first.kind.clone(),
        name: first.name.clone(),
        tape,
        tape_name: first.tape_name.clone(),
        part: first.part,
        started: now(),
        result: "run".into(),
        text: "Running".into(),
        ..Record::default()
    };
    *lock(&running.tapes) = first.tapes.iter().cloned().chain([record.tape.clone()]).collect();
    record.id = library.record(record.clone());
    record.pass = record.id;
    library.record(record.clone());
    let began = Some(Instant::now());
    *lock(&running.now) = Some(Now { started: record.started, began, part_began: began, ..first });
    let (running, library) = (running.clone(), library.clone());
    std::thread::spawn(move || {
        let _awake = Awake::new();
        let mut reporter = Reporter::new(&running, &library, record);
        let work = std::panic::AssertUnwindSafe(|| work(&library, &mut reporter));
        let end = match std::panic::catch_unwind(work) {
            Ok(Ok(end)) => end,
            Ok(Err(e)) => Ending::new("bad", e),
            Err(_) => Ending::new("bad", "OpenLTO made a mistake and had to stop. This is a bug."),
        };
        reporter.close(end);
        // Only now, so that the window never sees that it's over without how it went.
        drop(alone);
    });
    Ok(())
}

fn files(n: u64) -> String {
    match n {
        1 => "1 file".into(),
        n => {
            let digits = n.to_string();
            let grouped: Vec<&str> = digits.as_bytes().rchunks(3).rev().map(|c| std::str::from_utf8(c).unwrap_or_default()).collect();
            format!("{} files", grouped.join(","))
        }
    }
}

/// One tape's part of a check, in words.
fn after_check(c: &Checked) -> (&'static str, String) {
    match (c.bad.len() as u64, c.stopped) {
        (0, false) if c.unknown.files > 0 => ("warn", NOT_ALL_COMPARED.into()),
        (0, false) => ("good", "Verified".into()),
        (0, true) => ("warn", CHECK_STOPPED.into()),
        (n, _) => ("bad", format!("{} damaged on the tape", files(n))),
    }
}

/// "3 files had problems".
fn need_a_look(n: u64) -> String {
    format!("{} had {}", files(n), if n == 1 { "a problem" } else { "problems" })
}

/// How fast a tape takes data at most, in bytes per second. A bit more than LTO-6 is made for, for what the drive can compress.
fn tape_speed(capacity: u64) -> u64 {
    if (1..4_000_000_000_000).contains(&capacity) { 180_000_000 } else { 400_000_000 }
}

/// Keeps how much room each of the new files takes, and says what it is for all of them. Practice tapes don't compress.
/// `counted` is what the drive counted, as long as it's only about these files.
fn took(library: &Library, tape: &KnownTape, volume: &openlto_ltfs::Volume, files: &mut Vec<shrink::Packed>, counted: Option<(u64, u64)>) -> Option<u64> {
    if !tape.real || files.is_empty() {
        return None;
    }
    if let Some((given, left)) = counted {
        shrink::settle(files, given, left);
    }
    // If the tape was full, the last ones may have to go on another one.
    let mut there = HashSet::new();
    volume.index.walk(&mut |_, e| {
        if let openlto_ltfs::Entry::File(f) = e {
            there.insert(f.id);
        }
    });
    files.retain(|f| there.contains(&f.id));
    library.keep_room(&tape.serial, &volume.index.uuid, files);
    Some(files.iter().map(|f| f.share * f.size as f64).sum::<f64>() as u64)
}

/// What the drive has counted so far. Practice tapes have nothing to count.
fn counted(tape: &KnownTape, drive: &mut AnyDrive) -> Counters {
    if tape.real { health::counters(drive) } else { Counters::default() }
}

/// What came of a backup on one tape.
enum Part {
    /// There was nothing left to write.
    Nothing(Box<Plan>),
    /// It was stopped before anything was written.
    Stopped,
    /// Somebody doesn't have the tape for the second copy right now.
    PutOff,
    /// The tape was full already. Says whether an earlier backup on it can be continued.
    Full(bool),
    /// How it went, how much room there was before, and how much the files took. Boxed because it's large.
    Written(Box<(Plan, Outcome, KnownTape, Option<u64>)>),
}

struct Backup {
    choice: Choice,
    job: Job,
    /// Writes everything, even if there's an earlier backup to continue.
    all_of_it: bool,
    /// It's made twice, so it may have to wait for its tape.
    twice: bool,
}

impl Backup {
    /// Writes as much as fits on this tape. `after` is the tape this goes on from.
    fn on(&self, library: &Library, watch: &mut Reporter, tape: &str, after: Option<&str>, others: &[String]) -> Answer<Part> {
        let mut tries = 0;
        loop {
            watch.change(|n| n.step = "looking".into());
            let known = library.tape(tape)?;
            let stopping = watch.running.clone();
            let stop = || stopping.stop.load(Ordering::SeqCst);
            let mut plan = match Plan::make(&self.choice, &stop) {
                Ok(p) => p,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => return Ok(Part::Stopped),
                Err(e) => return Err(say(e)),
            };
            if plan.total.files == 0 && after.is_none() {
                return Err("There was nothing to back up.".into());
            }
            let earlier = match after {
                Some(t) => library.last_backup(t, &self.job.name)?,
                None if self.all_of_it => None,
                None => library.last_backup(tape, &self.job.name)?,
            };
            let continues = earlier.is_some();
            if let Some((base, before)) = earlier {
                plan = plan.since(&before, &library.damaged(), base);
            }
            // A tape that was cut off still has to be closed properly.
            if plan.nothing_new && !known.cut_off {
                return Ok(Part::Nothing(Box::new(plan)));
            }
            watch.all = Some(Amount { files: watch.before.files + plan.total.files, bytes: watch.before.bytes + plan.total.bytes });
            let all = watch.all.unwrap_or_default();
            watch.change(|n| n.all = all.into());
            // Only now that there's something to write.
            if self.twice && known.real && !library.real.holds(tape) {
                if watch.in_drive {
                    watch.eject();
                }
                let need = Need { copy: true, tape: tape.into(), name: known.name.clone(), kept: known.kept.clone(), real: true, used: others.iter().cloned().chain([tape.to_string()]).collect(), left: plan.total.into(), ..Need::default() };
                match watch.wait_for(need).as_deref() {
                    None => return Ok(Part::Stopped),
                    Some(LOST) => return Ok(Part::PutOff),
                    // Files may have changed in the meantime.
                    Some(_) => continue,
                }
            }
            let mut share = 1.0;
            if known.real {
                share = shrink::guess_items(plan.items.iter(), Duration::from_secs(3), &stop).map_or(1.0, |g| g.share);
            }
            if stop() {
                return Ok(Part::Stopped);
            }
            let mut drive = library.insert_for_job(tape, watch.listener(tape))?;
            watch.in_drive = known.real;
            let known = library.freshen(tape, &mut drive)?;
            let needs = plan.total.bytes as f64 * share;
            // Not worth another short piece of a backup.
            if needs > known.free as f64 && known.free < known.capacity / 100 {
                return Ok(Part::Full(continues));
            }
            watch.wind(library.fill(tape), needs / known.capacity.max(1) as f64, plan.total.bytes);
            // Gone again when this part of the backup is.
            let arrived = Arc::<AtomicU64>::default();
            lock(&watch.running.arrived).1 = arrived.clone();
            let job = Job { arrived, accept_cut_off: known.cut_off, frozen: library.snapshots(), rename: known.new_name(), web_buffer: library.online.memory(), tape_speed: tape_speed(known.capacity), ..self.job.clone() };
            let before = counted(&known, &mut drive);
            let out = {
                let (mut w, _) = Writer::begin(&mut drive, tape).map_err(say)?;
                openlto_engine::backup(&mut w, &job, &plan, watch)
            };
            // Also if it went wrong: that's when these numbers say the most.
            let read = |o: &Outcome| o.checked.as_ref().map_or(0, |c| c.good.bytes);
            let packed = watch.wear(&known, &mut drive, &before, out.as_ref().map_or(0, |o| o.stored.bytes), out.as_ref().map_or(0, read), Whole::No);
            let mut out = out.map_err(say)?;
            // Otherwise, a part of a file may be on the tape that doesn't count.
            let packed = packed.filter(|_| out.end == End::Complete);
            let took = took(library, &known, &out.volume, &mut out.packed, packed);
            library.learn(tape, &mut drive, out.volume.clone())?;
            // That was a guess. Now the drive has said how full it is.
            watch.wind(library.fill(tape), 0.0, 0);
            if out.end != End::OtherContents {
                library.written(tape);
                return Ok(Part::Written(Box::new((plan, out, known, took))));
            }
            // Another computer wrote to it. OpenLTO knows that now, so the comparison comes out right.
            tries += 1;
            if tries > 1 {
                return Err("The tape keeps changing, so nothing was written.".into());
            }
        }
    }
}

/// Writes a backup to its tape, and to a second one if it's kept twice: one after the other, and first the one that's there.
/// `fresh` writes everything this time, whatever the job says, and `only` leaves out all tapes but that one.
pub fn backup(running: &Arc<Running>, library: &Arc<Library>, saved: KnownJob, choice: Choice, fresh: bool, only: Option<&str>) -> Answer<()> {
    let alone = running.alone()?;
    let KnownJob { name, tape, second, check, everything, .. } = saved.clone();
    if name.is_empty() || name.chars().count() > 80 {
        return Err("Give the backup a name of up to 80 characters.".into());
    }
    let first = library.tape(&tape)?;
    only_ours(&first)?;
    let mut copies = vec![first];
    if !second.is_empty() {
        let other = library.tape(&second)?;
        only_ours(&other)?;
        if other.serial == tape {
            return Err("Choose another tape for the second copy. On the same tape, both would be lost together.".into());
        }
        if other.real != copies[0].real {
            return Err("One of these is a practice tape. Choose two real tapes, or two practice tapes.".into());
        }
        copies.push(other);
    }
    // The tapes of a copy that isn't made now stay as they are.
    let mut spared = vec![];
    if let Some(only) = only {
        spared = copies.iter().filter(|t| t.serial != only).map(|t| t.serial.clone()).collect();
        copies.retain(|t| t.serial == only);
    }
    let tape = copies.first().ok_or("That tape doesn't belong to this backup.")?.serial.clone();
    let twice = copies.len() > 1;
    if let Err(e) = library.at_hand(&tape) {
        if !twice || !e.contains("Put ") {
            return Err(e);
        }
        if library.at_hand(&second).is_err() {
            return Err(format!("Put the tape \"{}\" or \"{}\" in the drive and try again.", copies[0].name, copies[1].name));
        }
        copies.reverse();
    }
    let first = Now { kind: "backup".into(), name: name.clone(), tape_name: copies[0].name.clone(), step: "looking".into(), check, copy: twice.into(), tapes: copies.iter().map(|t| t.serial.clone()).collect(), ..Now::default() };
    let work = Backup { choice, job: Job { name, check, ..Job::default() }, all_of_it: everything || fresh, twice };
    begin(alone, running, library, first, copies[0].serial.clone(), move |library, watch| {
        library.remember_job(saved)?;
        // The tapes of the other copy. The two never share one.
        let mut others: Vec<String> = copies.iter().skip(1).map(|t| t.serial.clone()).chain(spared).collect();
        let mut copies = copies.into_iter().peekable();
        loop {
            let Some(tape) = copies.next() else { return Err("There was no tape to write to.".into()) };
            let (end, used) = work.copy(library, watch, tape, &others)?;
            let Some(next) = copies.peek().filter(|_| !watch.stop()) else { return Ok(end) };
            others = used;
            watch.close(end);
            watch.second_copy(next);
        }
    })
}

impl Backup {
    /// Makes one copy, on as many tapes as it takes. Also says which ones.
    fn copy(&self, library: &Library, watch: &mut Reporter, tape: KnownTape, others: &[String]) -> Answer<(Ending, Vec<String>)> {
        let (work, check, began) = (self, self.job.check, tape.serial.clone());
        let only = |end: Ending| Ok((end, vec![began.clone()]));
        let mut at = tape;
        // The tapes it's on so far, and the one the next part goes on from.
        let (mut used, mut after): (Vec<String>, Option<String>) = (vec![], None);
        let mut end = Ending { checked: check, ..Ending::new("good", "") };
        let (mut unchanged, mut bad) = (None, vec![]);
        let stopped = loop {
            match work.on(library, watch, &at.serial, after.as_deref(), others)? {
                Part::Stopped if used.is_empty() => return only(Ending::new("warn", "Stopped before anything was written")),
                Part::PutOff if used.is_empty() => return only(Ending::new("warn", PUT_OFF)),
                Part::Stopped | Part::PutOff => break true,
                Part::Nothing(plan) if used.is_empty() => {
                    let unproven = library.unproven(&work.job.name, &at.serial);
                    let (result, text) = match plan.problems.len() as u64 {
                        0 if unproven.is_empty() => ("good", "Nothing has changed".to_string()),
                        0 => ("warn", NOTHING_NEW_NOT_VERIFIED.to_string()),
                        n => ("warn", need_a_look(n)),
                    };
                    return only(Ending { problems: plan.problems, unproven, unchanged: Some(plan.unchanged), ..Ending::new(result, text) });
                }
                Part::Nothing(_) => break false,
                Part::Full(continues) => {
                    if after.is_none() && continues {
                        after = Some(at.serial.clone());
                    }
                }
                Part::Written(done) => {
                    let (plan, out, before, took) = *done;
                    end.took = if used.is_empty() { took } else { end.took.zip(took).map(|(a, b)| a + b) };
                    if used.is_empty() {
                        unchanged = plan.base.is_some().then_some(plan.unchanged);
                        // The files that didn't change count too, and they may be on another tape.
                        end.unproven = plan.base.as_ref().map_or(vec![], |b| library.unproven(&work.job.name, &b.serial));
                    }
                    used.push(at.serial.clone());
                    // What this part tried again counts the way it went this time.
                    if !end.problems.is_empty() {
                        let again: HashSet<PathBuf> = plan.items.iter().map(|i| paths::plain(&i.from)).chain(plan.problems.iter().map(|p| p.path.clone())).collect();
                        end.problems.retain(|p| !again.contains(&p.path));
                    }
                    end.done = Amount { files: end.done.files + out.stored.files, bytes: end.done.bytes + out.stored.bytes };
                    watch.before = end.done;
                    end.frozen += out.frozen;
                    end.folder = out.folder.join("/");
                    let read_back = out.checked.as_ref().is_some_and(|c| !c.stopped && c.bad.is_empty());
                    end.checked &= read_back;
                    if !read_back {
                        end.unproven.push(OnTape { tape: at.serial.clone(), folder: end.folder.clone() });
                    }
                    if let Some(c) = out.checked.as_ref().filter(|c| !c.bad.is_empty()) {
                        library.found_damaged(&out.volume.index.uuid, on_tape(&c.bad), |_| false);
                        bad.extend(c.bad.iter().cloned());
                    }
                    match out.end {
                        End::Stopped => {
                            end.problems.extend(out.problems);
                            break true;
                        }
                        End::TapeFull if out.stored.files == 0 && before.free / 10 > before.capacity / 11 => {
                            let large = plan.items.iter().filter(|i| !i.dir).map(|i| paths::plain(&i.from)).find(|p| !out.problems.iter().any(|o| o.path == *p)).unwrap_or_default();
                            return Err(format!("This file is larger than a whole tape, and OpenLTO can't split files yet: {}", large.display()));
                        }
                        _ => end.problems.extend(out.problems),
                    }
                    if out.end == End::Complete {
                        break false;
                    }
                    after = Some(at.serial.clone());
                }
            }
            if watch.stop() {
                break true;
            }
            // It goes on with another tape.
            if at.real {
                watch.eject();
            }
            let all = watch.all.unwrap_or_default();
            let left = Amounts { files: all.files.saturating_sub(end.done.files), bytes: all.bytes.saturating_sub(end.done.bytes) };
            let mut keep = used.clone();
            keep.extend(others.iter().cloned());
            keep.extend(after.clone().into_iter().chain([at.serial.clone()]).filter(|t| !used.contains(t)));
            let need = Need { another: true, copy: false, role: "", tape: at.serial.clone(), name: at.name.clone(), kept: String::new(), real: at.real, used: keep, left };
            let Some(next) = watch.wait_for(need) else { break true };
            at = library.tape(&next)?;
            if used.is_empty() {
                // Nothing went on the first one, so it doesn't belong to this backup.
                watch.record.tape_name = at.name.clone();
            }
            watch.turn_to(&at);
        };
        // The next backup goes where this one ended. That's the last tape with something on it, even if there's another one in
        // the drive by now.
        if let Some(last) = used.last().filter(|t| **t != began) {
            library.move_job(&work.job.name, &began, last)?;
        }
        if let Some(last) = used.last().filter(|t| **t != at.serial) {
            let known = library.tape(last)?;
            let r = &mut watch.record;
            r.tapes.retain(|n| *n != at.name);
            (r.tape, r.tape_name) = (known.serial, known.name);
        }
        if watch.record.tapes.len() < 2 {
            watch.record.tapes.clear();
        }
        let skipped = end.problems.len() as u64;
        (end.result, end.text) = if stopped {
            ("warn", if used.is_empty() { "Stopped before anything was written" } else { "Stopped early" }.to_string())
        } else if !bad.is_empty() {
            ("bad", format!("{} damaged on the tape", files(bad.len() as u64)))
        } else if skipped > 0 {
            ("warn", need_a_look(skipped))
        } else if end.checked && !end.unproven.is_empty() {
            ("warn", NOT_ALL_VERIFIED.into())
        } else if end.checked {
            ("good", "Verified".into())
        } else if check {
            // Stopping during the check is all that's left.
            ("warn", if watch.stop() { CHECK_STOPPED } else { NOT_VERIFIED }.into())
        } else {
            // Green is only for what was read back.
            ("warn", NOT_VERIFIED.into())
        };
        end.problems.extend(bad);
        end.unchanged = unchanged;
        if used.is_empty() {
            used.push(began);
        }
        Ok((end, used))
    }
}

/// Gives the tape that a waiting backup goes on with, or tells a waiting restore that its tape is [`LOST`].
pub fn go_on(running: &Arc<Running>, library: &Library, tape: &str) -> Answer<()> {
    let need = lock(&running.now).as_ref().and_then(|n| n.need.clone()).filter(|n| n.another || tape == LOST);
    let (Some(need), Some(_hands)) = (need, running.between_soon()) else { return Err("OpenLTO isn't waiting for a tape right now.".into()) };
    if !need.another {
        *lock(&running.given) = Some(tape.into());
        return Ok(());
    }
    if need.used.iter().any(|t| t == tape) {
        return Err("That tape is already part of this backup. Choose another one.".into());
    }
    only_ours(&library.tape(tape)?)?;
    let known = library.at_hand(tape)?;
    if known.real != need.real {
        return Err(if need.real { "This backup is on a real tape, so it can't continue on a practice tape." } else { "This backup is on a practice tape, so it can't continue on a real one." }.into());
    }
    if known.free < known.capacity / 100 {
        return Err(format!("\"{}\" is full too.", known.name));
    }
    if known.real {
        library.real.may_write(tape, &known.name)?;
    }
    *lock(&running.given) = Some(tape.into());
    Ok(())
}

/// Backups never go on a tape that another program wrote in its own format.
fn only_ours(t: &KnownTape) -> Answer<()> {
    if t.program.is_empty() {
        return Ok(());
    }
    Err(format!("\"{}\" was written by {}. OpenLTO can't write to it, so choose another tape.", t.name, t.program))
}

/// The paths of files a check complained about.
fn on_tape(bad: &[Problem]) -> Vec<String> {
    bad.iter().filter_map(|p| p.path.to_str().map(String::from)).collect()
}

/// What a check reads.
pub enum Which {
    Everything,
    /// What still has to be verified: of one saved backup, or of everything on the tape.
    Backup(String),
    Rest,
}

/// `sights` is for making previews of the photos and videos that don't have one yet, on the way.
pub fn check(running: &Arc<Running>, library: &Arc<Library>, tape: &str, which: Which, sights: Option<(Arc<Catalog>, Arc<Previews>)>) -> Answer<()> {
    let alone = running.alone()?;
    let known = library.at_hand(tape)?;
    let (name, only): (String, Option<Vec<String>>) = match which {
        Which::Everything => (known.name.clone(), None),
        Which::Rest => (known.name.clone(), Some(library.parts(tape).into_iter().filter(|p| !p.verified).map(|p| p.folder).collect())),
        Which::Backup(name) => {
            let job = library.jobs().into_iter().find(|j| j.name == name).ok_or("That backup isn't in your list anymore.")?;
            let left = library.to_verify(&job).into_iter().filter(|p| p.tape == tape).map(|p| p.folder).collect();
            (name, Some(left))
        }
    };
    if only.as_ref().is_some_and(Vec::is_empty) {
        return Err(format!("There's nothing left to verify on \"{}\".", known.name));
    }
    let first = Now { kind: "check".into(), name, tape_name: known.name.clone(), step: "getting-ready".into(), part: only.is_some(), ..Now::default() };
    let serial = tape.to_string();
    begin(alone, running, library, first, tape.into(), move |library, watch| {
        let mut drive = library.insert_for_job(&serial, watch.listener(&serial))?;
        let volume = open_any(&mut drive).map_err(say)?;
        let all = crate::library::size_of(&volume.index.root);
        // Another computer may have erased the tape and used it again.
        let only: Option<Vec<String>> = only.map(|l| l.into_iter().filter(|f| volume.index.find(&crate::library::names(f)).is_some()).collect());
        if only.as_ref().is_some_and(Vec::is_empty) {
            return Err(format!("These files aren't on \"{}\" anymore. Another program or computer changed it.", known.name));
        }
        let folders: Vec<Vec<&str>> = only.iter().flatten().map(|f| crate::library::names(f)).collect();
        let folders: Vec<&[&str]> = folders.iter().map(Vec::as_slice).collect();
        let mut part = Amount::default();
        for e in folders.iter().filter_map(|f| volume.index.find(f)) {
            if let openlto_ltfs::Entry::Dir(d) = e {
                let size = crate::library::size_of(d);
                part = Amount { files: part.files + size.files, bytes: part.bytes + size.bytes };
            }
        }
        // If that's everything there is, it's as good as a check of the whole tape.
        let only = only.as_deref().filter(|_| part.files < all.files);
        // The newest backup is at the end, and that's mostly the one.
        let (fill, much) = (library.fill(&serial), if only.is_some() { part.bytes as f64 / all.bytes.max(1) as f64 } else { 1.0 });
        watch.wind(fill * (1.0 - much), fill * much, if only.is_some() { part.bytes } else { all.bytes });
        let before = counted(&known, &mut drive);
        let mut eyes = sights.map(|(catalog, previews)| FromTape::new(&previews, catalog.for_previews(&serial)));
        let c = match &mut eyes {
            Some(e) => openlto_engine::check_and_look(&mut drive, &volume, &folders, watch, e),
            None => openlto_engine::check(&mut drive, &volume, &folders, watch),
        };
        if let Some(e) = eyes.as_ref().filter(|_| !c.as_ref().is_ok_and(|c| !c.stopped)) {
            e.give_up();
        }
        drop(eyes);
        let read = c.as_ref().map_or(0, |c| c.good.bytes + c.unknown.bytes);
        watch.wear(&known, &mut drive, &before, 0, read, c.as_ref().map_or(Whole::No, |c| Whole::new(!c.stopped && only.is_none(), c.unknown.files + c.bad.len() as u64)));
        let c = c.map_err(say)?;
        let (result, text) = after_check(&c);
        let read = |p: &str| only.as_ref().is_none_or(|l| l.iter().any(|f| p.strip_prefix(f.as_str()).is_some_and(|r| r.starts_with('/'))));
        library.found_damaged(&volume.index.uuid, on_tape(&c.bad), |p| !c.stopped && read(p));
        // Whatever OpenLTO wrote has a checksum.
        if c.bad.is_empty() && !c.stopped {
            library.now_verified(&serial, &volume.index, only);
        }
        if volume.state == State::CutOff {
            library.learn(&serial, &mut drive, volume)?;
        }
        let done = Amount { files: c.good.files + c.unknown.files, bytes: c.good.bytes + c.unknown.bytes };
        Ok(Ending { done, checked: result == "good", unknown: c.unknown.files, problems: c.bad, ..Ending::new(result, text) })
    })
}

/// Restores what was picked, by tape and path, and single copies of files by volume and path. Each tape goes in once.
pub fn restore(running: &Arc<Running>, library: &Arc<Library>, picks: Vec<(String, String)>, singles: &[(String, String)], to: Option<PathBuf>, existing: Existing) -> Answer<()> {
    let alone = running.alone()?;
    let to = match to {
        Some(f) if !f.is_absolute() => return Err("Choose the folder to restore to, with its full path.".into()),
        Some(f) => Destination::Folder(f),
        None => Destination::Original,
    };
    if picks.iter().any(|(_, path)| path.split('/').all(str::is_empty)) {
        return Err("Pick at least one file or folder.".into());
    }
    let Some(first_path) = picks.first().or(singles.first()).map(|p| p.1.clone()) else { return Err("Pick the files you want back first.".into()) };
    // Says so if one of them isn't there anymore.
    picks.iter().try_for_each(|(tape, path)| library.amount(tape, path).map(drop))?;
    let books = library.all_books();
    let lists: Vec<&Index> = books.iter().map(|(_, b)| &**b).collect();
    let mut fetch = Fetch::new(&to);
    for (tape, path) in &picks {
        let Some((_, book)) = books.iter().find(|(s, _)| s == tape) else { continue };
        fetch.add(&lists, &book.uuid, &path.split('/').filter(|n| !n.is_empty()).collect::<Vec<_>>()).map_err(say)?;
    }
    fetch.add_files(&lists, singles);
    let mut tapes: Vec<(String, String, Amount)> = vec![];
    let mut all = Amount::default();
    for (volume, a) in fetch.tapes() {
        all = Amount { files: all.files + a.files, bytes: all.bytes + a.bytes };
        if let Some((serial, _)) = books.iter().find(|(_, b)| b.uuid == volume) {
            tapes.push((serial.clone(), volume, a));
        }
    }
    let mut real = vec![];
    for (tape, ..) in &tapes {
        if library.tape(tape)?.real {
            real.push(tape.clone());
        }
    }
    // One that isn't there is better said right away. With several, it asks for them one after the other.
    if let [one] = &real[..] {
        library.at_hand(one)?;
    }
    if real.len() > 1 {
        // The one that's in the drive goes first.
        let there = real.iter().find(|t| library.real.holds(t)).cloned();
        tapes.sort_by_key(|(t, ..)| real.contains(t) && Some(t) != there.as_ref());
    }
    let last = first_path.rsplit('/').next().unwrap_or_default().to_string();
    let count = picks.len() + singles.len();
    let name = if count == 1 { last } else { format!("{last} and {} more", files(count as u64 - 1).split(' ').next().unwrap_or_default()) };
    // Only folders were picked, if there are no files.
    let Some(first_tape) = tapes.first().map(|t| &t.0).or(picks.first().map(|p| &p.0)).cloned() else { return Err("These files aren't on your tapes anymore.".into()) };
    let first = Now { kind: "restore".into(), name, tape_name: library.tape(&first_tape)?.name, step: "getting-ready".into(), all: all.into(), tapes: tapes.iter().map(|t| t.0.clone()).collect(), ..Now::default() };
    begin(alone, running, library, first, first_tape, move |library, watch| {
        let mut done = Amount::default();
        let (mut problems, mut skipped, mut stopped) = (vec![], 0, false);
        let mut unknown = 0;
        watch.all = Some(all);
        let used: Vec<String> = tapes.iter().map(|t| t.0.clone()).collect();
        let mut in_drive = false;
        for (tape, uuid, on_it) in &tapes {
            if stopped {
                break;
            }
            let known = library.tape(tape)?;
            if known.real && real.len() > 1 && !library.real.holds(tape) {
                // Only the one that was just read. Any other is somebody else's business.
                if std::mem::take(&mut in_drive) {
                    watch.eject();
                }
                let need = Need { another: false, copy: false, role: "", tape: tape.clone(), name: known.name.clone(), kept: known.kept.clone(), real: true, used: used.clone(), left: (*on_it).into() };
                match watch.wait_for(need).as_deref() {
                    None => {
                        stopped = true;
                        break;
                    }
                    Some(LOST) => {
                        fetch.without(uuid, &format!("It's on the tape \"{}\", which wasn't available", known.name));
                        continue;
                    }
                    Some(_) => {}
                }
            }
            in_drive |= known.real;
            if tapes.len() > 1 {
                watch.turn_to(&known);
            }
            let mut drive = library.insert_for_job(tape, watch.listener(tape))?;
            let volume = open_any(&mut drive).map_err(say)?;
            if volume.index.uuid != *uuid {
                return Err(format!("Another program erased \"{}\", so these files aren't on it anymore.", known.name));
            }
            watch.wind(0.0, library.fill(tape), on_it.bytes);
            let before = counted(&known, &mut drive);
            let r = fetch.from(&mut drive, &volume, existing, watch);
            watch.wear(&known, &mut drive, &before, 0, r.as_ref().map_or(0, |r| r.files.bytes), Whole::No);
            let r = r.map_err(say)?;
            done = Amount { files: done.files + r.files.files, bytes: done.bytes + r.files.bytes };
            skipped += r.skipped;
            watch.before = Amount { files: done.files + skipped, bytes: done.bytes };
            unknown += r.unknown;
            stopped |= r.stopped;
            library.found_damaged(uuid, r.damaged, |_| false);
            problems.extend(r.problems);
        }
        problems.extend(fetch.finish());
        let (result, text) = match (stopped, problems.len() as u64) {
            (true, _) => ("warn", "Stopped early".into()),
            (_, n) if n > 0 => ("warn", need_a_look(n)),
            _ if skipped > 0 && done.files == 0 => ("good", "Everything was already there".into()),
            _ if skipped > 0 => ("good", format!("Restored. {} already there", files(skipped))),
            _ => ("good", "Restored".into()),
        };
        Ok(Ending { done, problems, checked: unknown == 0, unknown, ..Ending::new(result, text) })
    })
}

/// Keeps the computer from going to sleep in the middle.
#[cfg(windows)]
struct Awake;

/// Most systems with Linux have this program. It holds its promise for as long as the one it starts runs, and `cat` runs until
/// nobody writes to it anymore. So it also ends if OpenLTO crashes.
#[cfg(not(windows))]
struct Awake(Option<std::process::Child>);

#[cfg(not(windows))]
impl Awake {
    fn new() -> Awake {
        use std::process::{Command, Stdio};
        let mut c = Command::new("systemd-inhibit");
        c.args(["--what=sleep:idle", "--mode=block", "--who=OpenLTO", "--why=A tape is in use", "cat"]).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
        Awake(c.spawn().ok())
    }
}

#[cfg(not(windows))]
impl Drop for Awake {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            drop(c.stdin.take());
            // It ends by itself now. Nobody has to wait for it.
            std::thread::spawn(move || drop(c.wait()));
        }
    }
}

#[cfg(windows)]
impl Awake {
    fn new() -> Awake {
        unsafe {
            use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
        }
        Awake
    }
}

#[cfg(windows)]
impl Drop for Awake {
    fn drop(&mut self) {
        unsafe {
            use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS};
            SetThreadExecutionState(ES_CONTINUOUS);
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn counting() {
        for (n, s) in [(0, "0 files"), (1, "1 file"), (999, "999 files"), (1000, "1,000 files"), (1_234_567, "1,234,567 files")] {
            assert_eq!(super::files(n), s);
        }
    }

    #[test]
    fn a_click_while_the_job_looks_for_its_tape() {
        use std::sync::atomic::Ordering;
        let r = std::sync::Arc::new(super::Running::default());
        assert!(r.between_soon().is_none(), "nothing waits");
        r.waiting.store(true, Ordering::SeqCst);
        let look = r.between().unwrap();
        let click = std::thread::spawn({ let r = r.clone(); move || r.between_soon().is_some() });
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!click.is_finished() && r.between().is_none());
        drop(look);
        assert!(click.join().unwrap());
        // It got a tape in the meantime, so there's nothing to wait for anymore.
        let _look = r.between().unwrap();
        r.waiting.store(false, Ordering::SeqCst);
        assert!(r.between_soon().is_none());
    }

    #[test]
    fn which_warnings_are_news() {
        use openlto_drive::{heat::Heard, Alert};
        let r = std::sync::Arc::new(super::Running::default());
        let new = |r: &super::Running| super::lock(&r.warned).new.iter().map(|(t, a)| (t.clone(), a.0)).collect::<Vec<_>>();
        let is = |all: &[(&str, u8)]| all.iter().map(|(t, n)| (t.to_string(), *n)).collect::<Vec<_>>();
        let say = |tape: &str, flags: &[u8]| r.hear(tape, Heard::Alerts(flags.iter().map(|n| Alert(*n)).collect()));
        let job = r.alone().unwrap();
        say("A", &[11, 21]);
        say("A", &[2, 9, 21, 49]);
        say("A", &[21]);
        say("A", &[2, 21]);
        assert_eq!(new(&r), is(&[("A", 21), ("A", 2)]), "each one once, and nothing that's normal");
        drop(job);
        // The drive still has them, but they were from before.
        let job = r.alone().unwrap();
        say("A", &[2, 21]);
        assert!(new(&r).is_empty());
        // The same about another tape is news, and that the drive wants to be cleaned isn't.
        say("B", &[2, 21]);
        say("A", &[2, 21]);
        assert_eq!(new(&r), is(&[("B", 2), ("A", 2)]));
        assert!(!r.stop.load(std::sync::atomic::Ordering::SeqCst));
        drop(job);

        for (degrees, stops) in [(None, true), (Some(50), true), (Some(8), false)] {
            let _job = r.alone().unwrap();
            degrees.into_iter().for_each(|d| r.hear("A", Heard::Degrees(d)));
            say("A", &[36]);
            assert_eq!([&r.stop, &r.hot].map(|b| b.load(std::sync::atomic::Ordering::SeqCst)), [stops; 2], "{degrees:?}");
        }
    }

    #[test]
    fn the_download_while_the_tape_winds() {
        use std::sync::atomic::Ordering;
        let r = super::Running::default();
        let now = |step: &str| super::Now { step: step.into(), download: Some(super::Download { all: 100, waiting: true, ..Default::default() }), ..Default::default() };
        let begun = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(4)).unwrap();
        super::lock(&r.arrived).0 = Some(begun);
        super::lock(&r.arrived).1.store(40, Ordering::Relaxed);
        *super::lock(&r.now) = Some(now("winding"));
        let d = r.now().unwrap().download.unwrap();
        assert!(d.done == 40 && (8.0..=10.0).contains(&d.speed.unwrap()));
        // After that, the backup says it by itself again.
        *super::lock(&r.now) = Some(now("writing"));
        assert_eq!(r.now().unwrap().download.unwrap().done, 0);
    }

    #[test]
    fn a_job_that_ended_waits_for_nothing() {
        use std::sync::atomic::Ordering;
        let r = std::sync::Arc::new(super::Running::default());
        let alone = r.alone().unwrap();
        r.waiting.store(true, Ordering::SeqCst);
        assert!(!r.uses_drive());
        drop(alone);
        let _next = r.alone().unwrap();
        assert!(r.uses_drive() && r.between().is_none(), "somebody else could use the drive now");
    }
}
