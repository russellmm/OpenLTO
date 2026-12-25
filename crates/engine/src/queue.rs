//! Reads files ahead of the tape. A tape that has to wait for data stops, winds back and starts again, which wears it and
//! takes seconds each time. So several files are opened at once, and as much as fits is kept in memory.
//!
//! When the disk can't keep up, as with many small files, the tape has to stop now and then. Then it's better to stop once
//! for long than many times for a moment, so [`Queue::refill`] waits until there's a good supply again.
//!
//! The files come out in the order they went in, whichever is read first.

use crate::choose::Item;
use crate::Frozen;
use openlto_ltfs::Time;
use std::collections::{HashMap, VecDeque};
use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

/// Where a backup gets the contents of its files.
pub trait Supply {
    /// If nothing of file `n` is there yet, waits for a good supply. `meanwhile` hears how full the memory is, several times
    /// a second, and says whether to go on waiting.
    fn refill(&self, n: usize, meanwhile: &mut dyn FnMut(f32) -> bool);
    /// Takes the next file out, in order. Also what it was like when it was opened, if it's one on a disk.
    fn next(&self, n: usize) -> io::Result<(Option<Opened>, Box<dyn Contents + '_>)>;
    fn fullness(&self) -> f32;
    /// Bytes downloaded so far, if that's where it comes from.
    fn fetched(&self) -> Option<u64> {
        None
    }
}

pub trait Contents: Read {
    /// The file changed while it was being read, so the copy may be a mix of old and new.
    fn changed(&self) -> bool {
        false
    }
}

const PIECE: usize = 1 << 20;
/// How many files may be waiting. They all take some memory, even empty ones.
const AHEAD: usize = 100_000;
/// Readers at work at the same time. Small files take longer to open than to read.
pub const READERS: usize = 8;

/// What the file was like when it was opened, which can be a while after it was chosen.
#[derive(Debug, Clone, Copy)]
pub struct Opened {
    pub modified: Time,
    pub read_only: bool,
}

#[derive(Default)]
struct Slot {
    opened: Option<Opened>,
    pieces: VecDeque<Vec<u8>>,
    /// Set after the last piece. True if the file changed while it was being read.
    end: Option<io::Result<bool>>,
}

#[derive(Default)]
struct State {
    /// The next file for a reader to start on.
    next: usize,
    /// The file being taken out.
    current: usize,
    bytes: usize,
    slots: HashMap<usize, Slot>,
    /// Large files that aren't read to the end yet. Only the first is being read: two at a time would only make a hard
    /// disk jump back and forth.
    large: VecDeque<usize>,
    /// Files that were read to the end, or couldn't be.
    ended: usize,
    /// Readers waiting for room.
    crowded: usize,
    stopped: bool,
}

pub struct Queue<'a> {
    files: Vec<&'a Item>,
    limit: usize,
    state: Mutex<State>,
    news: Condvar,
    snapshot: Option<&'a dyn Frozen>,
    /// How many files came from the snapshot.
    frozen: AtomicU64,
}

fn gone() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Stopped")
}

impl<'a> Queue<'a> {
    pub fn new(files: Vec<&'a Item>, limit: usize, snapshot: Option<&'a dyn Frozen>) -> Self {
        Queue { files, limit: limit.max(PIECE), state: Mutex::default(), news: Condvar::new(), snapshot, frozen: AtomicU64::new(0) }
    }

