//! Making a tape an LTFS tape, and adding files to it.

use crate::index::{Dir, Entry, Extent, File, Index, Lock, Place, Times, Xattr};
use crate::label::{vol1, Label};
use crate::volume::{hex, State, Volume};
use crate::{name, Error, Result, Time, VERSION};
use openlto_drive::tape::{Room, Writer, BLOCK_SIZE};
use openlto_drive::{Attribute, Drive};
use openlto_scsi::Transport;
use sha2::{Digest as _, Sha256};
use std::io::Read;

/// How much of a file may still be written once the drive says the tape is almost full. The rest is for the index.
const LAST_BLOCKS: u32 = 8;

/// The standard name for a file's checksum (Annex F.3).
pub const SHA256: &str = "ltfs.hash.sha256sum";

/// Attributes on the chip (section 10).
mod note {
    pub const VENDOR: u16 = 0x0800;
    pub const PROGRAM: u16 = 0x0801;
    pub const PROGRAM_VERSION: u16 = 0x0802;
    pub const NAME: u16 = 0x0803;
    pub const NAME_ENCODING: u16 = 0x0805;
    pub const BARCODE: u16 = 0x0806;
    pub const FORMAT_VERSION: u16 = 0x080B;
    pub const COHERENCY: u16 = 0x080C;
    pub const VOLUME_ID: u16 = 0x0820;
    pub const LOCKED: u16 = 0x1623;
    /// Everything programs may set.
    pub const ANY: std::ops::Range<u16> = 0x0800..0x0C00;
}

fn new_uuid() -> Result<String> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|e| Error::Refused(format!("The system has no random numbers to give: {e}")))?;
    (b[6], b[8]) = (b[6] & 0x0F | 0x40, b[8] & 0x3F | 0x80);
    let h = hex(&b);
    Ok(format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]))
}

/// **Erases the whole tape** and makes it an empty LTFS volume. `barcode` is what's printed on the cartridge, if anything.
pub fn format<T: Transport>(w: &mut Writer<'_, T>, name: &str, barcode: &str) -> Result<Volume> {
    if !name::fits_xml(name) || name.chars().count() > name::LONGEST {
        return Err(Error::Refused("A tape's name can have up to 255 characters, and no control characters.".into()));
    }
    let label = Label::new(new_uuid()?, BLOCK_SIZE);
    w.format_for_ltfs()?;
    forget_old_notes(w)?;

    for (number, id) in [(0u8, label.index_partition), (1, label.data_partition)] {
        w.overwrite_from(number, 0)?;
        w.write(&vol1(barcode))?;
        w.filemarks(1)?;
        w.write(Label { partition: id, ..label.clone() }.to_xml().as_bytes())?;
        w.filemarks(1)?;
    }
    let mut v = Volume { foreign: false, index: Index::new(&label.uuid, name), label, state: State::CutOff, last: [None; 2], generations: [0; 2], partitions: [0, 1] };
    put_index(w, &mut v, 1)?;
    put_index(w, &mut v, 0)?;
    v.state = State::Clean;

    // Nice to have. A tape is complete without them, so a drive that refuses one doesn't spoil the format.
    let mut text = v.index.name.clone();
    while text.len() > 159 {
        text.pop();
    }
    let mut text = text.into_bytes();
    text.resize(160, 0);
    let extras = [
        vec![Attribute { id: note::NAME_ENCODING, format: 0, value: vec![0x81] }, Attribute { id: note::NAME, format: 2, value: text }],
        vec![Attribute::ascii(note::BARCODE, barcode, 32)],
        vec![Attribute { id: note::VOLUME_ID, format: 0, value: v.label.uuid.clone().into_bytes() }],
        vec![Attribute { id: note::LOCKED, format: 0, value: vec![0] }],
    ];
    let program = [
        Attribute::ascii(note::VENDOR, "OpenLTO", 8),
        Attribute::ascii(note::PROGRAM, "LTFS", 32),
        Attribute::ascii(note::PROGRAM_VERSION, env!("CARGO_PKG_VERSION"), 8),
        Attribute::ascii(note::FORMAT_VERSION, VERSION, 16),
    ];
    w.set_chip(0, &program)?;
    for extra in extras {
        optional(w.set_chip(0, &extra))?;
    }
    Ok(v)
}

