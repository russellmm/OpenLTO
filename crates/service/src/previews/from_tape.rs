//! Previews of files whose originals are gone, made while a tape is checked: it reads every file anyway. The tape must not
//! wait for this, so the pictures are made next to it, and a check only waits if there's more to do than fits in memory.

use super::maker::{Job, Maker};
use super::{Previews, Wanted, SIMPLE};
use crate::lock;
use openlto_engine::backup::Eyes;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

/// A photo has to be there as a whole. A larger one gets no preview from the tape.
const PHOTO: u64 = 512 << 20;
/// A video larger than this is only looked at in part: the start has the first pictures, and either the start or the end has
/// the list of where everything is.
const VIDEO: u64 = 128 << 20;
const START: usize = 96 << 20;
const END: usize = 32 << 20;
/// How much may wait in memory. Once it's full, the tape stops until half of it is done, so it doesn't stop for every file.
const ROOM: usize = 1 << 30;
/// A picture where nothing differs more than this, out of 255, shows nothing. That happens with a part of a video.
const FLAT: u8 = 12;

/// What came off the tape of one file.
pub struct Piece {
    /// Such as `.jpg`.
    pub kind: String,
    pub length: u64,
    pub start: Vec<u8>,
    /// The last bytes, if the middle was left out.
    pub end: Vec<u8>,
}

impl Piece {
    pub fn whole(&self) -> bool {
        self.start.len() as u64 == self.length
    }

    /// Fills `to` with what's at this place in the file.
    #[cfg(any(windows, test))]
    pub fn copy(&self, at: u64, to: &mut [u8]) {
        to.fill(0);
        for (part, from) in [(&self.start, 0), (&self.end, self.length - self.end.len() as u64)] {
            let (a, b) = (at.max(from), (at + to.len() as u64).min(from + part.len() as u64));
            if a < b {
                to[(a - at) as usize..(b - at) as usize].copy_from_slice(&part[(a - from) as usize..(b - from) as usize]);
            }
        }
    }

    fn held(&self) -> usize {
        self.start.len() + self.end.len()
    }
}

#[derive(Default)]
struct Line {
    waiting: Mutex<usize>,
    done: Condvar,
    stop: AtomicBool,
}

impl Line {
    fn finished(&self, held: usize) {
        *lock(&self.waiting) -= held;
        self.done.notify_all();
    }
}

/// Gives back the room of a file, however working on it ends.
struct Holding<'a>(&'a Line, usize);

impl Drop for Holding<'_> {
    fn drop(&mut self) {
        self.0.finished(self.1);
    }
}

struct Taking {
    want: Wanted,
    piece: Piece,
    /// How much of the start is kept.
    room: usize,
    seen: u64,
}

pub struct FromTape {
    previews: Arc<Previews>,
    wanted: HashMap<String, Wanted>,
    now: Option<Taking>,
    send: Option<Sender<(Wanted, Piece)>>,
    line: Arc<Line>,
    workers: Vec<JoinHandle<()>>,
}

impl FromTape {
    /// `wanted` has the files by their paths on the tape.
    pub fn new(previews: &Arc<Previews>, wanted: HashMap<String, Wanted>) -> FromTape {
        FromTape { previews: previews.clone(), wanted, now: None, send: None, line: Arc::default(), workers: vec![] }
    }

    /// Only once there's something to do.
    fn hire(&mut self) -> Sender<(Wanted, Piece)> {
        let (send, take) = channel::<(Wanted, Piece)>();
        let take = Arc::new(Mutex::new(take));
        let many = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 8);
        self.workers = (0..many).map(|_| {
            let (previews, take, line) = (self.previews.clone(), take.clone(), self.line.clone());
            std::thread::spawn(move || work(&previews, &take, &line))
        }).collect();
        send
    }

    fn hand_over(&mut self, want: Wanted, piece: Piece) {
        let held = piece.held();
        {
            let mut waiting = lock(&self.line.waiting);
            if *waiting + held > ROOM {
                while *waiting > ROOM / 2 {
                    waiting = self.line.done.wait(waiting).unwrap_or_else(|e| e.into_inner());
                }
            }
            *waiting += held;
        }
        let send = self.send.take().unwrap_or_else(|| self.hire());
        if send.send((want, piece)).is_err() {
            // Nobody is left to do it, so nobody would ever say that it's done.
            self.line.finished(held);
        }
        self.send = Some(send);
    }
}

