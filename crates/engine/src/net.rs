//! Downloads files ahead of the tape, into memory only. Several connections fetch pieces of the files in order.
//!
//! A file that fits comfortably goes to the tape only once all of it is there and its checksum is right. One that's larger
//! goes along piece by piece, and comes out as unreadable at its end if the checksum is wrong, so it never ends up on the
//! tape's list of files.
//!
//! Most connections are slower than a tape. So once the memory has run empty, the tape waits until it's mostly full again:
//! one long stop is better for it than many short ones. It doesn't have to wait that long if the connection is quick enough:
//! while it waits, the download's speed is measured, and it starts once the download would stay ahead of it to the end.

use crate::queue::{Contents, Opened};
use crate::web::{Sum, Trouble, Web, WebFile};
use md5::Md5;
use sha1::{Digest as _, Sha1};
use sha2::{Sha256, Sha512};
use std::collections::{BTreeMap, VecDeque};
use std::io::{self, Read};
use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub const CONNECTIONS: usize = 8;
/// What one connection fetches at a time.
const PART: u64 = 16 << 20;
/// What a file costs besides its contents.
const EXTRA: u64 = 4096;
/// How often a file is downloaded before its checksum is taken for wrong.
const TRIES: u8 = 3;
/// The download's speed is taken over this long, twice in a row. Its first seconds are slower than the rest.
const SPAN: Duration = Duration::from_secs(5);

/// How fast the download is, in bytes per second. The slower one of the last two spans counts.
struct Pace {
    span: Duration,
    since: Instant,
    from: u64,
    last: [Option<f64>; 2],
}

impl Pace {
    fn new(span: Duration, fetched: u64) -> Pace {
        Pace { span, since: Instant::now(), from: fetched, last: [None; 2] }
    }

    fn at(&mut self, fetched: u64) -> Option<f64> {
        let took = self.since.elapsed();
        if took >= self.span {
            // It goes back when a file has to start over.
            let speed = fetched.saturating_sub(self.from) as f64 / took.as_secs_f64();
            (self.last, self.since, self.from) = ([self.last[1], Some(speed)], Instant::now(), fetched);
        }
        Some(self.last[0]?.min(self.last[1]?))
    }
}

/// How much has to be in memory for the tape to start without ever catching up with the download. `left` is still to come,
/// and up to a `lump` of what's there can't go to the tape yet, because that file isn't complete. No connection is steady,
/// so there's also a `cushion`: some seconds that the tape could go on by itself.
fn enough(left: u64, lump: u64, download: f64, tape: f64, cushion: f64) -> f64 {
    lump as f64 + tape * cushion + left as f64 * (tape / download.max(1.0) - 1.0).max(0.0)
}

enum Hash {
    Sha256(Sha256),
    Sha512(Box<Sha512>),
    Sha1(Sha1),
    Md5(Md5),
    None,
}

impl Hash {
    fn new(file: &WebFile) -> Hash {
        match file.sum {
            Sum::Sha256(_) => Hash::Sha256(Sha256::new()),
            Sum::Sha512(_) => Hash::Sha512(Box::default()),
            Sum::Sha1(_) => Hash::Sha1(Sha1::new()),
            Sum::Md5(_) => Hash::Md5(Md5::new()),
            Sum::Unknown => Hash::None,
            Sum::Git(_) => {
                let mut h = Sha1::new();
                h.update(format!("blob {}\0", file.size));
                Hash::Sha1(h)
            }
        }
    }

    fn add(&mut self, data: &[u8]) {
        match self {
            Hash::Sha256(h) => h.update(data),
            Hash::Sha512(h) => h.update(data),
            Hash::Sha1(h) => h.update(data),
            Hash::Md5(h) => h.update(data),
            Hash::None => {}
        }
    }

    fn fits(self, sum: &Sum) -> bool {
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        let found = match self {
            Hash::Sha256(h) => hex(&h.finalize()),
            Hash::Sha512(h) => hex(&h.finalize()),
            Hash::Sha1(h) => hex(&h.finalize()),
            Hash::Md5(h) => hex(&h.finalize()),
            Hash::None => return true,
        };
        matches!(sum, Sum::Sha256(s) | Sum::Sha512(s) | Sum::Sha1(s) | Sum::Git(s) | Sum::Md5(s) if s.eq_ignore_ascii_case(&found))
    }
}

