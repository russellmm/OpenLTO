//! How fast a job was on average, and what that says about the time it still takes.

use serde::Serialize;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Before that, the drive's own memory fills up, which looks faster than the tape is.
const ENOUGH: f64 = 10.0;
const LATELY: Duration = Duration::from_secs(30);
/// What an LTO-6 drive reads at least when it doesn't have to wait, in bytes per second.
const READING: f64 = 140e6;
/// And what it usually writes.
const WRITING: f64 = 150e6;

/// Seconds, going by the average since the start, and by the last 30 seconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Left {
    pub average: Option<f64>,
    pub lately: Option<f64>,
}

/// One kind of work in a job, such as all its writing. The time in between, for winding or another tape, doesn't count.
#[derive(Debug, Default)]
struct Tally {
    moved: f64,
    time: f64,
    /// Where this stretch began to count, and when its first bytes came.
    base: Option<u64>,
    since: Option<(Instant, u64)>,
    /// The last 30 seconds, about one entry each second.
    recent: VecDeque<(Instant, u64)>,
    last: Option<(Instant, u64)>,
}

impl Tally {
    fn see(&mut self, at: Instant, bytes: u64) {
        if *self.base.get_or_insert(bytes) == bytes {
            return;
        }
        self.since.get_or_insert((at, bytes));
        self.last = Some((at, bytes));
        if self.recent.back().is_none_or(|(t, _)| at - *t >= Duration::from_secs(1)) {
            self.recent.push_back((at, bytes));
        }
        while self.recent.len() > 2 && at - self.recent[1].0 >= LATELY {
            self.recent.pop_front();
        }
    }

    fn stretch(from: Option<&(Instant, u64)>, to: Option<&(Instant, u64)>) -> (f64, f64) {
        from.zip(to).map_or((0.0, 0.0), |(a, b)| (b.1.saturating_sub(a.1) as f64, (b.0 - a.0).as_secs_f64()))
    }

    fn pause(&mut self) {
        let (moved, time) = Self::stretch(self.since.as_ref(), self.last.as_ref());
        *self = Tally { moved: self.moved + moved, time: self.time + time, ..Tally::default() };
    }

    fn speed((moved, time): (f64, f64)) -> Option<f64> {
        (time >= ENOUGH && moved > 0.0).then(|| moved / time)
    }

    fn average(&self) -> Option<f64> {
        let (moved, time) = Self::stretch(self.since.as_ref(), self.last.as_ref());
        Self::speed((self.moved + moved, self.time + time))
    }

    fn lately(&self) -> Option<f64> {
        Self::speed(Self::stretch(self.recent.front(), self.last.as_ref()))
    }
}

/// What a job does with a tape.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Part {
    /// Writing a backup or a copy, or restoring.
    #[default]
    Copying,
    /// Reading the old tape for a copy.
    Reading,
    Verifying,
}

/// What's still to download, and how fast that was.
#[derive(Debug, Clone, Copy, Default)]
pub struct Web {
    pub to_go: u64,
    pub average: Option<f64>,
    pub lately: Option<f64>,
}

#[derive(Debug, Default)]
pub struct Tallies {
    all: [Tally; 3],
    now: Part,
    /// Bytes done, on all tapes together.
    done: [u64; 3],
    /// Verified on the tapes before this one.
    verified: u64,
    /// What's left to verify on this tape, once that's known.
    here: Option<u64>,
    /// Bytes in the whole job.
    goal: u64,
    web: Option<Web>,
}

impl Tallies {
    /// Another step begins, with some work or none. Saving the list of files in the middle of a backup is a part of writing it.
    pub fn step(&mut self, step: &str) {
        if !matches!(step, "saving" | "writing") {
            self.all.iter_mut().for_each(Tally::pause);
        }
        self.now = match step {
            // The next tape of a backup begins with winding.
            "winding" | "writing" | "restoring" | "copying" => Part::Copying,
            "reading" => Part::Reading,
            "checking" => {
                self.verified = self.done[Part::Verifying as usize];
                Part::Verifying
            }
            _ => return,
        };
        (self.here, self.web) = (None, None);
    }

