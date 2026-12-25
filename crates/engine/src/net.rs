//! Downloads files ahead of the tape, into memory only. Several connections fetch pieces of the files in order.
//!
//! A file that fits comfortably goes to the tape only once all of it is there and its checksum is right. One that's larger
//! goes along piece by piece, and comes out as unreadable at its end if the checksum is wrong, so it never ends up on the
//! tape's list of files.
//!
//! Most connections are slower than a tape. So once the memory has run empty, the tape waits until it's mostly full again:
//! one long stop is better for it than many short ones.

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
    state: Mutex<State>,
    news: Condvar,
    /// Bytes that arrived so far.
    fetched: AtomicU64,
}

impl<'a> Downloads<'a> {
    pub fn new(files: Vec<&'a WebFile>, web: Option<&'a dyn Web>, limit: u64, patience: Duration) -> Self {
        let state = State { file: 0, at: 0, redo: VecDeque::new(), current: 0, room: 0, ready: 0, kept: 0, dry: true, active: 0, crowded: 0, slots: BTreeMap::new(), good: Instant::now(), dead: None, stopped: false };
        Downloads { files, web, limit: limit.max(1), part: PART.min(limit / CONNECTIONS as u64).max(1), patience, state: Mutex::new(state), news: Condvar::new(), fetched: AtomicU64::new(0) }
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
            let (n, at, held) = (s.file, s.at, file.size <= self.limit / 4 * 3);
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

    /// At the beginning, and whenever nothing of file `n` is there yet, waits until the memory is mostly full or there's nothing more to download.
    /// `meanwhile` hears how full it is, several times a second, and says whether to go on waiting.
    pub fn refill(&self, n: usize, meanwhile: &mut dyn FnMut(f32) -> bool) {
        let mut s = self.lock();
        let there = |s: &State| s.slots.get(&n).is_some_and(Slot::ready);
        if there(&s) && !s.dry {
            return;
        }
        s.dry = true;
        while !s.stopped {
            let all = s.active == 0 && (s.crowded > 0 || s.file >= self.files.len() && s.redo.is_empty());
            if there(&s) && (all || s.ready >= self.limit / 4 * 3) {
                s.dry = false;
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