    pub fn frozen(&self) -> u64 {
        self.frozen.load(Ordering::SeqCst)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait<'g>(&self, s: MutexGuard<'g, State>) -> MutexGuard<'g, State> {
        self.news.wait(s).unwrap_or_else(|e| e.into_inner())
    }

    /// Makes the readers finish.
    pub fn stop(&self) {
        self.lock().stopped = true;
        self.news.notify_all();
    }

    pub fn fullness(&self) -> f32 {
        self.lock().bytes as f32 / self.limit as f32
    }

    /// What a reader does until there's nothing left.
    pub fn work(&self) {
        while let Some(n) = self.claim() {
            let end = self.read_file(n);
            let mut s = self.lock();
            s.large.retain(|&l| l != n);
            // Nobody waits for one that was given up.
            if n >= s.current {
                s.slots.entry(n).or_default().end = Some(end);
            }
            s.ended += 1;
            self.news.notify_all();
        }
    }

    /// If nothing of file `n` is there yet, waits until the memory is mostly full or there's nothing more to read ahead.
    /// `meanwhile` hears how full it is, several times a second, and says whether to go on waiting.
    pub fn refill(&self, n: usize, meanwhile: &mut dyn FnMut(f32) -> bool) {
        let mut s = self.lock();
        if s.slots.get(&n).is_some_and(|f| f.end.is_some() || !f.pieces.is_empty()) {
            return;
        }
        while !s.stopped && s.bytes < self.limit / 4 * 3 && s.crowded == 0 && s.ended < self.files.len() && s.next <= s.current + AHEAD {
            let full = s.bytes as f32 / self.limit as f32;
            drop(s);
            if !meanwhile(full) {
                return;
            }
            s = self.news.wait_timeout(self.lock(), Duration::from_millis(100)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    fn claim(&self) -> Option<usize> {
        let mut s = self.lock();
        let n = s.next;
        let item = self.files.get(n)?;
        s.next += 1;
        let large = item.size > PIECE as u64;
        if large {
            s.large.push_back(n);
        }
        while !s.stopped && (n > s.current + AHEAD || large && s.large.front() != Some(&n)) {
            s = self.wait(s);
        }
        (!s.stopped).then_some(n)
    }

    fn read_file(&self, n: usize) -> io::Result<bool> {
        let item = self.files[n];
        let mut file = self.open(&item.from)?;
        let before = file.metadata()?;
        let modified = before.modified().map_or(item.modified, Time::from);
        self.lock().slots.entry(n).or_default().opened = Some(Opened { modified, read_only: before.permissions().readonly() });
        self.news.notify_all();
        // One byte more than expected, so that a file of the expected size takes one read.
        let mut much = PIECE.min((item.size as usize).saturating_add(1));
        loop {
            let mut piece = Vec::with_capacity(much);
            let room = piece.capacity() as u64;
            // It has grown, and nobody knows how far.
            much = PIECE;
            file.by_ref().take(room).read_to_end(&mut piece)?;
            let last = (piece.len() as u64) < room;
            if !piece.is_empty() {
                self.put(n, piece)?;
            }
            if last {
                let same = |a: &Metadata, b: &Metadata| a.len() == b.len() && a.modified().ok() == b.modified().ok();
                return Ok(!same(&before, &file.metadata()?));
            }
        }
    }

    fn put(&self, n: usize, piece: Vec<u8>) -> io::Result<()> {
        let mut s = self.lock();
        loop {
            // Somebody may have let go of this file before its end, because it can't go on the tape.
            if s.stopped || n < s.current {
                return Err(gone());
            }
            // The file being taken out may always go on. Otherwise files behind it could fill the memory and everybody
            // would wait for everybody.
            let hungry = n == s.current && s.slots.get(&n).is_none_or(|s| s.pieces.is_empty());
            if s.bytes + piece.len() <= self.limit || hungry {
                break;
            }
            s.crowded += 1;
            // Whoever waits in `refill` has to know.
            self.news.notify_all();
            s = self.wait(s);
            s.crowded -= 1;
        }
        s.bytes += piece.len();
        s.slots.entry(n).or_default().pieces.push_back(piece);
        self.news.notify_all();
        Ok(())
    }

    /// Takes the next file out. Files have to be taken in order, each to the end or until it fails.
    pub fn take(&self, n: usize) -> io::Result<(Opened, Taking<'_, 'a>)> {
        let mut s = self.lock();
        loop {
            if s.stopped {
                return Err(gone());
            }
            let slot = s.slots.entry(n).or_default();
            if let Some(o) = slot.opened {
                return Ok((o, Taking { queue: self, n, piece: vec![], at: 0, changed: false }));
            }
            if let Some(Err(e)) = slot.end.take() {
                self.finish(&mut s, n);
                return Err(e);
            }
            s = self.wait(s);
        }
    }

    fn finish(&self, s: &mut State, n: usize) {
        if let Some(slot) = s.slots.remove(&n) {
            s.bytes -= slot.pieces.iter().map(Vec::len).sum::<usize>();
        }
        s.current = n + 1;
        self.news.notify_all();
    }
}

impl Supply for Queue<'_> {
    fn refill(&self, n: usize, meanwhile: &mut dyn FnMut(f32) -> bool) {
        Queue::refill(self, n, meanwhile);
    }

    fn next(&self, n: usize) -> io::Result<(Option<Opened>, Box<dyn Contents + '_>)> {
        self.take(n).map(|(o, t)| (Some(o), Box::new(t) as Box<dyn Contents>))
    }

    fn fullness(&self) -> f32 {
        Queue::fullness(self)
    }
}

impl Contents for Taking<'_, '_> {
    fn changed(&self) -> bool {
        self.changed
    }
}

impl Queue<'_> {
    /// From a snapshot if another program has it open for writing. It could be locked, or change while it's being read.
    fn open(&self, path: &Path) -> io::Result<File> {
        let Some(snapshot) = self.snapshot.filter(|_| in_use(path)) else { return open(path) };
        match snapshot.place(path) {
            Ok(there) => match open(&there) {
                Ok(f) => {
                    self.frozen.fetch_add(1, Ordering::SeqCst);
                    Ok(f)
                }
                // It's newer than the snapshot, or on something that isn't in it.
                Err(_) => open(path),
            },
            Err(why) => open(path).map_err(|e| if matches!(e.raw_os_error(), Some(32 | 33)) { io::Error::other(format!("Another program is using it, and {why}")) } else { e }),
        }
    }
}

