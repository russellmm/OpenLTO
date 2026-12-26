//! Making a tape an LTFS tape, and adding files to it.

use crate::index::{Dir, Entry, Extent, File, Index, Lock, Place, Times, Xattr};
use crate::label::{vol1, Label};
use crate::volume::{hex, State, Volume};
use crate::{name, Error, Result, Time, VERSION};
use openlto_drive::tape::{too_large, Room, Writer, BLOCK_SIZE};
use openlto_drive::{Attribute, Drive};
use openlto_scsi::Transport;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::io::Read;

/// How much of a file may still be written once the drive says the tape is almost full. The rest is for the index.
const LAST_BLOCKS: u32 = 8;
/// Left free on the data partition besides what the list of files needs: this much, or a hundredth of a small one.
const SPARE: u64 = 512 << 20;
/// Where the first index on a partition begins: right behind the label, which is two blocks with a filemark each.
const BEHIND_LABEL: u64 = 4;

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
    format_with(w, name, barcode, BLOCK_SIZE)
}

/// The same with blocks of another size. The tape keeps it until it's erased, and everything that reads or writes it goes by
/// what its label says.
pub fn format_with<T: Transport>(w: &mut Writer<'_, T>, name: &str, barcode: &str, block: usize) -> Result<Volume> {
    if !name::fits_xml(name) || name.chars().count() > name::LONGEST {
        return Err(Error::Refused("A tape's name can have up to 255 characters, and no control characters.".into()));
    }
    if w.drive().max_transfer().is_some_and(|m| m < block) {
        return Err(Error::Refused(format!("{}. Nothing was changed on the tape.", too_large(block))));
    }
    let label = Label::new(new_uuid()?, block);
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
    put_index(w, &mut v, 1, None)?;
    put_index(w, &mut v, 0, None)?;
    v.state = State::Clean;

    // Nice to have. A tape is complete without them, so a drive that refuses one doesn't spoil the format.
    let extras = [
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
    name_on_chip(w, &v.index.name)?;
    for extra in extras {
        optional(w.set_chip(0, &extra))?;
    }
    Ok(v)
}

/// How much of a name fits on the chip, in bytes.
pub const ON_CHIP: usize = 159;

/// Writes a volume's name on the chip, as much of it as fits. That takes no winding, and nothing on the tape itself changes.
/// Programs can do without it, so it's fine if the drive refuses.
pub fn name_on_chip<T: Transport>(w: &mut Writer<'_, T>, name: &str) -> Result<()> {
    let mut text = name.to_string();
    while text.len() > ON_CHIP {
        text.pop();
    }
    let mut text = text.into_bytes();
    text.resize(ON_CHIP + 1, 0);
    optional(w.set_chip(0, &[Attribute { id: note::NAME_ENCODING, format: 0, value: vec![0x81] }, Attribute { id: note::NAME, format: 2, value: text }]))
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

/// The drive has no more tape. It may say so one or a few commands late.
fn is_end(e: &openlto_scsi::Error) -> bool {
    matches!(e, openlto_scsi::Error::Check { sense, .. } if sense.key == openlto_scsi::key::VOLUME_OVERFLOW)
}

fn or_full(e: openlto_scsi::Error) -> Error {
    if is_end(&e) { Error::Full } else { e.into() }
}

/// For moving away from the end of the tape: a drive may first have to say what it couldn't write anymore.
fn after_the_end<R>(mut go: impl FnMut() -> openlto_scsi::Result<R>) -> Result<R> {
    for _ in 0..3 {
        match go() {
            Err(e) if is_end(&e) => {}
            other => return Ok(other?),
        }
    }
    go().map_err(or_full)
}

/// Writes the index after everything on a partition, or from a block that's to be written over, and notes on the chip
/// where it is.
fn put_index<T: Transport>(w: &mut Writer<'_, T>, v: &mut Volume, number: u8, over: Option<u64>) -> Result<()> {
    let data = v.partitions[1];
    let id = if number == data { v.label.data_partition } else { v.label.index_partition };
    let end = match over {
        Some(block) => after_the_end(|| w.overwrite_from(number, block)).map(|()| block)?,
        None => w.append_past(number, v.last[number as usize].map_or(0, |p| p.block))?,
    };
    // The index starts after the filemark in front of it.
    v.index.location = Place { partition: id, block: end + 1 };
    v.index.previous = v.last[data as usize];
    let text = v.index.to_xml()?;
    w.filemark_soon().map_err(or_full)?;
    for block in text.as_bytes().chunks(v.label.block_size) {
        w.write(block).map_err(or_full)?;
    }
    w.filemarks(1).map_err(or_full)?;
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
    v.generations[written as usize] = v.index.generation;
    let counter = w.drive().change_counter()?;
    if counter.len() > 8 || counter.iter().all(|&b| b == 0) || counter.iter().all(|&b| b == 0xFF) {
        return Ok(());
    }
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
    /// The file's number on this tape. No other file ever gets the same one.
    pub id: u64,
    pub bytes: u64,
    pub sha256: String,
    /// The tape is almost full: finish up.
    pub room: Room,
}

/// About how much room a file or folder takes in the index, rather too much than too little.
fn weight(name: &str, xattrs: &[Xattr]) -> u64 {
    1100 + 2 * name.len() as u64 + xattrs.iter().map(|x| 60 + x.key.len() as u64 + x.value.len() as u64 * 4 / 3).sum::<u64>()
}

/// Takes the files out of a folder that need anything from `block` on. `lost` gets their paths and lengths.
fn drop_from(dir: &mut Dir, path: &mut Vec<String>, partition: char, block: u64, size: u64, lost: &mut Vec<(Vec<String>, u64)>) {
    dir.entries.retain(|name, e| {
        path.push(name.clone());
        let stays = match e {
            Entry::Dir(d) => {
                drop_from(d, path, partition, block, size, lost);
                true
            }
            Entry::File(f) => {
                let stays = !f.extents.iter().any(|x| x.start.partition == partition && x.start.block + (x.byte_offset + x.bytes).div_ceil(size) > block);
                if !stays {
                    lost.push((path.clone(), f.length));
                }
                stays
            }
        };
        path.pop();
        stays
    });
}

/// Adds files to a tape. Nothing counts until [`Session::save`] or [`Session::finish`] has written an index: files added
/// after the last one aren't on the tape as far as anybody can tell.
///
/// The index needs room too, so a session stops taking files while there's still enough of it. If the tape ends sooner than
/// the drive said, the last files make way for the index: see [`Session::take_lost`].
pub struct Session<'w, 'd, T: Transport> {
    w: &'w mut Writer<'d, T>,
    volume: Volume,
    /// The block being filled. Small files share it.
    block: Vec<u8>,
    /// Its number, once the tape is in place for adding files.
    next: Option<u64>,
    changed: bool,
    room: Room,
    /// The first block that was written since the last index.
    began: Option<u64>,
    /// Files from before that which got a newer version since.
    replaced: BTreeMap<Vec<String>, Entry>,
    /// The tape ended before everything was on it.
    over: bool,
    /// What's left is needed for the index.
    tight: bool,
    /// How large the index is, about.
    listed: u64,
    /// How much room there still is, going by the drive's last answer and what was written since.
    left: Option<u64>,
    /// How much of the data partition stays free besides the index.
    spare: u64,
    /// Once there's no more left than this besides the index, the drive is asked again.
    ask_at: u64,
    lost: Vec<(Vec<String>, u64)>,
    if_short: Option<(Vec<String>, Vec<Xattr>)>,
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
        let mut listed = 0;
        volume.index.walk(&mut |path, e| {
            let xattrs = match e {
                Entry::Dir(d) => &d.xattrs,
                Entry::File(f) => &f.xattrs,
            };
            listed += weight(path.last().unwrap_or(&""), xattrs);
        });
        Ok(Session { w, volume, block, next: None, changed, room: Room::Plenty, began: None, replaced: BTreeMap::new(), over: false, tight: false, listed, left: Some(0), spare: 0, ask_at: u64::MAX, lost: vec![], if_short: None })
    }

    pub fn volume(&self) -> &Volume {
        &self.volume
    }

    /// Gives the volume another name. The chip gets it now, and the list of files with the next save that has something else
    /// to save, too.
    pub fn rename(&mut self, name: &str) -> Result<()> {
        if !name::fits_xml(name) || name.chars().count() > name::LONGEST {
            return Err(Error::Refused("A tape's name can have up to 255 characters, and no control characters.".into()));
        }
        if self.volume.index.name != name {
            name_on_chip(self.w, name)?;
            self.volume.index.name = name.into();
        }
        Ok(())
    }

    /// Makes a folder, with those it's in. One that's already there is left as it is.
    pub fn add_dir(&mut self, path: &[&str], from: &Source) -> Result<()> {
        if !path.is_empty() && matches!(self.volume.index.find(path), Some(Entry::Dir(_))) {
            return Ok(());
        }
        let dir: &mut Dir = self.volume.index.dir_at(path, from.times)?;
        (dir.read_only, dir.xattrs) = (from.read_only, from.xattrs.clone());
        self.listed += weight(path.last().unwrap_or(&""), &from.xattrs);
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
        self.ask_for_room()?;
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
                if self.tight {
                    return Err(Error::Full);
                }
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
        self.listed += weight(&key, &xattrs);
        let file = File { id, length: bytes, times: from.times, read_only: from.read_only, xattrs, extents, ..File::default() };
        let dir = self.volume.index.dir_at(folders, from.times)?;
        let before = dir.entries.insert(key.clone(), Entry::File(file));
        (dir.times.modified, dir.times.changed) = (Time::now(), Time::now());
        if let Some(e) = before {
            // Only the oldest one matters: that's the one the last index has.
            self.replaced.entry(folders.iter().map(|n| name::tidy(n)).chain([key]).collect()).or_insert(e);
        }
        Ok(Added { id, bytes, sha256, room: self.room })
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
            self.began = self.began.or(self.next);
        }
        Ok(())
    }

    /// Writes the block being filled, full or not.
    fn flush(&mut self) -> Result<()> {
        if self.block.is_empty() {
            return Ok(());
        }
        if self.over {
            return Err(Error::Full);
        }
        match self.w.write(&self.block) {
            Ok(Room::NearEnd) => self.room = Room::NearEnd,
            Ok(Room::Plenty) => {}
            Err(e) => {
                self.over = is_end(&e);
                return Err(or_full(e));
            }
        }
        self.left = self.left.map(|n| n.saturating_sub(self.block.len() as u64));
        self.block.clear();
        self.next = self.next.map(|n| n + 1);
        self.ask_for_room()
    }

    /// Asks the drive how much room is left, and whether that's more than the index needs. On a tape with a lot of room,
    /// it's a long time until the next question: always when half of what there was is used up.
    fn ask_for_room(&mut self) -> Result<()> {
        let free = |s: &Self| s.left.map(|left| left.saturating_sub(s.listed + s.spare));
        if self.tight || free(self).is_none_or(|n| n > self.ask_at) {
            return Ok(());
        }
        let data = self.volume.partitions[1] as u16;
        let page = match self.w.drive().log(0x31) {
            Ok(p) => p,
            // About a block it had already taken.
            Err(e @ openlto_scsi::Error::Check { sense, .. }) if sense.deferred => {
                self.over = is_end(&e);
                return Err(or_full(e));
            }
            // It doesn't say. There's still its warning near the end.
            Err(openlto_scsi::Error::Check { .. } | openlto_scsi::Error::Status { .. } | openlto_scsi::Error::BadReply(_)) => {
                self.left = None;
                return Ok(());
            }
            Err(e) => return Err(e.into()),
        };
        let (Some(left), Some(all)) = (page.number(data + 1), page.number(data + 3)) else {
            self.left = None;
            return Ok(());
        };
        (self.left, self.spare) = (Some(left << 20), ((all << 20) / 100).min(SPARE));
        let free = free(self).unwrap_or_default();
        if free == 0 {
            (self.tight, self.room) = (true, Room::NearEnd);
        }
        self.ask_at = free / 2;
        Ok(())
    }

    /// Writes an index, so that everything added so far is safe on the tape even if the next moment the power fails.
    pub fn save(&mut self) -> Result<()> {
        if !self.changed {
            return Ok(());
        }
        if !self.block.is_empty() && !self.over {
            self.settle()?;
            match self.flush() {
                Err(Error::Full) if self.over => {}
                other => other?,
            }
        }
        let data = self.volume.partitions[1];
        if self.over {
            // Counting blocks says nothing now: the drive may have taken some that didn't fit anymore.
            let began = self.began.unwrap_or_default();
            let end = after_the_end(|| self.w.append_past(data, began))?;
            if end < began {
                return Err(Error::Drive(openlto_scsi::Error::BadReply("some of what was on the tape is gone")));
            }
            self.block.clear();
            self.give_up(end.min(self.next.unwrap_or(end)))?;
            self.next = Some(end);
        } else if let Some(expected) = self.next {
            // Every file's place was worked out by counting blocks. Check that against the drive before relying on it.
            let p = self.w.drive().position()?;
            if (p.partition, p.block) != (data as u32, expected) {
                return Err(Error::Drive(openlto_scsi::Error::BadReply("the tape isn't where it should be after writing")));
            }
        }
        let end = self.next.take();
        self.volume.index.generation += 1;
        (self.volume.index.updated, self.volume.index.creator, self.volume.index.version) = (Time::now(), crate::creator(), VERSION.into());
        match put_index(self.w, &mut self.volume, data, None) {
            Err(Error::Full) => self.make_way(data, end)?,
            other => other?,
        }
        (self.volume.state, self.changed) = (State::Behind, false);
        (self.began, self.over, self.ask_at) = (None, false, u64::MAX);
        self.replaced.clear();
        Ok(())
    }

    /// The index doesn't fit anymore, so it's written over the last files, as many as it takes. How much tape a block needs
    /// depends on how well the drive could compress it, so if it still doesn't fit, more of them go.
    fn make_way(&mut self, data: u8, end: Option<u64>) -> Result<()> {
        let (Some(began), Some(mut from)) = (self.began, end) else { return Err(Error::Full) };
        let mut blocks = 2 * (self.volume.index.to_xml()?.len().div_ceil(self.volume.label.block_size) as u64) + LAST_BLOCKS as u64;
        while from > began {
            from = from.saturating_sub(blocks).max(began);
            blocks *= 2;
            self.give_up(from)?;
            match put_index(self.w, &mut self.volume, data, Some(from)) {
                Err(Error::Full) => {}
                other => return other,
            }
        }
        Err(Error::Full)
    }

    /// Takes everything off the list that needs a block from here on. What a file replaced comes back.
    fn give_up(&mut self, from: u64) -> Result<()> {
        self.room = Room::NearEnd;
        let first = self.lost.len();
        drop_from(&mut self.volume.index.root, &mut vec![], self.volume.label.data_partition, from, self.volume.label.block_size as u64, &mut self.lost);
        for (path, _) in &self.lost[first..] {
            if let (Some(e), Some((name, folders))) = (self.replaced.remove(path), path.split_last()) {
                let folders: Vec<&str> = folders.iter().map(String::as_str).collect();
                self.volume.index.dir_at(&folders, Times::default())?.entries.insert(name.clone(), e);
            }
        }
        if let Some((path, xattrs)) = self.if_short.take_if(|_| !self.lost.is_empty()) {
            self.describe(&path.iter().map(String::as_str).collect::<Vec<_>>(), xattrs)?;
        }
        Ok(())
    }

    /// Files that were added and then had to make way for the index, or never reached the tape because it ended: their paths
    /// and lengths. They aren't on the tape. After a save, somebody has to ask for them, or [`Session::finish`] fails.
    pub fn take_lost(&mut self) -> Vec<(Vec<String>, u64)> {
        std::mem::take(&mut self.lost)
    }

    /// Gives a folder these extra attributes if the next save has to leave out files.
    pub fn if_short(&mut self, path: &[&str], xattrs: Vec<Xattr>) {
        self.if_short = Some((path.iter().map(|n| name::tidy(n)).collect(), xattrs));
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
            match put_index(self.w, &mut self.volume, index, None) {
                // Every session adds one here. The newest is safe on the data partition by now, so the old ones can go.
                Err(Error::Full) => put_index(self.w, &mut self.volume, index, Some(BEHIND_LABEL))?,
                other => other?,
            }
            self.volume.state = State::Clean;
        }
        if self.lost.is_empty() { Ok(self.volume) } else { Err(Error::Full) }
    }
}
