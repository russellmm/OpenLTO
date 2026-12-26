//! Finding the current index on a tape, and reading files.

use crate::index::{Extent, File, Index, Place, Times};
use crate::label::{is_vol1, Label};
use crate::{damaged, Error, Result};
use openlto_drive::tape::Found;
use openlto_drive::{chip, Drive};
use openlto_scsi::Transport;
use sha2::{Digest as _, Sha256};
use std::io::Write;
use std::sync::Mutex;

/// An index larger than this isn't one. A file takes about 1 KB, so this is some four million files.
const LARGEST_INDEX: usize = 4 << 30;

/// The labels of tapes this program has opened, with the numbers of their partitions. A label only changes when the tape is
/// formatted, and then it also gets another volume number.
static SEEN: Mutex<Vec<(Label, [u8; 2])>> = Mutex::new(Vec::new());
const MOST_SEEN: usize = 64;

/// How the last program left the tape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Finished properly, on both partitions.
    Clean,
    /// Everything is in an index, but the index partition is behind. Finishing the next session puts it right.
    Behind,
    /// Something was written after the last index, so a session was cut off. Files from that session aren't listed.
    CutOff,
}

/// An LTFS tape and what's on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    pub label: Label,
    pub index: Index,
    pub state: State,
    /// The last index on each partition, by its number on the tape. A new index has to point back to the one on the data
    /// partition.
    pub(crate) last: [Option<Place>; 2],
    /// Which generation those are.
    pub(crate) generations: [u64; 2],
    /// The numbers the drive uses for the index partition and the data partition.
    pub(crate) partitions: [u8; 2],
    /// Another program wrote it, in a format of its own. Its files are in pieces: see [`Volume::from_pieces`].
    pub foreign: bool,
}

/// On a file of another program: how many filemarks are in front of it on the tape.
const MARKS: &str = "openlto.filemarks";
/// Such a program writes pieces of 32 KB. One that's longer than this and than what's left of the file is damaged.
const LONGEST_PIECE: u64 = 1 << 20;
/// In front of each piece of such a file: its length, its length on the tape (both 4 bytes, lowest first), and 2 more bytes.
pub const PIECE_HEADER: usize = 10;

impl File {
    /// A file of another program, for [`Volume::from_pieces`]. It starts at `block`, `skip` bytes in.
    pub fn in_pieces(length: u64, times: Times, block: u64, skip: u64, marks: u64) -> File {
        let start = Place { partition: 'a', block };
        let extents = if length > 0 { vec![Extent { start, byte_offset: skip, bytes: length, file_offset: 0 }] } else { vec![] };
        File { length, times, extents, xattrs: vec![crate::Xattr { key: MARKS.into(), value: marks.to_string().into_bytes() }], ..File::default() }
    }
}

impl Volume {
    /// A tape from another program, made to look like an LTFS volume, so that everything that lists and restores files
    /// works with it. Nothing can be added to it, because [`crate::Session`] opens the tape itself and finds no LTFS.
    ///
    /// Each file is a row of pieces with a short header each, ends with an empty piece, and has a filemark after it. The
    /// numbers of its files and folders are given out here.
    pub fn from_pieces(mut index: Index, block_size: usize) -> Volume {
        fn number(d: &mut crate::Dir, last: &mut u64) {
            for e in d.entries.values_mut() {
                *last += 1;
                match e {
                    crate::Entry::Dir(d) => {
                        d.id = *last;
                        number(d, last);
                    }
                    crate::Entry::File(f) => f.id = *last,
                }
            }
        }
        let mut last = index.highest_id;
        number(&mut index.root, &mut last);
        // Every index is somewhere on its tape. This one isn't, but it's also kept as a file, and read back from there.
        (index.highest_id, index.location, index.policy_may_change) = (last, Place { partition: 'a', block: 1 }, false);
        let label = Label::new(index.uuid.clone(), block_size);
        Volume { label, index, state: State::Clean, last: [None; 2], generations: [0; 2], partitions: [0; 2], foreign: true }
    }

    pub(crate) fn number(&self, partition: char) -> Result<u8> {
        match partition {
            p if p == self.label.index_partition => Ok(self.partitions[0]),
            p if p == self.label.data_partition => Ok(self.partitions[1]),
            p => damaged(format!("there's no partition \"{p}\"")),
        }
    }