/// Whether another program could write to it right now. This only looks, and holds the file for no more than a moment.
#[cfg(windows)]
fn in_use(path: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt as _;
    const FOR_READING_AND_DELETING: u32 = 1 | 4;
    File::options().read(true).share_mode(FOR_READING_AND_DELETING).open(path).is_err_and(|e| e.raw_os_error() == Some(32))
}

#[cfg(not(windows))]
fn in_use(_: &Path) -> bool {
    false
}

fn open(path: &Path) -> io::Result<File> {
    let mut o = File::options();
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        const SEQUENTIAL_SCAN: u32 = 0x0800_0000;
        o.custom_flags(SEQUENTIAL_SCAN);
    }
    o.open(path)
}

/// The contents of one file.
pub struct Taking<'q, 'a> {
    queue: &'q Queue<'a>,
    n: usize,
    piece: Vec<u8>,
    at: usize,
    /// The file changed while it was being read, so the copy may be a mix of old and new.
    pub changed: bool,
}

impl Read for Taking<'_, '_> {
    fn read(&mut self, to: &mut [u8]) -> io::Result<usize> {
        if self.at == self.piece.len() {
            let mut s = self.queue.lock();
            loop {
                if s.stopped {
                    // Not "interrupted", which means "try again" to whoever reads.
                    return Err(io::Error::other("Stopped"));
                }
                let slot = s.slots.entry(self.n).or_default();
                if let Some(piece) = slot.pieces.pop_front() {
                    s.bytes -= piece.len();
                    self.queue.news.notify_all();
                    (self.piece, self.at) = (piece, 0);
                    break;
                }
                match slot.end.take() {
                    Some(Ok(changed)) => {
                        self.changed = changed;
                        // Reading again after the end gives the end again.
                        slot.end = Some(Ok(changed));
                        return Ok(0);
                    }
                    Some(Err(e)) => return Err(e),
                    None => s = self.queue.wait(s),
                }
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
        let mut s = self.queue.lock();
        self.queue.finish(&mut s, self.n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn items(dir: &PathBuf, sizes: &[usize]) -> Vec<Item> {
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir).unwrap();
        sizes.iter().enumerate().map(|(i, &n)| {
            let from = dir.join(i.to_string());
            if n != usize::MAX {
                std::fs::write(&from, vec![i as u8; n]).unwrap();
            }
            Item { from, to: vec![], dir: false, size: if n == usize::MAX { 5 } else { n as u64 }, created: None, modified: Time::default(), read_only: false, origin: None, gone: vec![], web: None, note: None }
        }).collect()
    }

    /// Every mix of small, large, empty and missing files, with hardly any memory to work with.
    #[test]
    fn in_order_and_never_stuck() {
        let dir = std::env::temp_dir().join(format!("openlto-queue-{}", std::process::id()));
        let mut sizes = vec![];
        for i in 0..300usize {
            sizes.push([0, 10, PIECE - 1, PIECE, PIECE + 1, 3 * PIECE + 5, usize::MAX, 70_000][i * 7 % 8].min(if i % 3 == 0 { 50 } else { usize::MAX }));
        }
        let items = items(&dir, &sizes);
        let q = Queue::new(items.iter().collect(), 2 * PIECE, None);
        std::thread::scope(|s| {
            (0..READERS).for_each(|_| drop(s.spawn(|| q.work())));
            for (i, &n) in sizes.iter().enumerate() {
                q.refill(i, &mut |_| true);
                match q.take(i) {
                    Ok((_, mut t)) => {
                        let mut b = vec![];
                        t.read_to_end(&mut b).unwrap();
                        assert!(b.len() == n && b.iter().all(|&x| x == i as u8), "{i}");
                        assert!(!t.changed);
                    }
                    Err(e) => assert_eq!((n, e.kind()), (usize::MAX, io::ErrorKind::NotFound)),
                }
                assert!(q.fullness() <= 1.6);
            }
        });
        {
            let s = q.lock();
            assert_eq!((s.bytes, s.crowded), (0, 0));
        }
        // Stopping in the middle lets everybody go.
        let q = Queue::new(items.iter().collect(), 2 * PIECE, None);
        std::thread::scope(|s| {
            (0..READERS).for_each(|_| drop(s.spawn(|| q.work())));
            std::thread::sleep(std::time::Duration::from_millis(30));
            q.stop();
            assert!(q.take(0).is_err());
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Another folder plays the snapshot. Only files that somebody has open for writing come from there.
    #[cfg(windows)]
    #[test]
    fn files_in_use_come_from_the_snapshot() {
        use std::os::windows::fs::OpenOptionsExt as _;
        use std::path::{Path, PathBuf};
        #[derive(Debug)]
        struct Folder(PathBuf, AtomicU64);
        impl Frozen for Folder {
            fn place(&self, path: &Path) -> Result<PathBuf, String> {
                self.1.fetch_add(1, Ordering::SeqCst);
                if self.0.exists() { Ok(self.0.join(path.file_name().unwrap())) } else { Err("there's no room for a snapshot".into()) }
            }
        }
        let dir = std::env::temp_dir().join(format!("openlto-frozen-{}", std::process::id()));
        let items = items(&dir, &[5, 5, 5, 5, 5]);
        let then = Folder(dir.join("then"), AtomicU64::new(0));
        std::fs::create_dir(&then.0).unwrap();
        for n in [0, 1, 2] {
            std::fs::write(then.0.join(n.to_string()), "then!").unwrap();
        }
        let hold = |n: usize, share: u32| File::options().write(true).read(true).share_mode(share).open(&items[n].from).unwrap();
        // Nobody uses 0. 1 is locked, 2 can be read while it's being written to, 3 is locked and newer than the snapshot, and
        // 4 is only being read by somebody else.
        let _held = (hold(1, 0), hold(2, 7), hold(3, 0), File::open(&items[4].from).unwrap());
        let read = |snapshot: Option<&dyn Frozen>| {
            let q = Queue::new(items.iter().collect(), 16 * PIECE, snapshot);
            let all: Vec<Result<Vec<u8>, String>> = std::thread::scope(|s| {
                s.spawn(|| q.work());
                (0..items.len()).map(|i| {
                    let mut b = vec![];
                    q.take(i).map_err(|e| e.to_string())?.1.read_to_end(&mut b).map_err(|e| e.to_string())?;
                    Ok(b)
                }).collect()
            });
            (all, q.frozen())
        };
        let (all, frozen) = read(Some(&then));
        assert_eq!((frozen, then.1.load(Ordering::SeqCst)), (2, 3), "{all:?}");
        let ok = |b: &[u8]| Ok(b.to_vec());
        assert_eq!((&all[0], &all[1], &all[2], &all[4]), (&ok(&[0; 5]), &ok(b"then!"), &ok(b"then!"), &ok(&[4; 5])));
        assert!(all[3].is_err());

        // Without a snapshot, what can be read still is, and the rest says why.
        std::fs::remove_dir_all(&then.0).unwrap();
        let (all, frozen) = read(Some(&then));
        assert_eq!((frozen, &all[2]), (0, &ok(&[2; 5])));
        assert_eq!(all[1].as_ref().unwrap_err(), "Another program is using it, and there's no room for a snapshot");
        assert!(read(None).0[1].is_err());
        drop(_held);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// With files that are slow to read, the tape gets them in a few long stretches instead of one by one.
    #[test]
    fn waits_for_a_good_supply() {
        let dir = std::env::temp_dir().join(format!("openlto-refill-{}", std::process::id()));
        let items = items(&dir, &vec![PIECE / 2; 64]);
        let q = Queue::new(items.iter().collect(), 16 * PIECE, None);
        std::thread::scope(|s| {
            // One reader, and the tape is faster than it.
            s.spawn(|| q.work());
            let mut waits = 0;
            for i in 0..items.len() {
                let mut waited = false;
                q.refill(i, &mut |_| {
                    waited = true;
                    true
                });
                if waited {
                    waits += 1;
                    let s = q.lock();
                    assert!(s.bytes >= 12 * PIECE || s.crowded > 0 || s.ended == items.len(), "{i}: {}", s.bytes);
                }
                q.take(i).unwrap().1.read_to_end(&mut vec![]).unwrap();
            }
            assert!((1..=6).contains(&waits), "{waits}");
        });
        // Somebody who wants to stop doesn't have to wait.
        let q = Queue::new(items.iter().collect(), 16 * PIECE, None);
        q.refill(0, &mut |_| false);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The tape doesn't take the first file, which is larger than the memory. The next ones still get their turn.
    #[test]
    fn a_large_file_that_nobody_wants() {
        let dir = std::env::temp_dir().join(format!("openlto-unwanted-{}", std::process::id()));
        let items = items(&dir, &[20 * PIECE, 3 * PIECE, 10, 20 * PIECE, 5]);
        let q = Queue::new(items.iter().collect(), 4 * PIECE, None);
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            (0..READERS).for_each(|_| drop(s.spawn(|| q.work())));
            // If it gets stuck, the test fails instead of going on forever.
            s.spawn(|| {
                let begun = std::time::Instant::now();
                while !done.load(Ordering::SeqCst) && begun.elapsed() < Duration::from_secs(20) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                q.stop();
            });
            for (n, item) in items.iter().enumerate() {
                let taken = q.take(n);
                if n % 3 != 0 {
                    assert_eq!(taken.unwrap().1.read_to_end(&mut vec![]).unwrap() as u64, item.size);
                }
            }
            assert_eq!(q.lock().bytes, 0);
            done.store(true, Ordering::SeqCst);
        });
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_that_grew_from_nothing() {
        let dir = std::env::temp_dir().join(format!("openlto-grew-{}", std::process::id()));
        let mut items = items(&dir, &[PIECE + 5]);
        items[0].size = 0;
        let q = Queue::new(items.iter().collect(), 64 * PIECE, None);
        q.work();
        assert_eq!(q.lock().slots[&0].pieces.iter().map(Vec::len).collect::<Vec<_>>(), [1, PIECE, 4]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