    /// `bytes` of `all` are done in this step, and `done` of `goal` in the whole job, which doesn't count for verifying.
    pub fn see(&mut self, at: Instant, (bytes, all): (u64, u64), (done, goal): (u64, u64), web: Option<Web>) {
        self.all[self.now as usize].see(at, bytes);
        if self.now == Part::Verifying {
            self.done[self.now as usize] = self.verified + bytes;
            self.here = Some(all.saturating_sub(bytes));
        } else {
            (self.done[self.now as usize], self.goal, self.web) = (done, goal, web);
        }
    }

    /// Bytes per second, since the current work began.
    pub fn average(&self) -> Option<f64> {
        self.all[self.now as usize].average()
    }

    fn each(f: impl Fn(fn(&Tally) -> Option<f64>, fn(&Web) -> Option<f64>) -> Option<f64>) -> Left {
        Left { average: f(Tally::average, |w| w.average), lately: f(Tally::lately, |w| w.lately) }
    }

    /// Time for a job that only does one thing.
    pub fn left(&self) -> Left {
        let to_go = self.here.unwrap_or_else(|| self.goal.saturating_sub(self.done[self.now as usize]));
        match self.now {
            Part::Copying => self.copying(false),
            now => Self::each(|speed, _| Some(to_go as f64 / speed(&self.all[now as usize])?)),
        }
    }

    /// Bytes that still have to be written.
    fn to_copy(&self) -> u64 {
        let left = self.goal.saturating_sub(self.done[Part::Copying as usize]);
        // What couldn't be read never comes. So little can't be a reason to go on after verifying either.
        if self.now == Part::Verifying && left <= self.goal / 100 { 0 } else { left }
    }

    /// Time to copy the rest. A copy of a tape reads everything from the old one first (`twice`).
    pub fn copying(&self, twice: bool) -> Left {
        let (to_write, to_read) = (self.to_copy(), if twice { self.goal.saturating_sub(self.done[Part::Reading as usize]) } else { 0 });
        if self.now == Part::Verifying && to_write + to_read == 0 {
            return Left { average: Some(0.0), lately: None };
        }
        let left = Self::each(|speed, web| {
            let [write, read] = [Part::Copying, Part::Reading].map(|p| speed(&self.all[p as usize]));
            if let Some(w) = self.web.as_ref().filter(|w| w.to_go > 0) {
                // It takes as long as the slower one of the two: the download, or the tape once it has everything.
                return Some((w.to_go as f64 / web(w)?).max(to_write as f64 / write.unwrap_or(WRITING)));
            }
            Some(to_write as f64 / write.or(read)? + if to_read > 0 { to_read as f64 / read.or(write)? } else { 0.0 })
        });
        // The last 30 seconds only mean something for what's going on now.
        Left { lately: left.lately.filter(|_| self.now != Part::Verifying), ..left }
    }