    /// Reads the labels and finds the newest index.
    pub fn open<T: Transport>(drive: &mut Drive<T>) -> Result<Volume> {
        // Asking first also hears any news the drive has saved up, such as that this tape was just put in.
        match drive.state()? {
            openlto_drive::State::Ready => {}
            openlto_drive::State::Empty => return Err(Error::Refused("There's no tape in the drive.".into())),
            _ => return Err(Error::Refused("The tape isn't ready.".into())),
        }
        if let Some(v) = Volume::from_here(drive)? {
            return Ok(v);
        }
        let label = read_label(drive, 0)?;
        if drive.max_transfer().is_some_and(|m| m < label.block_size) {
            return Err(Error::Refused(format!("This tape was written with blocks of {} KB. {}.", label.block_size / 1024, openlto_drive::tape::too_large(label.block_size))));
        }
        let (i, d) = match label.partition {
            p if p == label.index_partition => (0, 1),
            p if p == label.data_partition => (1, 0),
            _ => return damaged("its label doesn't say which partition it's on"),
        };
        let mut v = Volume { index: Index::new(&label.uuid, ""), label, state: State::Clean, last: [None; 2], generations: [0; 2], partitions: [i, d], foreign: false };

        // The chip saves going to the end of both partitions, if it can be trusted. Its notes name the volume for each
        // partition, so then the second label has nothing to add. Every change of partition takes some 20 seconds.
        if let Some(index) = v.by_chip(drive)? {
            v.index = index;
            v.state = if v.finished() { State::Clean } else { State::Behind };
            v.remember();
            return Ok(v);
        }
        let other = read_label(drive, 1)?;
        if !v.label.same_volume(&other) {
            return damaged("the two partitions belong to different volumes");
        }
        if other.partition == v.label.partition {
            return damaged("both labels are for the same partition");
        }
        let (on_index, whole_i) = v.last_index(drive, i)?;
        let (on_data, whole_d) = v.last_index(drive, d)?;
        v.last[i as usize] = on_index.as_ref().map(|i| i.location);
        v.last[d as usize] = on_data.as_ref().map(|i| i.location);
        v.generations[i as usize] = on_index.as_ref().map_or(0, |i| i.generation);
        v.generations[d as usize] = on_data.as_ref().map_or(0, |i| i.generation);
        let newest = match (on_index, on_data) {
            // With the same number, the contents are the same. The one on the index partition has the back pointer.
            (Some(a), Some(b)) => if b.generation > a.generation { b } else { a },
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => return damaged("no usable index was found on either partition"),
        };
        v.index = newest;
        v.state = match (whole_i && whole_d, v.finished()) {
            (true, true) => State::Clean,
            (true, false) => State::Behind,
            _ => State::CutOff,
        };
        Ok(v)
    }

    fn remember(&self) {
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        seen.retain(|(l, _)| l.uuid != self.label.uuid);
        seen.insert(0, (self.label.clone(), self.partitions));
        seen.truncate(MOST_SEEN);
    }