struct Slot {
    parts: BTreeMap<u64, Arc<Vec<u8>>>,
    /// Not there while somebody is adding to it.
    hash: Option<Hash>,
    hashed: u64,
    /// Taken out so far.
    out: u64,
    /// Nothing comes out before the checksum is right.
    held: bool,
    /// Memory set aside for it.
    room: u64,
    tries: u8,
    done: Option<Result<(), String>>,
}

impl Slot {
    fn ready(&self) -> bool {
        self.done.is_some() || !self.held && self.hashed > self.out
    }
}

struct State {
    /// The next piece to fetch.
    file: usize,
    at: u64,
    /// Pieces of files whose checksum was wrong.
    redo: VecDeque<(usize, u64)>,
    /// The file being taken out.
    current: usize,
    /// Memory set aside, and how much of it could go to the tape now.
    room: u64,
    ready: u64,
    /// What's in memory, whether it could go to the tape yet or not.
    kept: u64,
    /// The memory ran empty, or was never full: the tape waits for a good supply.
    dry: bool,
    /// The tape started before the memory was mostly full, and whether it may do that. Not again once that went wrong.
    early: bool,
    trust: bool,
    /// Connections at work, and those waiting for memory.
    active: usize,
    crowded: usize,
    slots: BTreeMap<usize, Slot>,
    /// When something last came through.
    good: Instant,
    /// There's no connection anymore.
    dead: Option<String>,
    stopped: bool,
}

pub struct Downloads<'a> {
    files: Vec<&'a WebFile>,
    web: Option<&'a dyn Web>,
    limit: u64,
    part: u64,
    patience: Duration,
    /// How fast the tape takes data at most, in bytes per second.
    tape: f64,
    span: Duration,
    /// The size of all files.
    all: u64,
    state: Mutex<State>,
    news: Condvar,
    /// Bytes that arrived so far.
    fetched: Arc<AtomicU64>,
}

impl<'a> Downloads<'a> {
    pub fn new(files: Vec<&'a WebFile>, web: Option<&'a dyn Web>, limit: u64, patience: Duration, tape: u64) -> Self {
        let state = State { file: 0, at: 0, redo: VecDeque::new(), current: 0, room: 0, ready: 0, kept: 0, dry: true, early: false, trust: true, active: 0, crowded: 0, slots: BTreeMap::new(), good: Instant::now(), dead: None, stopped: false };
        let all = files.iter().map(|f| f.size).sum();
        Downloads { files, web, limit: limit.max(1), part: PART.min(limit / CONNECTIONS as u64).max(1), patience, tape: tape as f64, span: SPAN, all, state: Mutex::new(state), news: Condvar::new(), fetched: Arc::default() }
    }