    /// Time to verify the rest. Until that begins, it's taken from the speed of the copying.
    pub fn verifying(&self) -> Left {
        let copied = self.done[Part::Copying as usize];
        let to_go = match self.now {
            Part::Verifying => self.here.unwrap_or(copied.saturating_sub(self.verified)) + self.to_copy(),
            _ => self.goal.saturating_sub(self.done[Part::Verifying as usize]),
        } as f64;
        let mine = &self.all[Part::Verifying as usize];
        // Small files or a slow disk only hold up the writing.
        let guess = || [Part::Copying, Part::Reading].iter().find_map(|p| self.all[*p as usize].average()).map(|s| s.max(READING));
        Left { average: mine.average().or_else(guess).map(|s| to_go / s), lately: mine.lately().map(|s| to_go / s) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1_000_000;

    /// Moves this many MB a second, for so many seconds.
    fn work(t: &mut Tallies, at: &mut Instant, from: &mut u64, all: u64, (speed, seconds): (u64, u64), (before, goal): (u64, u64)) {
        for _ in 0..seconds * 2 {
            *at += Duration::from_millis(500);
            *from += speed * MB / 2;
            t.see(*at, (*from, all), (before + *from, goal), None);
        }
    }

    fn near(a: Option<f64>, b: f64) -> bool {
        a.is_some_and(|a| (a - b).abs() <= b * 0.02 + 0.5)
    }

    #[test]
    fn a_backup_that_slows_down() {
        let (mut t, mut at, mut n, goal) = (Tallies::default(), Instant::now(), 0, 100_000 * MB);
        t.step("winding");
        t.step("writing");
        t.see(at, (0, goal), (0, goal), None);
        // The memory fills first, which doesn't count.
        at += Duration::from_secs(60);
        work(&mut t, &mut at, &mut n, goal, (200, 5), (0, goal));
        assert_eq!((t.average(), t.copying(false), t.verifying()), (None, Left::default(), Left::default()), "too early");
        work(&mut t, &mut at, &mut n, goal, (200, 95), (0, goal));
        // Saving the list of files in between takes time, too.
        t.step("saving");
        assert!(near(t.average(), 200e6));
        t.step("writing");
        work(&mut t, &mut at, &mut n, goal, (100, 100), (0, goal));
        let left = t.copying(false);
        assert!(near(t.average(), 150e6) && near(left.average, 70e9 / 150e6) && near(left.lately, 70e9 / 100e6), "{left:?}");
        let v = t.verifying();
        assert!(near(v.average, 100e9 / 150e6) && v.lately.is_none(), "{v:?}");
    }

    #[test]
    fn verifying_after_two_tapes() {
        let (mut t, mut at, goal) = (Tallies::default(), Instant::now(), 10_000 * MB);
        for (before, size) in [(0, 6000), (6000, 4000)] {
            let mut n = 0;
            t.step("winding");
            t.see(at, (0, size * MB), (before * MB, goal), None);
            t.step("writing");
            t.see(at, (0, size * MB), (before * MB, goal), None);
            work(&mut t, &mut at, &mut n, size * MB, (100, size / 100), (before * MB, goal));
            t.step("finishing");
            // Nobody has to wait for a tape that's being changed.
            at += Duration::from_secs(1000);
            t.step("checking");
            assert!(near(t.average().or(Some(0.0)), if before == 0 { 0.0 } else { 200e6 }));
            t.see(at, (0, size * MB), (0, size * MB), None);
            let (c, v) = (t.copying(false), t.verifying());
            // Slower copying than that is due to the files.
            if before == 0 {
                assert!(near(c.average, 40.0) && c.lately.is_none() && near(v.average, 10e9 / READING), "{c:?} {v:?}");
            } else {
                assert!(c.average == Some(0.0) && near(v.average, 4e9 / 200e6), "{c:?} {v:?}");
            }
            let mut n = 0;
            work(&mut t, &mut at, &mut n, size * MB, (200, size / 200), (0, size * MB));
            assert!(near(t.average(), 200e6));
        }
        assert!(near(t.verifying().average, 0.0));
    }

    #[test]
    fn copying_a_tape_in_two_loads() {
        let (mut t, mut at, goal) = (Tallies::default(), Instant::now(), 20_000 * MB);
        for load in 0..2 {
            for step in ["reading", "copying"] {
                let mut n = load * 10_000 * MB;
                t.step(step);
                t.see(at, (n, goal), (n, goal), None);
                at += Duration::from_secs(50);
                work(&mut t, &mut at, &mut n, goal, (100, 100), (0, goal));
                let left = [[300.0, 200.0], [100.0, 0.0]][load as usize][(step == "copying") as usize];
                assert!(near(t.copying(true).average, left) && near(t.copying(true).lately, left), "{step} {load}: {:?}", t.copying(true));
            }
        }
    }

    #[test]
    fn a_download() {
        let (mut t, at, goal) = (Tallies::default(), Instant::now(), 50_000 * MB);
        t.step("writing");
        let web = |average| Some(Web { to_go: 30_000 * MB, average: Some(average), lately: Some(50e6) });
        t.see(at, (0, goal), (0, goal), web(100e6));
        // The tape takes longer with the first one, and the download with the second one.
        assert!(near(t.copying(false).average, 50e9 / WRITING) && near(t.copying(false).lately, 600.0), "{:?}", t.copying(false));
        t.see(at, (0, goal), (0, goal), web(20e6));
        assert!(near(t.copying(false).average, 1500.0));
    }

    #[test]
    fn only_checking() {
        let (mut t, mut at, mut n) = (Tallies::default(), Instant::now(), 0);
        t.step("checking");
        work(&mut t, &mut at, &mut n, 10_000 * MB, (100, 40), (0, 10_000 * MB));
        assert!(near(t.left().average, 60.0) && near(t.left().lately, 60.0));
    }
}