    /// If the tape is among the last files on it, such as after a restore or a check, the way to the label and the index at
    /// its start can take a minute, and another one back. The same index is also right behind the files, so that one does,
    /// if the chip says that both are current and the label is known.
    fn from_here<T: Transport>(drive: &mut Drive<T>) -> Result<Option<Volume>> {
        let at = drive.position()?;
        if at.partition > 1 || at.block == 0 {
            return Ok(None);
        }
        let mut notes = vec![];
        for p in 0..2u8 {
            match drive.attributes(p) {
                Ok(a) => match chip::index(&a).filter(|n| n.up_to_date && n.block > 0) {
                    Some(n) => notes.push(n),
                    None => return Ok(None),
                },
                Err(e @ (openlto_scsi::Error::Disconnected | openlto_scsi::Error::Io(_))) => return Err(e.into()),
                Err(_) => return Ok(None),
            }
        }
        let known = SEEN.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(l, _)| notes.iter().all(|n| n.volume_id.eq_ignore_ascii_case(&l.uuid))).cloned();
        let Some((label, partitions)) = known else { return Ok(None) };
        let note = &notes[partitions[1] as usize];
        if at.partition != partitions[1] as u32 || at.block * 2 < note.block || notes[0].generation != notes[1].generation {
            return Ok(None);
        }
        let mut v = Volume { index: Index::new(&label.uuid, ""), label, state: State::Clean, last: [None; 2], generations: [0; 2], partitions, foreign: false };
        match v.read_index(drive, partitions[1], note.block)? {
            Some(index) if index.generation == note.generation => v.index = index,
            _ => return Ok(None),
        }
        for (n, id) in [(partitions[0], v.label.index_partition), (partitions[1], v.label.data_partition)] {
            v.last[n as usize] = Some(Place { partition: id, block: notes[n as usize].block });
            v.generations[n as usize] = notes[n as usize].generation;
        }
        Ok(Some(v))
    }

    /// Reads the index on the index partition again and compares it with what it should be.
    pub fn index_reads_back<T: Transport>(&self, drive: &mut Drive<T>) -> Result<bool> {
        let i = self.partitions[0];
        let Some(place) = self.last[i as usize] else { return Ok(false) };
        Ok(self.read_index(drive, i, place.block)?.is_some_and(|back| back == self.index))
    }

    /// The newest index is on the index partition and points to the last one on the data partition (section 5.4.3).
    fn finished(&self) -> bool {
        self.index.location.partition == self.label.index_partition && self.index.previous == self.last[self.partitions[1] as usize]
    }

    /// Uses the notes on the chip (section 10.3). They count only if nothing was written since, on either partition.
    fn by_chip<T: Transport>(&mut self, drive: &mut Drive<T>) -> Result<Option<Index>> {
        let mut notes = vec![];
        for p in 0..2u8 {
            // A chip that can't be read only means the long way.
            let note = match drive.attributes(p) {
                Ok(a) => chip::index(&a),
                Err(e @ (openlto_scsi::Error::Disconnected | openlto_scsi::Error::Io(_))) => return Err(e.into()),
                Err(_) => None,
            };
            match note.filter(|n| n.up_to_date && n.volume_id.eq_ignore_ascii_case(&self.label.uuid) && n.block > 0) {
                Some(n) => notes.push(n),
                None => return Ok(None),
            }
        }
        // The index partition wins when both have the same number.
        let [i, d] = self.partitions;
        let newest = if notes[d as usize].generation > notes[i as usize].generation { d } else { i };
        let note = &notes[newest as usize];
        match self.read_index(drive, newest, note.block)? {
            Some(index) if index.generation == note.generation => {
                for p in 0..2u8 {
                    let id = if p == i { self.label.index_partition } else { self.label.data_partition };
                    self.last[p as usize] = Some(Place { partition: id, block: notes[p as usize].block });
                    self.generations[p as usize] = notes[p as usize].generation;
                }
                Ok(Some(index))
            }
            _ => Ok(None),
        }
    }

    /// The last index on a partition, and whether it's the last thing there.
    fn last_index<T: Transport>(&self, drive: &mut Drive<T>, number: u8) -> Result<(Option<Index>, bool)> {
        drive.locate(number, 0)?;
        drive.to_end_of_data()?;
        let end = drive.position()?;
        let mut whole = true;
        // An index sits between two filemarks. The first two on a partition belong to the label.
        let mut marks = end.filemarks;
        while marks > 2 {
            // To just after the filemark before the last one that hasn't been looked at.
            drive.locate(number, 0)?;
            drive.space_filemarks(marks as i64 - 1)?;
            let start = drive.position()?.block;
            if let Some(index) = self.read_index(drive, number, start)? {
                whole &= drive.position()?.block == end.block;
                return Ok((Some(index), whole));
            }
            marks -= 1;
        }
        whole = false;
        Ok((None, whole))
    }

    /// Reads an index, if that's what is there. File contents that look like one don't count: a real one says where it is
    /// and which volume it belongs to (section 5.4.2).
    fn read_index<T: Transport>(&self, drive: &mut Drive<T>, number: u8, block: u64) -> Result<Option<Index>> {
        drive.locate(number, block)?;
        let mut text = vec![];
        let mut buffer = vec![0; self.label.block_size];
        loop {
            match drive.read(&mut buffer) {
                Ok(Found::Block(n)) => {
                    text.extend_from_slice(&buffer[..n]);
                    if text.len() == n && !looks_like_index(&text) || text.len() > LARGEST_INDEX {
                        return Ok(None);
                    }
                }
                Ok(Found::Filemark) if !text.is_empty() => break,
                Ok(_) => return Ok(None),
                Err(e @ (openlto_scsi::Error::Disconnected | openlto_scsi::Error::Io(_) | openlto_scsi::Error::TapeChanged)) => return Err(e.into()),
                // An unreadable index: an older one may still be fine.
                Err(_) => return Ok(None),
            }
        }
        let Ok(text) = String::from_utf8(text) else { return Ok(None) };
        match Index::parse(&text) {
            Ok(i) => {
                let here = self.number(i.location.partition).ok() == Some(number) && i.location.block == block;
                Ok((here && i.uuid.eq_ignore_ascii_case(&self.label.uuid)).then_some(i))
            }
            // Newer than OpenLTO knows. Passing over it would show outdated contents, or worse, write over the rest.
            Err(e @ Error::Refused(_)) => Err(e),
            Err(_) => Ok(None),
        }
    }
}