/// Lets the drive say no, but not go away.
fn optional(result: openlto_scsi::Result<()>) -> Result<()> {
    match result {
        Err(openlto_scsi::Error::Check { .. }) => Ok(()),
        other => Ok(other?),
    }
}

/// Formatting leaves the last program's notes on the chip, and they'd describe a volume that's gone.
fn forget_old_notes<T: Transport>(w: &mut Writer<'_, T>) -> Result<()> {
    for p in 0..2 {
        let mut old: Vec<_> = w.drive().attributes(p)?.into_iter().filter(|a| note::ANY.contains(&a.id) && !a.value.is_empty()).collect();
        if !old.is_empty() {
            old.iter_mut().for_each(|a| a.value.clear());
            w.set_chip(p, &old)?;
        }
    }
    Ok(())
}

/// Writes the index after everything on a partition, and notes on the chip where it is.
fn put_index<T: Transport>(w: &mut Writer<'_, T>, v: &mut Volume, number: u8) -> Result<()> {
    let data = v.partitions[1];
    let id = if number == data { v.label.data_partition } else { v.label.index_partition };
    let end = w.append_past(number, v.last[number as usize].map_or(0, |p| p.block))?;
    // The index starts after the filemark in front of it.
    v.index.location = Place { partition: id, block: end + 1 };
    v.index.previous = v.last[data as usize];
    let text = v.index.to_xml()?;
    w.filemark_soon()?;
    for block in text.as_bytes().chunks(v.label.block_size) {
        w.write(block)?;
    }
    w.filemarks(1)?;
    let blocks = text.len().div_ceil(v.label.block_size) as u64;
    let now = w.drive().position()?;
    if (now.partition, now.block) != (number as u32, end + blocks + 2) {
        return Err(Error::Drive(openlto_scsi::Error::BadReply("the tape isn't where it should be after writing")));
    }
    v.last[number as usize] = Some(v.index.location);
    if number != data {
        // This is the last thing written for now. The drive counts one more change when the tape first moves away from it,
        // and the notes have to have the number after that. In between, more writing would make them outdated anyway.
        w.drive().locate(number, end + 1)?;
    }
    note_indexes(w, v, number)
}

/// Section 10.3. The two notes are written together, each with the drive's change counter from right now.
fn note_indexes<T: Transport>(w: &mut Writer<'_, T>, v: &mut Volume, written: u8) -> Result<()> {
    let counter = w.drive().change_counter()?;
    if counter.len() > 8 || counter.iter().all(|&b| b == 0) || counter.iter().all(|&b| b == 0xFF) {
        return Ok(());
    }
    v.generations[written as usize] = v.index.generation;
    // The drive gives 4 bytes, but the standard LTFS program ignores a note unless the counter in it has 8.
    let mut long = [0u8; 8];
    long[8 - counter.len()..].copy_from_slice(&counter);
    for p in 0..2u8 {
        // While formatting, the other partition has no index yet.
        let Some(place) = v.last[p as usize] else { continue };
        let mut value = vec![long.len() as u8];
        value.extend(long);
        value.extend(v.generations[p as usize].to_be_bytes());
        value.extend(place.block.to_be_bytes());
        value.extend(43u16.to_be_bytes());
        value.extend(b"LTFS\0");
        value.extend(v.label.uuid.as_bytes());
        value.extend([0, 1]);
        optional(w.set_chip(p, &[Attribute { id: note::COHERENCY, format: 0, value }]))?;
    }
    Ok(())
}

/// A file to be added.
#[derive(Debug, Clone, Default)]
pub struct Source {
    pub times: Times,
    pub read_only: bool,
    pub xattrs: Vec<Xattr>,
}

/// What adding a file did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    pub bytes: u64,
    pub sha256: String,
    /// The tape is almost full: finish up.
    pub room: Room,
}

/// Adds files to a tape. Nothing counts until [`Session::save`] or [`Session::finish`] has written an index: files added
/// after the last one aren't on the tape as far as anybody can tell.
pub struct Session<'w, 'd, T: Transport> {
    w: &'w mut Writer<'d, T>,
    volume: Volume,
    /// The block being filled. Small files share it.
    block: Vec<u8>,
    /// Its number, once the tape is in place for adding files.
    next: Option<u64>,
    changed: bool,
    room: Room,
}

