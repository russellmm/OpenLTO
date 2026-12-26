//! Copies everything on one tape to another, by way of a disk or the memory, because there's only one drive.
//!
//! The new tape gets the same folders with the same files, dates and notes, so its backups can be restored and continued
//! like those on the old one. A tape that another program wrote in a format of its own becomes an LTFS tape this way.
//!
//! What's read goes in one large file, or in memory the same way, in the order it's on the tape. That's quick for any disk, and the new tape gets the
//! files in an order that's quick to read again.

use crate::backup::{only_this_file, refs};
use crate::choose::Amount;
use crate::history::{Base, BASED_ON};
use crate::shrink::{Meter, Packed};
use crate::{Problem, Progress, Through, Watch};
use openlto_drive::tape::Writer;
use openlto_drive::Drive;
use openlto_ltfs::index::{Times, Xattr};
use openlto_ltfs::volume::order;
use openlto_ltfs::{Entry, Error, File, Reader, Result, Session, Source, Volume};
use openlto_scsi::Transport;
use std::io::{BufWriter, Read, Seek as _, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::Arc;

/// The list of files is saved each time this much was written.
const SAVE_EVERY: u64 = 32_000_000_000;
/// Read ahead of the tape in pieces of this size, so that it doesn't have to wait for the disk.
const PIECE: usize = 4 << 20;
const PIECES: usize = 256;
/// Memory is taken in pieces of this size.
const BLOCK: usize = 64 << 20;

/// Everything on the old tape, and how far it is.
pub struct Transfer {
    /// The new tape gets this name, if somebody renamed it.
    pub rename: Option<String>,
    /// The LTFS number of the old tape.
    pub uuid: String,
    folders: Vec<(Vec<String>, Source)>,
    /// In the order they're on the tape.
    files: Vec<(Vec<String>, File)>,
    pub all: Amount,
    /// The largest one, which has to fit on the disk.
    pub largest: u64,
    next: usize,
    /// What was read, and what was written to the new tape.
    pub read: Amount,
    pub written: Amount,
    /// Files without a checksum, which couldn't be compared.
    pub unknown: u64,
    /// Files that aren't on the new tape.
    pub problems: Vec<Problem>,
    /// How much room the files take that were written last, as a guess.
    pub packed: Vec<Packed>,
}

/// Where files are between the tapes.
#[derive(Debug, Clone, Copy)]
pub enum Between<'a> {
    /// In this file. It goes away with the load.
    Disk(&'a Path),
    Memory,
}

/// What's between the tapes right now.
pub struct Load {
    held: Held,
    parts: Vec<Part>,
}

enum Held {
    Disk(PathBuf),
    Memory(Arc<Blocks>),
}

/// Data in memory that can be larger than any one piece the system would give out.
#[derive(Default)]
struct Blocks {
    all: Vec<Vec<u8>>,
}

impl Blocks {
    fn cut(&mut self, mut length: u64) {
        for b in &mut self.all {
            b.truncate(length.min(BLOCK as u64) as usize);
            length -= b.len() as u64;
        }
        self.all.retain(|b| !b.is_empty());
    }
}

impl Write for Blocks {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.all.last().is_none_or(|b| b.len() == BLOCK) {
            let mut b = vec![];
            // Running out is an error like a full disk, and not the end of the program.
            b.try_reserve_exact(BLOCK).map_err(|_| std::io::Error::other("there isn't enough free memory left"))?;
            self.all.push(b);
        }
        let Some(b) = self.all.last_mut() else { return Ok(0) };
        let n = data.len().min(BLOCK - b.len());
        b.extend_from_slice(&data[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

enum Sink {
    Disk(BufWriter<std::fs::File>),
    Memory(Blocks),
}

impl Sink {
    /// Takes back everything after this.
    fn cut(&mut self, length: u64) -> std::io::Result<()> {
        match self {
            Sink::Disk(f) => {
                f.flush()?;
                f.get_mut().set_len(length)?;
                f.seek(SeekFrom::Start(length)).map(drop)
            }
            Sink::Memory(b) => {
                b.cut(length);
                Ok(())
            }
        }
    }
}

impl Write for Sink {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        match self {
            Sink::Disk(f) => f.write(data),
            Sink::Memory(b) => b.write(data),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Sink::Disk(f) => f.flush(),
            Sink::Memory(b) => b.flush(),
        }
    }
}

struct Part {
    file: usize,
    bytes: u64,
    sha256: String,
}

impl Drop for Load {
    fn drop(&mut self) {
        if let Held::Disk(at) = &self.held {
            let _ = std::fs::remove_file(at);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    Done,
    Stopped,
}

impl Transfer {
    pub fn new(volume: &Volume) -> Transfer {
        let (mut folders, mut files) = (vec![], vec![]);
        volume.index.walk(&mut |path, e| {
            let path: Vec<String> = path.iter().map(|s| s.to_string()).collect();
            match e {
                Entry::Dir(d) => folders.push((path, Source { times: d.times, read_only: d.read_only, xattrs: d.xattrs.clone() })),
                Entry::File(f) => files.push((path, f.clone())),
            }
        });
        // Folders before what's in them.
        folders.sort_by_key(|(p, _)| p.len());
        files.sort_by_key(|(_, f)| order(volume, f));
        let all = Amount { files: files.len() as u64, bytes: files.iter().map(|f| f.1.length).sum() };
        Transfer {
            rename: None,
            uuid: volume.index.uuid.clone(),
            largest: files.iter().map(|f| f.1.length).max().unwrap_or(0),
            folders, files, all, next: 0, read: Amount::default(), written: Amount::default(), unknown: 0, problems: vec![], packed: vec![],
        }
    }

    /// Everything was read from the old tape.
    pub fn all_read(&self) -> bool {
        self.next == self.files.len()
    }

    fn progress(&self, so_far: Amount) -> Progress {
        Progress { files: so_far.files, all_files: self.all.files, bytes: so_far.bytes, all_bytes: self.all.bytes, ..Progress::default() }
    }

    /// Reads as many files as fit in `most` bytes, and keeps them `between` the tapes. Each is compared with its checksum on the way.
    pub fn load<T: Transport>(&mut self, drive: &mut Drive<T>, volume: &Volume, between: Between<'_>, most: u64, watch: &mut dyn Watch) -> Result<(Load, Ended)> {
        watch.step("Copying from the tape");
        let (held, mut to) = match between {
            Between::Disk(at) => (Held::Disk(at.into()), Sink::Disk(BufWriter::with_capacity(PIECE, std::fs::File::create(at).map_err(Error::File)?))),
            Between::Memory => (Held::Memory(Arc::default()), Sink::Memory(Blocks::default())),
        };
        let mut load = Load { held, parts: vec![] };
        let mut progress = self.progress(self.read);
        let mut reader = Reader::new(drive, volume);
        let mut used = 0;
        while let Some((path, file)) = self.files.get(self.next) {
            if watch.stop() {
                return Ok((load, Ended::Stopped));
            }
            if used > 0 && used + file.length > most {
                break;
            }
            progress.begin(path.join("/"), file.length);
            let after = progress.bytes + file.length;
            let mut wrong = |what: String| self.problems.push(Problem { path: PathBuf::from(path.join("/")), what });
            let mut whole = false;
            if file.link.is_some() {
                wrong("It's a link, and OpenLTO can't copy those yet".into());
            } else {
                let mut out = Through { to: &mut to, progress: &mut progress, watch, stopped: false };
                let result = reader.read(file, &mut out);
                if out.stopped {
                    return Ok((load, Ended::Stopped));
                }
                match result {
                    Ok(c) if c.matches != Some(false) => {
                        self.unknown += u64::from(c.matches.is_none());
                        load.parts.push(Part { file: self.next, bytes: file.length, sha256: c.sha256 });
                        whole = true;
                    }
                    Ok(_) => wrong("It's damaged on the old tape, so it wasn't copied".into()),
                    // The disk is full, for example. That's not about this file only.
                    Err(Error::File(e)) => return Err(Error::File(e)),
                    Err(e) if only_this_file(&e) => wrong(format!("It couldn't be read from the old tape: {e}")),
                    Err(e) => return Err(e),
                }
            }
            if whole {
                used += file.length;
            } else {
                // Whatever came of it is written over by the next one.
                to.cut(used).map_err(Error::File)?;
            }
            self.next += 1;
            self.read = Amount { files: self.read.files + 1, bytes: self.read.bytes + file.length };
            (progress.files, progress.bytes) = (self.read.files, after);
            watch.progress(&progress);
        }
        to.flush().map_err(Error::File)?;
        if let Sink::Memory(b) = to {
            load.held = Held::Memory(Arc::new(b));
        }
        Ok((load, Ended::Done))
    }

    /// Adds what was loaded to the new tape. `serial` is its serial number. An error means that nothing more can be added.
    pub fn unload<T: Transport>(&mut self, w: &mut Writer<'_, T>, serial: &str, load: &Load, watch: &mut dyn Watch) -> Result<(Volume, Ended)> {
        // Nobody should be able to pull the tape out in the middle.
        w.lock(true)?;
        let result = self.unload_locked(w, serial, load, watch);
        let unlocked = w.lock(false);
        let done = result?;
        unlocked?;
        Ok(done)
    }

    fn unload_locked<T: Transport>(&mut self, w: &mut Writer<'_, T>, serial: &str, load: &Load, watch: &mut dyn Watch) -> Result<(Volume, Ended)> {
        watch.step("Copying to the tape");
        let mut session = Session::begin(w, true)?;
        if let Some(name) = &self.rename {
            session.rename(name)?;
        }
        let index = &session.volume().index;
        let new = Base { volume: index.uuid.clone(), serial: serial.into(), tape: index.name.clone(), path: String::new(), generation: 0 };
        for (path, from) in &self.folders {
            session.add_dir(&refs(path), &Source { xattrs: from.xattrs.iter().map(|x| self.moved(x, &new)).collect(), ..from.clone() })?;
        }
        let mut progress = self.progress(self.written);
        let mut ended = Ended::Done;
        let mut from = match &load.held {
            Held::Disk(at) => From::Disk(Ahead::new(at).map_err(Error::File)?),
            Held::Memory(b) => From::Memory { blocks: b.clone(), block: 0, at: 0 },
        };
        session.get_ready()?;
        let mut unsaved = 0;
        let mut meter = Meter::default();
        for part in &load.parts {
            if watch.stop() {
                ended = Ended::Stopped;
                break;
            }
            let (path, file) = &self.files[part.file];
            progress.begin(path.join("/"), file.length);
            let source = Source { times: file.times, read_only: file.read_only, xattrs: file.xattrs.clone() };
            meter.begin(part.bytes);
            let mut data = Counted { from: (&mut from).take(part.bytes), meter: &mut meter, progress: &mut progress, watch, stopped: false };
            match session.add_file(&refs(path), &source, &mut data) {
                Ok(added) if added.bytes == part.bytes && added.sha256 == part.sha256 => {
                    meter.end(added.id, added.bytes, path.last().map_or("", String::as_str));
                    self.written = Amount { files: self.written.files + 1, bytes: self.written.bytes + added.bytes };
                    unsaved += added.bytes;
                }
                Ok(_) => return Err(Error::Damaged(format!("\"{}\" came back different from where it was kept in between", path.join("/")))),
                Err(Error::File(_)) if data.stopped => {
                    ended = Ended::Stopped;
                    break;
                }
                Err(e) => return Err(e),
            }
            progress.files = self.written.files;
            if unsaved >= SAVE_EVERY {
                session.save()?;
                if !session.take_lost().is_empty() {
                    return Err(Error::Full);
                }
                unsaved = 0;
            }
        }
        self.packed = meter.finish();
        watch.step("Finishing the tape");
        // Adding files changed the folders' dates, and backups are found by them.
        let dates: Vec<(&Vec<String>, Times)> = self.folders.iter().map(|(p, s)| (p, s.times)).collect();
        dates.iter().try_for_each(|(p, t)| session.date(&refs(p), *t))?;
        Ok((session.finish()?, ended))
    }

    /// A backup that continues another one on the old tape continues the copy of that one on the new tape.
    fn moved(&self, x: &Xattr, new: &Base) -> Xattr {
        if x.key != BASED_ON {
            return x.clone();
        }
        match serde_json::from_slice::<Base>(&x.value) {
            Ok(b) if b.volume == self.uuid => Base { path: b.path, ..new.clone() }.note(),
            _ => x.clone(),
        }
    }
}

/// Where the new tape's files come from.
enum From {
    Disk(Ahead),
    Memory { blocks: Arc<Blocks>, block: usize, at: usize },
}

impl Read for From {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        let (blocks, block, at) = match self {
            From::Disk(a) => return a.read(to),
            From::Memory { blocks, block, at } => (blocks, block, at),
        };
        while let Some(b) = blocks.all.get(*block) {
            let n = to.len().min(b.len() - *at);
            if n > 0 {
                to[..n].copy_from_slice(&b[*at..*at + n]);
                *at += n;
                return Ok(n);
            }
            if to.is_empty() {
                break;
            }
            (*block, *at) = (*block + 1, 0);
        }
        Ok(0)
    }
}

/// Reads a file in a thread of its own, some way ahead.
struct Ahead {
    pieces: Receiver<std::io::Result<Vec<u8>>>,
    piece: Vec<u8>,
    at: usize,
}

impl Ahead {
    fn new(path: &Path) -> std::io::Result<Ahead> {
        let mut file = std::fs::File::open(path)?;
        let (send, pieces) = sync_channel(PIECES);
        std::thread::spawn(move || loop {
            let mut b = Vec::with_capacity(PIECE);
            let read = Read::by_ref(&mut file).take(PIECE as u64).read_to_end(&mut b).map(|_| b);
            let last = read.as_ref().map_or(true, Vec::is_empty);
            // Nobody may be listening anymore.
            if send.send(read).is_err() || last {
                break;
            }
        });
        Ok(Ahead { pieces, piece: vec![], at: 0 })
    }
}

impl Read for Ahead {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        if self.at == self.piece.len() {
            match self.pieces.recv() {
                Ok(p) => (self.piece, self.at) = (p?, 0),
                Err(_) => return Ok(0),
            }
        }
        let n = to.len().min(self.piece.len() - self.at);
        to[..n].copy_from_slice(&self.piece[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// Says how it's going, and lets a person stop in the middle of a large file.
struct Counted<'a, R> {
    from: R,
    meter: &'a mut Meter,
    progress: &'a mut Progress,
    watch: &'a mut dyn Watch,
    stopped: bool,
}

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, to: &mut [u8]) -> std::io::Result<usize> {
        if self.watch.stop() {
            self.stopped = true;
            return Err(std::io::Error::other("Stopped"));
        }
        let n = self.from.read(to)?;
        self.meter.add(&to[..n]);
        self.progress.bytes += n as u64;
        self.watch.progress(self.progress);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_in_memory_comes_back_as_it_was() {
        let mut to = Sink::Memory(Blocks::default());
        let data: Vec<u8> = (0..BLOCK + 5_000_000).map(|i| ((i * 31) >> 3) as u8).collect();
        to.write_all(&data).unwrap();
        // A file that turned out damaged is taken back, across two pieces.
        to.write_all(&data[..BLOCK]).unwrap();
        to.cut(data.len() as u64).unwrap();
        to.write_all(b"the end").unwrap();
        let Sink::Memory(b) = to else { panic!() };
        assert_eq!(b.all.len(), 2);
        let mut from = From::Memory { blocks: Arc::new(b), block: 0, at: 0 };
        let mut first = vec![0; data.len()];
        from.read_exact(&mut first).unwrap();
        assert!(first == data);
        let mut rest = vec![];
        from.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"the end");

        let mut b = Blocks::default();
        b.write_all(b"abc").unwrap();
        b.cut(0);
        assert!(b.all.is_empty());
    }
}