fn looks_like_index(start: &[u8]) -> bool {
    let start = &start[..start.len().min(1000)];
    start.windows(10).any(|w| w == b"<ltfsindex")
}

fn read_label<T: Transport>(drive: &mut Drive<T>, number: u8) -> Result<Label> {
    let not = |why: &str| Err(Error::NotLtfs(why.into()));
    match drive.locate(number, 0) {
        Err(openlto_scsi::Error::Check { .. }) if number > 0 => return not("it has only one partition"),
        other => other?,
    }
    // Large enough for whatever block another program may have put here.
    let mut buffer = vec![0; drive.max_transfer().unwrap_or(1 << 20).min(1 << 20)];
    match drive.read(&mut buffer)? {
        Found::Block(n) if is_vol1(&buffer[..n]) => {}
        Found::EndOfData => return not("it's blank"),
        _ => return not("it was written by another program"),
    }
    if drive.read(&mut buffer)? != Found::Filemark {
        return not("the label isn't complete");
    }
    let Found::Block(n) = drive.read(&mut buffer)? else { return not("the label isn't complete") };
    let Ok(text) = std::str::from_utf8(&buffer[..n]) else { return not("the label can't be read") };
    let label = Label::parse(text)?;
    if drive.read(&mut buffer)? != Found::Filemark {
        return damaged("something follows the label");
    }
    Ok(label)
}

/// What reading a file showed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub sha256: String,
    /// Whether that's the checksum stored with the file. `None` if there's none to compare with.
    pub matches: Option<bool>,
}

/// Reads files. Going through them in the order they're on the tape saves a lot of winding: see [`order`].
pub struct Reader<'a, T: Transport> {
    drive: &'a mut Drive<T>,
    volume: &'a Volume,
    /// The block in `buffer`. Small files share blocks, so the next file is often in the one just read.
    held: Option<(u8, u64, usize)>,
    /// Where the tape is.
    at: Option<(u8, u64)>,
    /// The file of another program that was just read to its end: the filemarks before it. The next thing is its own.
    ended: Option<u64>,
    buffer: Vec<u8>,
}

/// Where a file starts, for sorting.
pub fn order(volume: &Volume, file: &File) -> (u8, u64, u64) {
    let first = file.extents.first();
    first.and_then(|e| Some((volume.number(e.start.partition).ok()?, e.start.block, e.byte_offset))).unwrap_or_default()
}

impl<'a, T: Transport> Reader<'a, T> {
    pub fn new(drive: &'a mut Drive<T>, volume: &'a Volume) -> Self {
        let buffer = vec![0; volume.label.block_size];
        Reader { drive, volume, held: None, at: None, ended: None, buffer }
    }

    fn block(&mut self, partition: u8, block: u64) -> Result<usize> {
        if let Some((p, b, len)) = self.held {
            if (p, b) == (partition, block) {
                return Ok(len);
            }
        }
        self.held = None;
        if self.at.take() != Some((partition, block)) {
            self.drive.locate(partition, block)?;
        }
        match self.drive.read(&mut self.buffer)? {
            Found::Block(len) => {
                (self.held, self.at) = (Some((partition, block, len)), Some((partition, block + 1)));
                Ok(len)
            }
            _ => damaged(format!("block {block} should hold part of a file and doesn't")),
        }
    }

    /// Reads a whole file into `to`, and checks it against its checksum.
    pub fn read(&mut self, file: &File, to: &mut dyn Write) -> Result<Checked> {
        if self.volume.foreign {
            return self.read_pieces(file, to);
        }
        let mut hash = Sha256::new();
        let mut done = 0;
        for e in &file.extents {
            zeros(e.file_offset - done, &mut hash, to)?;
            let partition = self.volume.number(e.start.partition)?;
            let (mut block, mut skip, mut left) = (e.start.block, e.byte_offset, e.bytes);
            while left > 0 {
                let len = self.block(partition, block)?;
                // Only the last block of a stretch may be short, so running out early means the index is wrong.
                let end = (len as u64).min(skip.saturating_add(left));
                if skip >= end || (end - skip < left && len < self.buffer.len()) {
                    return damaged(format!("block {block} is shorter than it should be"));
                }
                let piece = &self.buffer[skip as usize..end as usize];
                hash.update(piece);
                to.write_all(piece).map_err(Error::File)?;
                left -= end - skip;
                (block, skip) = (block + 1, 0);
            }
            done = e.file_offset + e.bytes;
        }
        zeros(file.length - done, &mut hash, to)?;
        let sha256 = hex(&hash.finalize());
        let matches = file.sha256().map(|stored| stored == sha256);
        Ok(Checked { sha256, matches })
    }
}