impl<'w, 'd, T: Transport> Session<'w, 'd, T> {
    /// `accept_cut_off` allows adding to a tape whose last session was cut off. The files of that session stay lost.
    pub fn begin(w: &'w mut Writer<'d, T>, accept_cut_off: bool) -> Result<Self> {
        let volume = Volume::open(w.drive())?;
        if volume.index.lock != Lock::Unlocked {
            return Err(Error::Refused("This tape is locked, so nothing can be added to it.".into()));
        }
        if volume.state == State::CutOff && !accept_cut_off {
            return Err(Error::Refused("The last session on this tape was cut off. Files from that session aren't listed.".into()));
        }
        let block = Vec::with_capacity(volume.label.block_size);
        let changed = volume.state == State::CutOff;
        Ok(Session { w, volume, block, next: None, changed, room: Room::Plenty })
    }

    pub fn volume(&self) -> &Volume {
        &self.volume
    }

    /// Makes a folder, with those it's in. One that's already there is left as it is.
    pub fn add_dir(&mut self, path: &[&str], from: &Source) -> Result<()> {
        if !path.is_empty() && matches!(self.volume.index.find(path), Some(Entry::Dir(_))) {
            return Ok(());
        }
        let dir: &mut Dir = self.volume.index.dir_at(path, from.times)?;
        (dir.read_only, dir.xattrs) = (from.read_only, from.xattrs.clone());
        self.changed = true;
        Ok(())
    }

    /// Adds a file, or a newer version of one that's there. With an error, the list of files stays as it was.
    pub fn add_file(&mut self, path: &[&str], from: &Source, data: &mut dyn Read) -> Result<Added> {
        let Some((file_name, folders)) = path.split_last() else { return Err(Error::Refused("The file has no name.".into())) };
        if let Some(why) = name::problem(file_name) {
            return Err(Error::Refused(format!("\"{file_name}\" can't be stored: {why}.")));
        }
        let key = name::tidy(file_name);
        if matches!(self.volume.index.find(path), Some(Entry::Dir(_))) {
            return Err(Error::Refused(format!("\"{file_name}\" is a folder on the tape, so it can't be a file too.")));
        }
        // Anything wrong with the folders should come out before the data is written.
        self.volume.index.dir_at(folders, Times::all(Time::now()))?;
        self.changed = true;
        if self.room == Room::NearEnd {
            return Err(Error::Full);
        }
        self.settle()?;

        let start = (self.next.unwrap_or_default(), self.block.len() as u64);
        let mut hash = Sha256::new();
        let mut bytes = 0u64;
        let mut last_blocks = LAST_BLOCKS;
        loop {
            // Straight into the block, so that nothing is copied twice.
            let filled = self.block.len();
            self.block.resize(self.volume.label.block_size, 0);
            let read = loop {
                match data.read(&mut self.block[filled..]) {
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    other => break other,
                }
            };
            let n = *read.as_ref().unwrap_or(&0);
            hash.update(&self.block[filled..filled + n]);
            self.block.truncate(filled + n);
            if let Err(e) = read {
                // What was written of it stays behind unused.
                return Err(Error::File(e));
            }
            if n == 0 {
                break;
            }
            bytes += n as u64;
            if self.block.len() == self.volume.label.block_size {
                self.flush()?;
                if self.room == Room::NearEnd {
                    last_blocks -= 1;
                    if last_blocks == 0 {
                        return Err(Error::Full);
                    }
                }
            }
        }
        let sha256 = hex(&hash.finalize());
        let id = self.volume.index.next_id()?;
        let mut xattrs: Vec<_> = from.xattrs.iter().filter(|x| x.key != SHA256).cloned().collect();
        xattrs.push(Xattr { key: SHA256.into(), value: sha256.clone().into_bytes() });
        let place = Place { partition: self.volume.label.data_partition, block: start.0 };
        // An empty file has no pieces.
        let extents = (bytes > 0).then_some(Extent { start: place, byte_offset: start.1, bytes, file_offset: 0 }).into_iter().collect();
        let file = File { id, length: bytes, times: from.times, read_only: from.read_only, xattrs, extents, ..File::default() };
        let dir = self.volume.index.dir_at(folders, from.times)?;
        dir.entries.insert(key, Entry::File(file));
        (dir.times.modified, dir.times.changed) = (Time::now(), Time::now());
        Ok(Added { bytes, sha256, room: self.room })
    }