    /// Counts what arrives there.
    pub fn counting(mut self, arrived: &Arc<AtomicU64>) -> Self {
        self.fetched = arrived.clone();
        self
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait<'g>(&self, s: MutexGuard<'g, State>) -> MutexGuard<'g, State> {
        self.news.wait(s).unwrap_or_else(|e| e.into_inner())
    }

    pub fn stop(&self) {
        self.lock().stopped = true;
        self.news.notify_all();
    }

    /// Whether a file only goes to the tape once all of it is there.
    fn held(&self, file: &WebFile) -> bool {
        file.size <= self.limit / 4 * 3
    }

    fn full(&self, s: &State) -> f32 {
        (s.kept as f32 / self.limit as f32).min(1.0)
    }

    pub fn fullness(&self) -> f32 {
        self.full(&self.lock())
    }

    /// What a connection does until there's nothing left.
    pub fn work(&self) {
        while let Some((n, at)) = self.claim() {
            let part = self.fetch(n, at);
            self.put(n, at, part);
            self.lock().active -= 1;
            self.news.notify_all();
        }
    }

    fn length(&self, n: usize, at: u64) -> u64 {
        let f = self.files[n];
        if f.pieces { self.part.min(f.size - at) } else { f.size }
    }

    fn claim(&self) -> Option<(usize, u64)> {
        let mut s = self.lock();
        loop {
            if s.stopped {
                return None;
            }
            if let Some((n, at)) = s.redo.pop_front() {
                s.active += 1;
                return Some((n, at));
            }
            if s.file < s.current {
                // The tape doesn't want the rest of this one.
                (s.file, s.at) = (s.current, 0);
            }
            let Some(file) = self.files.get(s.file) else {
                // A checksum that's wrong can still make work.
                if s.active == 0 {
                    return None;
                }
                s = self.wait(s);
                continue;
            };
            let (n, at, held) = (s.file, s.at, self.held(file));
            let slot = |room| Slot { parts: BTreeMap::new(), hash: Some(Hash::new(file)), hashed: 0, out: 0, held, room, tries: 1, done: None };
            if let Some(why) = s.dead.clone() {
                s.slots.entry(n).or_insert_with(|| slot(0)).done.get_or_insert(Err(why));
                (s.file, s.at) = (n + 1, 0);
                self.news.notify_all();
                continue;
            }
            let much = self.length(n, at);
            if !held && !file.pieces {
                let why = "This website only gives out the whole file at once, so it has to fit in memory. Let OpenLTO use more memory for downloads in Settings";
                s.slots.entry(n).or_insert_with(|| slot(0)).done.get_or_insert(Err(why.into()));
                (s.file, s.at) = (n + 1, 0);
                self.news.notify_all();
                continue;
            }
            // All of a piece's room is free again once it's on the tape. A file that comes in pieces mustn't keep any
            // of it until its end, or its next piece could wait for that forever.
            let room = if !held { much } else if at == 0 { file.size + EXTRA } else { 0 };
            // Whatever is larger than all of the memory still has to come through, on its own.
            if s.room > 0 && s.room + room > self.limit {
                s.crowded += 1;
                self.news.notify_all();
                s = self.wait(s);
                s.crowded -= 1;
                continue;
            }
            s.room += room;
            s.slots.entry(n).or_insert_with(|| slot(0)).room += room;
            (s.file, s.at) = if at + much >= file.size { (n + 1, 0) } else { (n, at + much) };
            s.active += 1;
            return Some((n, at));
        }
    }

    /// Gets a piece, and tries again as long as there's hope.
    fn fetch(&self, n: usize, at: u64) -> Result<Vec<u8>, String> {
        let much = self.length(n, at) as usize;
        let mut data = Vec::with_capacity(much);
        let Some(web) = self.web.filter(|_| much > 0) else { return if much == 0 { Ok(data) } else { Err("There's no connection".into()) } };
        let (mut since, mut pause) = (Instant::now(), 1);
        let counted = Cell::new(0);
        let count = |now: usize| {
            // It goes back when a file has to start over.
            if now >= counted.get() { self.fetched.fetch_add((now - counted.get()) as u64, Ordering::Relaxed) } else { self.fetched.fetch_sub((counted.get() - now) as u64, Ordering::Relaxed) };
            counted.set(now);
        };
        let stop = |now: usize| {
            count(now);
            let s = self.lock();
            s.stopped || n < s.current
        };
        while data.len() < much {
            if !self.files[n].pieces {
                data.clear();
            }
            let before = data.len();
            let end = web.read(self.files[n], at + before as u64, much - before, &mut data, &stop);
            data.truncate(much);
            count(data.len());
            let mut s = self.lock();
            if data.len() > before {
                (since, pause) = (Instant::now(), 1);
                s.good = since;
            }
            let why = match end {
                Ok(()) if data.len() == much => break,
                Ok(()) => "The download ended too soon".to_string(),
                Err(Trouble::Never(why)) => return Err(why),
                Err(Trouble::Again(why)) => why,
            };
            if s.stopped || n < s.current {
                return Err("Stopped".into());
            }
            if let Some(why) = &s.dead {
                return Err(why.clone());
            }
            if s.good.max(since).elapsed() > self.patience {
                let why = format!("The connection was lost: {why}");
                s.dead = Some(why.clone());
                return Err(why);
            }
            let until = Instant::now() + Duration::from_secs(pause).min(self.patience / 4);
            pause = (pause * 2).min(30);
            while !s.stopped && s.dead.is_none() && Instant::now() < until {
                s = self.news.wait_timeout(s, until.saturating_duration_since(Instant::now())).unwrap_or_else(|e| e.into_inner()).0;
            }
        }
        Ok(data)
    }

    fn put(&self, n: usize, at: u64, part: Result<Vec<u8>, String>) {
        let mut s = self.lock();
        let file = self.files[n];
        // Nobody waits for one that was given up.
        if n < s.current || s.stopped {
            return;
        }
        let Some(slot) = s.slots.get_mut(&n) else { return };
        match part {
            Err(why) => {
                slot.done.get_or_insert(Err(why));
                if s.file == n {
                    (s.file, s.at) = (n + 1, 0);
                }
                s.redo.retain(|(m, _)| *m != n);
            }
            Ok(data) => {
                let much = data.len() as u64;
                if much > 0 {
                    slot.parts.insert(at, Arc::new(data));
                }
                s.kept += much;
            }
        }
        self.news.notify_all();
        // Whoever finds the next piece for the checksum adds it. It's quicker than any connection.
        loop {
            let Some(slot) = s.slots.get_mut(&n).filter(|s| s.done.is_none()) else { return };
            let next = slot.parts.get(&slot.hashed).cloned();
            if next.is_none() && slot.hashed < file.size {
                return;
            }
            let Some(mut hash) = slot.hash.take() else { return };
            if let Some(part) = next {
                drop(s);
                hash.add(&part);
                let much = part.len() as u64;
                drop(part);
                s = self.lock();
                let Some(slot) = s.slots.get_mut(&n) else { return };
                slot.hashed += much;
                if slot.hashed < file.size {
                    slot.hash = Some(hash);
                    if !slot.held {
                        s.ready += much;
                        self.news.notify_all();
                    }
                    continue;
                }
                if !slot.held {
                    s.ready += much;
                }
            }
            // That was all of it.
            let Some(slot) = s.slots.get_mut(&n) else { return };
            if hash.fits(&file.sum) {
                slot.done.get_or_insert(Ok(()));
                if slot.held {
                    s.ready += file.size;
                }
            } else if slot.held && slot.tries < TRIES {
                (slot.tries, slot.hashed, slot.hash) = (slot.tries + 1, 0, Some(Hash::new(file)));
                slot.parts.clear();
                s.kept -= file.size;
                self.fetched.fetch_sub(file.size, Ordering::Relaxed);
                let part = if file.pieces { self.part } else { file.size };
                s.redo.extend((0..file.size.div_ceil(part)).map(|i| (n, i * part)));
            } else {
                slot.done.get_or_insert(Err("The download doesn't match its checksum".into()));
            }
            self.news.notify_all();
            return;
        }
    }

    /// At the beginning, and whenever nothing of file `n` is there yet, waits until the memory is mostly full, there's nothing more to download, or the download is quick enough to stay ahead of the tape.
    /// `meanwhile` hears how full it is, several times a second, and says whether to go on waiting.
    pub fn refill(&self, n: usize, meanwhile: &mut dyn FnMut(f32) -> bool) {
        let mut s = self.lock();
        let there = |s: &State| s.slots.get(&n).is_some_and(Slot::ready);
        if there(&s) && !s.dry {
            return;
        }
        if !s.dry && s.early {
            s.trust = false;
        }
        (s.dry, s.early) = (true, false);
        let fetched = || self.fetched.load(Ordering::Relaxed);
        let mut pace = Pace::new(self.span, fetched());
        let lump = self.files[n..].iter().filter(|f| self.held(f)).map(|f| f.size).max().unwrap_or(0);
        while !s.stopped {
            let all = s.active == 0 && (s.crowded > 0 || s.file >= self.files.len() && s.redo.is_empty());
            if there(&s) && (all || s.ready >= self.limit / 4 * 3) {
                s.dry = false;
                return;
            }
            let ahead = pace.at(fetched()).is_some_and(|d| s.kept as f64 >= enough(self.all.saturating_sub(fetched()), lump, d, self.tape, self.span.as_secs_f64() * 2.0));
            if there(&s) && s.trust && ahead {
                (s.dry, s.early) = (false, true);
                return;
            }
            let full = self.full(&s);
            drop(s);
            if !meanwhile(full) {
                return;
            }
            s = self.news.wait_timeout(self.lock(), Duration::from_millis(100)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Takes the next file out. Files have to be taken in order, each to the end or until it fails.
    pub fn take(&self, n: usize) -> io::Result<Taking<'_, 'a>> {
        let mut s = self.lock();
        loop {
            if s.stopped {
                return Err(io::Error::other("Stopped"));
            }
            match s.slots.get(&n) {
                Some(Slot { done: Some(Err(why)), out: 0, .. }) => {
                    let why = why.clone();
                    self.finish(&mut s, n);
                    return Err(io::Error::other(why));
                }
                Some(slot) if slot.ready() => return Ok(Taking { downloads: self, n, piece: Arc::default(), at: 0 }),
                _ => s = self.wait(s),
            }
        }
    }

    fn finish(&self, s: &mut State, n: usize) {
        if let Some(slot) = s.slots.remove(&n) {
            s.room -= slot.room;
            s.kept -= slot.parts.values().map(|p| p.len() as u64).sum::<u64>();
            let counted = if slot.held { if matches!(slot.done, Some(Ok(()))) { self.files[n].size } else { 0 } } else { slot.hashed };
            s.ready -= counted.saturating_sub(slot.out).min(s.ready);
        }
        s.redo.retain(|(m, _)| *m != n);
        s.current = n + 1;
        self.news.notify_all();
    }
}

impl crate::queue::Supply for Downloads<'_> {
    fn refill(&self, n: usize, meanwhile: &mut dyn FnMut(f32) -> bool) {
        Downloads::refill(self, n, meanwhile);
    }

    fn next(&self, n: usize) -> io::Result<(Option<Opened>, Box<dyn Contents + '_>)> {
        self.take(n).map(|t| (None, Box::new(t) as Box<dyn Contents>))
    }

    fn fullness(&self) -> f32 {
        Downloads::fullness(self)
    }

    fn fetched(&self) -> Option<u64> {
        Some(self.fetched.load(Ordering::Relaxed))
    }
}

impl Contents for Taking<'_, '_> {}

/// The contents of one file.
pub struct Taking<'d, 'a> {
    downloads: &'d Downloads<'a>,
    n: usize,
    piece: Arc<Vec<u8>>,
    at: usize,
}

impl Read for Taking<'_, '_> {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        if self.at == self.piece.len() {
            let d = self.downloads;
            let mut s = d.lock();
            loop {
                if s.stopped {
                    return Err(io::Error::other("Stopped"));
                }
                let Some(slot) = s.slots.get_mut(&self.n) else { return Ok(0) };
                match &slot.done {
                    Some(Err(why)) => return Err(io::Error::other(why.clone())),
                    Some(Ok(())) if slot.out == d.files[self.n].size => return Ok(0),
                    _ => {}
                }
                let out = slot.out;
                if let Some(piece) = slot.ready().then(|| slot.parts.remove(&out)).flatten() {
                    let much = piece.len() as u64;
                    slot.out += much;
                    slot.room -= much;
                    s.room -= much;
                    s.kept -= much;
                    s.ready -= much.min(s.ready);
                    d.news.notify_all();
                    (self.piece, self.at) = (piece, 0);
                    break;
                }
                s = d.wait(s);
            }
        }
        let n = to.len().min(self.piece.len() - self.at);
        to[..n].copy_from_slice(&self.piece[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

impl Drop for Taking<'_, '_> {
    fn drop(&mut self) {
        let mut s = self.downloads.lock();
        self.downloads.finish(&mut s, self.n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::Listing;
    use openlto_ltfs::Time;

    /// Everything comes at one speed, whatever the number of connections. It can get slower on the way.
    #[derive(Debug)]
    struct Line {
        free: Mutex<Instant>,
        speed: f64,
        slower: (u64, f64),
    }

    impl Web for Line {
        fn list(&self, _: &str, _: &dyn Fn() -> bool) -> io::Result<Listing> {
            unreachable!()
        }
        fn link(&self, _: &str, _: Sum, _: &dyn Fn() -> bool) -> io::Result<WebFile> {
            unreachable!()
        }
        fn read(&self, file: &WebFile, _: u64, much: usize, to: &mut Vec<u8>, _: &dyn Fn(usize) -> bool) -> Result<(), Trouble> {
            let speed = if file.version.parse::<u64>().unwrap() >= self.slower.0 { self.slower.1 } else { self.speed };
            let until = {
                let mut free = self.free.lock().unwrap();
                *free = (*free).max(Instant::now()) + Duration::from_secs_f64(much as f64 / speed);
                *free
            };
            std::thread::sleep(until.saturating_duration_since(Instant::now()));
            to.resize(to.len() + much, 7);
            Ok(())
        }
    }

    /// 60 files of 100 KB, memory for 2 MB of them, and a tape that takes 4 MB/s.
    fn run(speed: f64, slower: (u64, f64)) -> (f32, Vec<f32>) {
        with(60, 100_000, 2_000_000, (4e6, 4_000_000), Duration::from_millis(50), 20_000, speed, slower)
    }

    /// Gives how full the memory was at the start, and at the end of each time the tape had to stop after that. The tape has
    /// the speed it really has, and the one it's thought to have.
    #[allow(clippy::too_many_arguments)]
    fn with(count: u64, size: u64, memory: u64, tape: (f64, u64), span: Duration, part: u64, speed: f64, slower: (u64, f64)) -> (f32, Vec<f32>) {
        let files: Vec<_> = (0..count).map(|i| WebFile { path: format!("{i}"), url: String::new(), size, modified: Time::parse("2025-01-02T03:04:05Z").unwrap(), version: format!("{i}"), sum: Sum::Unknown, pieces: true }).collect();
        let line = Line { free: Mutex::new(Instant::now()), speed, slower };
        let mut d = Downloads::new(files.iter().collect(), Some(&line), memory, Duration::from_secs(5), tape.1);
        (d.part, d.span) = (part, span);
        let (d, mut full) = (&d, vec![]);
        std::thread::scope(|scope| {
            for _ in 0..CONNECTIONS {
                scope.spawn(|| d.work());
            }
            for n in 0..files.len() {
                let mut waited = n == 0;
                d.refill(n, &mut |_| { waited = true; true });
                if waited {
                    full.push(d.fullness());
                }
                let begun = Instant::now();
                assert_eq!(io::copy(&mut d.take(n).unwrap(), &mut io::sink()).unwrap(), size);
                std::thread::sleep(Duration::from_secs_f64(size as f64 / tape.0).saturating_sub(begun.elapsed()));
            }
        });
        (full.remove(0), full)
    }

    #[test]
    fn a_quick_connection_gets_the_tape_going_sooner() {
        let (start, stops) = run(8e6, (99, 0.0));
        assert!((0.15..0.6).contains(&start) && stops.is_empty(), "{start} {stops:?}");
    }

    #[test]
    fn a_slow_connection_fills_the_memory_first() {
        let (start, _) = run(2e6, (99, 0.0));
        assert!(start > 0.7, "{start}");
    }

    #[test]
    fn a_connection_that_gets_slow_is_only_trusted_once() {
        let (start, stops) = run(8e6, (12, 1.5e6));
        // The last stop is the exception: then the rest is there.
        assert!(start < 0.6 && !stops.is_empty() && stops[..stops.len() - 1].iter().all(|f| *f > 0.7), "{start} {stops:?}");
    }

    /// Takes over a minute and several gigabytes of memory: `cargo test --release -p openlto-engine -- --ignored real_speeds`.
    #[test]
    #[ignore]
    fn at_real_speeds() {
        let begun = Instant::now();
        let (start, stops) = with(12, 1_000_000_000, 64 << 30, (160e6, 180_000_000), SPAN, PART, 190e6, (99, 0.0));
        println!("The tape started with {:.1} GB in memory and stopped {} times. All in all {:.0} s", start as f64 * (64u64 << 30) as f64 / 1e9, stops.len(), begun.elapsed().as_secs_f64());
        assert!(stops.is_empty() && (0.03..0.06).contains(&start));
    }

    #[test]
    fn how_much_is_enough() {
        const GB: f64 = 1e9;
        let at = |left: f64, lump: f64, download: f64| (enough((left * GB) as u64, (lump * GB) as u64, download * 1e6, 180e6, 10.0) / GB * 10.0).round() / 10.0;
        // As fast as the tape: the largest file and some seconds.
        assert_eq!((at(114.0, 5.5, 180.0), at(2000.0, 5.5, 900.0), at(114.0, 0.0, 180.0)), (7.3, 7.3, 1.8));
        // Half as fast: as much as is still to come.
        assert_eq!((at(100.0, 5.0, 90.0), at(10.0, 0.0, 90.0), at(1.0, 0.0, 0.0) > 1000.0), (106.8, 11.8, true));
        // With these numbers, the tape really never catches up. Files come in one after the other, and only count when complete.
        for (all, file, download) in [(114.0, 5.5, 185.0), (114.0, 5.5, 170.0), (400.0, 10.0, 160.0), (50.0, 0.3, 60.0), (30.0, 30.0, 100.0)] {
            let mut got = 0.0;
            while got < all && got < enough(((all - got) * GB) as u64, (file * GB) as u64, download * 1e6, 180e6, 10.0) / GB {
                got += download / 1000.0;
            }
            let mut out = 0.0;
            while out < all {
                got = (got + download / 1000.0f64).min(all);
                out += 0.18;
                let complete = if got >= all { all } else { (got / file).floor() * file };
                assert!(out <= complete + 0.2, "{all} {file} {download}: {out} of {complete}");
            }
        }
    }
}