impl<T: Transport> Reader<'_, T> {
    /// Winds to the start of a file from another program. Where it is was worked out from the sizes of all files before it,
    /// so the drive's own count of filemarks has the last word.
    fn find_piece(&mut self, block: u64, marks: u64) -> Result<u64> {
        let (at, ended) = (self.at.take(), self.ended.take());
        self.held = None;
        // Right behind the file that was read last.
        if let (Some((0, at)), Some(before)) = (at, ended) {
            if before + 1 == marks && self.drive.read(&mut self.buffer)? == Found::Filemark {
                self.at = Some((0, at + 1));
                return Ok(at + 1);
            }
        }
        // The filemark in front of the file shows that this is the right place.
        self.drive.locate(0, block.saturating_sub((marks > 0) as u64))?;
        let mut here = self.drive.position()?;
        if marks > 0 && !(here.filemarks == marks - 1 && self.drive.read(&mut self.buffer)? == Found::Filemark) {
            if here.filemarks < marks {
                self.drive.space_filemarks((marks - here.filemarks) as i64)?;
            } else {
                // To the front of the filemark before the file, and then over it.
                self.drive.space_filemarks(-((here.filemarks - marks) as i64) - 1)?;
                self.drive.space_filemarks(1)?;
            }
        }
        if marks > 0 {
            here = self.drive.position()?;
        }
        if here.filemarks != marks {
            return Err(Error::Unreadable("It isn't where it should be on the tape".into()));
        }
        self.at = Some((0, here.block));
        Ok(here.block)
    }

    fn read_pieces(&mut self, file: &File, to: &mut dyn Write) -> Result<Checked> {
        let mut hash = Sha256::new();
        let mut length = 0u64;
        if let Some(e) = file.extents.first() {
            let marks = file.xattrs.iter().find(|x| x.key == MARKS).and_then(|x| std::str::from_utf8(&x.value).ok()?.parse().ok());
            let Some(marks) = marks else { return Err(Error::Unreadable("There's no note of where it is on the tape".into())) };
            let mut block = self.find_piece(e.start.block, marks)?;
            let mut skip = e.byte_offset as usize;
            loop {
                let mut head = [0u8; PIECE_HEADER];
                let mut got = 0;
                while got < PIECE_HEADER {
                    let len = self.block(0, block)?;
                    let n = len.saturating_sub(skip).min(PIECE_HEADER - got);
                    head[got..got + n].copy_from_slice(&self.buffer[skip..skip + n]);
                    (got, skip) = (got + n, skip + n);
                    if skip >= len {
                        (block, skip) = (block + 1, 0);
                    }
                }
                let number = |i: usize| u32::from_le_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]) as u64;
                let (whole, stored) = (number(0), number(4));
                if whole == 0 && stored == 0 {
                    self.ended = Some(marks);
                    break;
                }
                if whole != stored || head[8..] != [0, 0] || whole > LONGEST_PIECE.max(file.length.saturating_sub(length)) {
                    let odd = length == 0 && whole <= file.length;
                    let what = if odd { "The program that wrote this tape may have compressed or encrypted it, and OpenLTO can't undo that" } else { "It's damaged: its pieces don't fit together" };
                    return Err(Error::Unreadable(what.into()));
                }
                let mut left = whole as usize;
                while left > 0 {
                    let len = self.block(0, block)?;
                    let n = len.saturating_sub(skip).min(left);
                    let piece = &self.buffer[skip..skip + n];
                    hash.update(piece);
                    to.write_all(piece).map_err(Error::File)?;
                    (left, skip) = (left - n, skip + n);
                    if skip >= len {
                        (block, skip) = (block + 1, 0);
                    }
                }
                length += whole;
                if length > file.length {
                    break;
                }
            }
        }
        // There's no checksum. But a file with another length than in the list isn't the file in the list.
        Ok(Checked { sha256: hex(&hash.finalize()), matches: (length != file.length).then_some(false) })
    }
}

/// Gaps in a file are zeros that aren't on the tape.
fn zeros(mut n: u64, hash: &mut Sha256, to: &mut dyn Write) -> Result<()> {
    let empty = [0u8; 64 * 1024];
    while n > 0 {
        let piece = &empty[..n.min(empty.len() as u64) as usize];
        hash.update(piece);
        to.write_all(piece).map_err(Error::File)?;
        n -= piece.len() as u64;
    }
    Ok(())
}

pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}