fn work(previews: &Previews, take: &Mutex<Receiver<(Wanted, Piece)>>, line: &Line) {
    let mut maker = Maker::new();
    loop {
        let next = lock(take).recv();
        let Ok((want, piece)) = next else { return };
        // Dropped last, once the memory is really free.
        let (_holding, piece) = (Holding(line, piece.held()), Arc::new(piece));
        if line.stop.load(Ordering::SeqCst) {
            continue;
        }
        let whole = piece.whole();
        let Some(made) = maker.make(&Job::Piece(piece.clone())) else { continue };
        // That there can't be one is only sure with all of it.
        if made.is_some() || whole && sure(&piece.kind) {
            let _ = previews.keep(&want, made.as_deref());
        }
    }
}

/// Whether a failure says something about the file, and not only about this computer. Windows knows more kinds than Linux.
pub fn sure(kind: &str) -> bool {
    cfg!(windows) || SIMPLE.contains(&kind)
}

pub(super) fn flat(p: &image::RgbImage) -> bool {
    // Each color for itself, since a picture that's all green shows nothing either.
    (0..3).all(|c| {
        let (low, high) = p.pixels().fold((255, 0), |(l, h), p| (p[c].min(l), p[c].max(h)));
        u8::saturating_sub(high, low) < FLAT
    })
}

impl Eyes for FromTape {
    fn begin(&mut self, path: &str, length: u64) -> bool {
        self.now = None;
        let Some(want) = self.wanted.remove(path) else { return false };
        let kind = openlto_engine::choose::file_type(path);
        let video = super::is_video(&kind);
        // The list of files on the tape is newer than OpenLTO's own.
        if length == 0 || length != want.size as u64 || !video && length > PHOTO || !cfg!(windows) && !SIMPLE.contains(&kind.as_str()) && !super::OWN.contains(&kind.as_str()) || self.previews.known(&want) {
            return false;
        }
        let room = if video && length > VIDEO { START } else { length as usize };
        self.now = Some(Taking { want, piece: Piece { kind, length, start: Vec::with_capacity(room), end: vec![] }, room, seen: 0 });
        true
    }

    fn more(&mut self, data: &[u8]) {
        let Some(Taking { piece, room, seen, .. }) = &mut self.now else { return };
        let from = *seen;
        *seen += data.len() as u64;
        let first = data.len().min(*room - piece.start.len());
        piece.start.extend_from_slice(&data[..first]);
        // The middle of a large video is left out, and the end is kept.
        let end = (piece.length - (*room as u64)).min(END as u64);
        let skip = (piece.length - end).saturating_sub(from).max(first as u64);
        if skip < data.len() as u64 {
            piece.end.extend_from_slice(&data[skip as usize..]);
        }
    }

    fn end(&mut self, whole: bool) {
        if let Some(t) = self.now.take().filter(|t| whole && t.seen == t.piece.length) {
            self.hand_over(t.want, t.piece);
        }
    }
}

impl Drop for FromTape {
    /// Waits for what's left, unless somebody stopped the check.
    fn drop(&mut self) {
        self.send = None;
        self.workers.drain(..).for_each(|w| drop(w.join()));
    }
}

impl FromTape {
    pub fn give_up(&self) {
        self.line.stop.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_middle_reads_as_zeros() {
        let p = Piece { kind: ".mp4".into(), length: 20, start: vec![1; 5], end: vec![2; 4] };
        let read = |at: u64, n: usize| {
            let mut to = vec![9; n];
            p.copy(at, &mut to);
            to
        };
        assert_eq!(read(0, 20), [&[1; 5][..], &[0; 11], &[2; 4]].concat());
        assert_eq!((read(3, 4), read(8, 3), read(15, 5)), (vec![1, 1, 0, 0], vec![0; 3], vec![0, 2, 2, 2, 2]));
        assert!(!p.whole());
    }

    #[test]
    fn room_comes_back_after_a_mistake() {
        let line = Line { waiting: Mutex::new(10), ..Line::default() };
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _holding = Holding(&line, 7);
            panic!("on purpose");
        }));
        assert!(r.is_err() && *lock(&line.waiting) == 3);
        assert!(flat(&image::RgbImage::new(0, 0)) && super::super::carefully(|| -> Option<()> { panic!("on purpose") }).is_none());
    }
}