    /// For tests: leaves a file the way programs do that store no checksums.
    #[doc(hidden)]
    pub fn drop_checksum(&mut self, folders: &[&str], name: &str) -> Result<()> {
        if let Some(Entry::File(f)) = self.volume.index.dir_at(folders, Times::default())?.entries.get_mut(name) {
            f.xattrs.retain(|x| x.key != SHA256);
        }
        Ok(())
    }

    /// Replaces the extra attributes of a folder.
    pub fn describe(&mut self, path: &[&str], xattrs: Vec<Xattr>) -> Result<()> {
        if !matches!(self.volume.index.find(path), Some(Entry::Dir(_))) {
            return Err(Error::Refused(format!("There's no folder \"{}\" on the tape.", path.join("/"))));
        }
        let dir = self.volume.index.dir_at(path, Times::default())?;
        (dir.xattrs, dir.times.changed) = (xattrs, Time::now());
        self.changed = true;
        Ok(())
    }

    /// Gives a folder its dates. Adding something to it changes them, so for a copy of a folder this comes last.
    pub fn date(&mut self, path: &[&str], times: Times) -> Result<()> {
        if !matches!(self.volume.index.find(path), Some(Entry::Dir(_))) {
            return Err(Error::Refused(format!("There's no folder \"{}\" on the tape.", path.join("/"))));
        }
        self.volume.index.dir_at(path, times)?.times = times;
        self.changed = true;
        Ok(())
    }

    /// Winds the tape to where the next file goes. That happens by itself, but it can take half a minute, so it's good to
    /// do it while something else goes on.
    pub fn get_ready(&mut self) -> Result<()> {
        self.settle()
    }

    /// Goes to the end of the data partition, unless the tape is there already.
    fn settle(&mut self) -> Result<()> {
        if self.next.is_none() {
            let data = self.volume.partitions[1];
            self.next = Some(self.w.append_past(data, self.volume.last[data as usize].map_or(0, |p| p.block))?);
        }
        Ok(())
    }

    /// Writes the block being filled, full or not.
    fn flush(&mut self) -> Result<()> {
        if self.block.is_empty() {
            return Ok(());
        }
        match self.w.write(&self.block) {
            Ok(Room::NearEnd) => self.room = Room::NearEnd,
            Ok(Room::Plenty) => {}
            Err(openlto_scsi::Error::Check { sense, .. }) if sense.key == openlto_scsi::key::VOLUME_OVERFLOW => return Err(Error::Full),
            Err(e) => return Err(e.into()),
        }
        self.block.clear();
        self.next = self.next.map(|n| n + 1);
        Ok(())
    }

    /// Writes an index, so that everything added so far is safe on the tape even if the next moment the power fails.
    pub fn save(&mut self) -> Result<()> {
        if !self.changed {
            return Ok(());
        }
        if !self.block.is_empty() {
            self.settle()?;
            self.flush()?;
        }
        if let Some(expected) = self.next.take() {
            // Every file's place was worked out by counting blocks. Check that against the drive before relying on it.
            let p = self.w.drive().position()?;
            if (p.partition, p.block) != (self.volume.partitions[1] as u32, expected) {
                return Err(Error::Drive(openlto_scsi::Error::BadReply("the tape isn't where it should be after writing")));
            }
        }
        self.volume.index.generation += 1;
        (self.volume.index.updated, self.volume.index.creator, self.volume.index.version) = (Time::now(), crate::creator(), VERSION.into());
        let [_, data] = self.volume.partitions;
        put_index(self.w, &mut self.volume, data)?;
        (self.volume.state, self.changed) = (State::Behind, false);
        Ok(())
    }

    /// Saves, and then lets somebody read what's on the tape, before the way back to the index partition. From here on until
    /// [`Session::finish`], everything is listed on the data partition, and only the index partition is behind.
    pub fn look<R>(&mut self, look: impl FnOnce(&mut Drive<T>, &Volume) -> R) -> Result<R> {
        self.save()?;
        // The next file would have to look for its place again.
        self.next = None;
        Ok(look(self.w.drive(), &self.volume))
    }

    /// Saves, and puts the index on the index partition too. The tape is complete after this.
    pub fn finish(mut self) -> Result<Volume> {
        self.save()?;
        if self.volume.state != State::Clean {
            let [index, _] = self.volume.partitions;
            put_index(self.w, &mut self.volume, index)?;
            self.volume.state = State::Clean;
        }
        Ok(self.volume)
    }
}
