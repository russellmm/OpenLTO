//! Moving, reading and writing the tape.
//!
//! Reading and positioning are on [`Drive`]. Anything that changes a tape is on [`Writer`], and the only way to get one is
//! [`Writer::begin`], which checks that the drive is fit and that this is the tape the caller means.
//!
//! Writing on tape destroys everything after that point, and this LTO-6 drive can't be told to refuse it. So a `Writer`
//! only writes after [`Writer::append_to`], which goes to the end of the data, or [`Writer::overwrite_from`], which says
//! out loud that what follows is to be lost. Reading or moving in between takes that permission away.

use crate::cleaning::why_not_write;
use crate::{status, Attribute, Drive, Report};
use openlto_scsi::{key, opcode::*, status as scsi, Data, Error, Result, Sense, Transport};
use std::time::Duration;

/// How long the drive may take, from its worst cases: retries, a full rewind, a slow format.
mod wait {
    use std::time::Duration;
    pub const READ: Duration = Duration::from_secs(40 * 60);
    pub const WRITE: Duration = Duration::from_secs(30 * 60);
    pub const MOVE: Duration = Duration::from_secs(50 * 60);
    pub const LOAD: Duration = Duration::from_secs(15 * 60);
    pub const FORMAT: Duration = Duration::from_secs(135 * 60);
    pub const SETTING: Duration = Duration::from_secs(60);
}

/// Good for general use, and what LTFS recommends.
pub const BLOCK_SIZE: usize = 512 * 1024;
/// For tapes that are also used where larger blocks don't get through, such as in Linux behind Thunderbolt.
pub const SMALL_BLOCK_SIZE: usize = 256 * 1024;

/// What to say if blocks of this size don't get to the drive.
pub fn too_large(block: usize) -> String {
    let how = if cfg!(target_os = "linux") { ". Turn on \"Allow 512 KB blocks on Linux\" in OpenLTO's settings, or add --large-blocks on the command line" } else { "" };
    format!("The connection to the tape drive can't move blocks of {} KB{how}", block / 1024)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// A block of this many bytes.
    Block(usize),
    Filemark,
    EndOfData,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Room {
    Plenty,
    /// The write worked, but the partition is almost full. Finish up.
    NearEnd,
}

impl<T: Transport> Drive<T> {
    /// Sends a command that depends on the tape staying put. Unlike a plain question, it isn't repeated when the drive
    /// reports a new tape or a reset: whatever the caller believed about the position is wrong by then.
    fn act(&mut self, cdb: &[u8], mut data: Data<'_>, timeout: Duration) -> Result<(usize, Option<Sense>)> {
        // Only writing leaves the tape at a place that's known to be right for more writing.
        let stays = matches!(cdb[0], WRITE_6 | WRITE_FILEMARKS_6 | WRITE_ATTRIBUTE | PREVENT_ALLOW_REMOVAL);
        self.may_write_here &= stays;
        self.at_end &= stays;
        for _ in 0..4 {
            let again = match &mut data {
                Data::None => Data::None,
                Data::In(b) => Data::In(b),
                Data::Out(b) => Data::Out(b),
            };
            let done = self.link.execute(cdb, again, timeout)?;
            match (done.status, done.sense) {
                (scsi::GOOD, _) => return Ok((done.transferred, None)),
                (scsi::CHECK_CONDITION, Some(s)) if s.key == key::UNIT_ATTENTION => {
                    if matches!(s.asc, 0x28 | 0x29) {
                        self.changed = true;
                        return Err(Error::TapeChanged);
                    }
                    // Other news, such as changed settings. The command wasn't carried out, so it's safe to send again.
                }
                (scsi::CHECK_CONDITION, Some(s)) => return Ok((done.transferred, Some(s))),
                (status, _) => return Err(Error::Status { opcode: cdb[0], status }),
            }
        }
        Err(Error::BadReply("it kept reporting that something had changed"))
    }

    /// Like `act`, for commands that either work or don't.
    pub(crate) fn must(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<usize> {
        match self.act(cdb, data, timeout)? {
            (n, None) => Ok(n),
            (n, Some(s)) if s.key == key::RECOVERED_ERROR && !s.deferred => Ok(n),
            (_, Some(sense)) => Err(Error::Check { opcode: cdb[0], sense }),
        }
    }

    /// Winds to the start of the first partition. Works even if the tape's format is damaged.
    pub fn load(&mut self) -> Result<()> {
        self.must(&[LOAD_UNLOAD, 0, 0, 0, 1, 0], Data::None, wait::LOAD).map(drop)
    }

    pub fn eject(&mut self) -> Result<()> {
        self.must(&[LOAD_UNLOAD, 0, 0, 0, 0, 0], Data::None, wait::LOAD).map(drop)
    }

    pub fn rewind(&mut self) -> Result<()> {
        self.must(&[REWIND, 0, 0, 0, 0, 0], Data::None, wait::MOVE).map(drop)
    }

    pub fn locate(&mut self, partition: u8, block: u64) -> Result<()> {
        let mut cdb = [0u8; 16];
        // Bit 1 allows changing partitions.
        (cdb[0], cdb[1], cdb[3]) = (LOCATE_16, 0x02, partition);
        cdb[4..12].copy_from_slice(&block.to_be_bytes());
        self.must(&cdb, Data::None, wait::MOVE).map(drop)
    }

    /// Goes past the last thing written in this partition.
    pub fn to_end_of_data(&mut self) -> Result<()> {
        self.must(&[SPACE_6, 3, 0, 0, 0, 0], Data::None, wait::MOVE).map(drop)
    }

    /// Goes past `count` filemarks, or back over them if negative.
    pub fn space_filemarks(&mut self, count: i64) -> Result<()> {
        let mut cdb = [0u8; 16];
        (cdb[0], cdb[1]) = (SPACE_16, 1);
        cdb[4..12].copy_from_slice(&count.to_be_bytes());
        self.must(&cdb, Data::None, wait::MOVE).map(drop)
    }

    /// Reads whatever comes next. `buffer` has to be at least as large as the block.
    pub fn read(&mut self, buffer: &mut [u8]) -> Result<Found> {
        let asked = buffer.len();
        if asked == 0 || asked > 0xFF_FFFF {
            return Err(Error::Unsupported(format!("{asked} bytes isn't a possible block size")));
        }
        let n = (asked as u32).to_be_bytes();
        let cdb = [READ_6, 0, n[1], n[2], n[3], 0];
        let (moved, sense) = self.act(&cdb, Data::In(buffer), wait::READ)?;
        let Some(s) = sense else {
            return if moved == asked { Ok(Found::Block(moved)) } else { Err(Error::BadReply("a block came back short")) };
        };
        let failed = Err(Error::Check { opcode: READ_6, sense: s });
        match s.key {
            _ if s.deferred => failed,
            key::NO_SENSE | key::RECOVERED_ERROR if s.filemark => Ok(Found::Filemark),
            key::NO_SENSE | key::RECOVERED_ERROR if s.wrong_length => match s.information {
                Some(short) if short > 0 && short < asked as i64 => {
                    let len = asked - short as usize;
                    if moved < len {
                        return Err(Error::BadReply("a block came back short"));
                    }
                    Ok(Found::Block(len))
                }
                _ => Err(Error::BadReply("a block on the tape is larger than expected")),
            },
            key::RECOVERED_ERROR if moved == asked => Ok(Found::Block(moved)),
            key::BLANK_CHECK => Ok(Found::EndOfData),
            _ => failed,
        }
    }

    /// A mode page as the drive has it now, or which of its bits may be changed.
    fn mode_page(&mut self, page: u8, subpage: u8, changeable: bool) -> Result<Vec<u8>> {
        let b = self.ask_for(&[MODE_SENSE_10, 0, (changeable as u8) << 6 | page, subpage, 0, 0, 0, 0, 0xFF, 0], 0xFF)?;
        let start = 8 + b.get(6..8).map_or(0, |n| u16::from_be_bytes([n[0], n[1]]) as usize);
        let body = b.get(start..).filter(|p| p.first().is_some_and(|c| c & 0x3F == page)).ok_or(Error::BadReply("the settings are missing"))?;
        let len = if body[0] & 0x40 != 0 { 4 + body.get(2..4).map_or(0, |n| u16::from_be_bytes([n[0], n[1]]) as usize) } else { 2 + *body.get(1).unwrap_or(&0) as usize };
        body.get(..len).map(<[u8]>::to_vec).ok_or(Error::BadReply("the settings are incomplete"))
    }

    /// Whether the drive itself can be told to refuse overwriting. Not every LTO-6 drive can.
    pub fn can_protect_data(&mut self) -> Result<bool> {
        match self.mode_page(0x10, 1, true) {
            Ok(p) => Ok(p.get(5).is_some_and(|b| b & 0xF0 != 0)),
            Err(Error::Check { .. } | Error::BadReply(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }
}

/// The right to change one particular tape.
pub struct Writer<'a, T: Transport> {
    drive: &'a mut Drive<T>,
    serial: String,
}

impl<'a, T: Transport> Writer<'a, T> {
    /// Checks everything that has to be true before writing. `serial` is the cartridge the caller decided on, so a tape
    /// swapped in the meantime is refused.
    pub fn begin(drive: &'a mut Drive<T>, serial: &str) -> Result<(Writer<'a, T>, Report)> {
        let report = status(drive)?;
        if let Some(why) = why_not_write(&report) {
            return Err(Error::Unsupported(why));
        }
        let found = report.cartridge.as_ref().map(|c| c.serial.as_str()).unwrap_or_default();
        if serial.is_empty() || found != serial {
            return Err(Error::Unsupported(format!("This is tape {found}, not {serial}. Nothing was changed on it.")));
        }
        drive.changed = false;
        Ok((Writer { drive, serial: serial.into() }, report))
    }

    /// Reading and positioning.
    pub fn drive(&mut self) -> &mut Drive<T> {
        self.drive
    }

    /// Asks the cartridge itself, once more, which one it is.
    fn confirm(&mut self) -> Result<()> {
        let now = self.drive.attributes(0)?.iter().find(|a| a.id == 0x0401).map(|a| a.text()).unwrap_or_default();
        if self.drive.changed || now != self.serial {
            return Err(Error::TapeChanged);
        }
        Ok(())
    }

    /// Stops the eject button from working, or lets it work again.
    pub fn lock(&mut self, locked: bool) -> Result<()> {
        self.drive.must(&[PREVENT_ALLOW_REMOVAL, 0, 0, 0, locked as u8, 0], Data::None, wait::SETTING).map(drop)
    }

    /// A question asked in between may have been the first to hear about a new tape, and nothing meant for the old one may
    /// be done to it.
    fn same_tape(&self) -> Result<()> {
        if self.drive.changed { Err(Error::TapeChanged) } else { Ok(()) }
    }

    fn written(&mut self, cdb: &[u8], data: Data<'_>) -> Result<Room> {
        self.same_tape()?;
        if !self.drive.may_write_here {
            return Err(Error::Unsupported("OpenLTO stopped itself from writing over data on the tape. This is a bug in OpenLTO".into()));
        }
        let len = if let Data::Out(b) = &data { b.len() } else { 0 };
        // If it fails, nobody knows where the tape is, so more writing takes going there again.
        (self.drive.may_write_here, self.drive.at_end) = (false, false);
        let done = self.drive.act(cdb, data, wait::WRITE);
        let room = match done? {
            (moved, None) if moved == len => Room::Plenty,
            // A deferred error is about data the drive had already accepted, so it's never harmless.
            (_, Some(s)) if !s.deferred && s.key == key::NO_SENSE && s.end_of_medium => Room::NearEnd,
            (moved, Some(s)) if !s.deferred && s.key == key::RECOVERED_ERROR && moved == len => if s.end_of_medium { Room::NearEnd } else { Room::Plenty },
            (_, Some(sense)) if sense.deferred || sense.key != key::RECOVERED_ERROR => return Err(Error::Check { opcode: cdb[0], sense }),
            _ => return Err(Error::BadReply("it didn't take all of a block")),
        };
        // Whatever was behind this is gone.
        (self.drive.may_write_here, self.drive.at_end) = (true, true);
        Ok(room)
    }

    /// Goes to the end of what's on this partition, to add to it.
    pub fn append_to(&mut self, partition: u8) -> Result<u64> {
        self.append_past(partition, 0)
    }

    /// Like `append_to`, for when a block near the end is known. Coming from the other partition, going straight there
    /// takes 17 seconds instead of the 28 by way of the start (measured on 2026-12-23).
    pub fn append_past(&mut self, partition: u8, known: u64) -> Result<u64> {
        let here = self.drive.position().ok().filter(|p| p.partition == partition as u32);
        if let Some(p) = here.filter(|_| self.drive.at_end && self.drive.may_write_here && !self.drive.changed) {
            // Asking the drive to go where it is already makes it stop, for some 6 seconds.
            return Ok(p.block);
        }
        if here.is_none() {
            match self.drive.locate(partition, known) {
                Err(Error::Check { .. }) if known > 0 => self.drive.locate(partition, 0)?,
                other => other?,
            }
        }
        self.drive.to_end_of_data()?;
        let p = self.drive.position()?;
        if p.partition != partition as u32 {
            return Err(Error::BadReply("it went to the wrong partition"));
        }
        self.same_tape()?;
        (self.drive.may_write_here, self.drive.at_end) = (true, true);
        Ok(p.block)
    }

    /// Goes to a block that is to be written over. **Everything from there to the end of the partition is lost** with the
    /// next write.
    pub fn overwrite_from(&mut self, partition: u8, block: u64) -> Result<()> {
        self.drive.locate(partition, block)?;
        let p = self.drive.position()?;
        if (p.partition, p.block) != (partition as u32, block) {
            return Err(Error::BadReply("it went to the wrong place"));
        }
        self.same_tape()?;
        self.drive.may_write_here = true;
        Ok(())
    }

    /// Writes one block after the last one.
    pub fn write(&mut self, block: &[u8]) -> Result<Room> {
        if block.is_empty() || block.len() > 0xFF_FFFF {
            return Err(Error::Unsupported(format!("{} bytes isn't a possible block size", block.len())));
        }
        let n = (block.len() as u32).to_be_bytes();
        self.written(&[WRITE_6, 0, n[1], n[2], n[3], 0], Data::Out(block))
    }

    /// Writes filemarks and waits until everything before them is on tape. Zero filemarks only waits.
    pub fn filemarks(&mut self, count: u8) -> Result<Room> {
        self.written(&[WRITE_FILEMARKS_6, 0, 0, 0, count, 0], Data::None)
    }

    /// Writes one filemark without waiting for the tape. Whether it and everything before it got there only shows with the
    /// next [`Writer::filemarks`]. Each wait stops the tape, which takes about 4 seconds.
    pub fn filemark_soon(&mut self) -> Result<Room> {
        self.written(&[WRITE_FILEMARKS_6, 1, 0, 0, 1, 0], Data::None)
    }

    /// Sends back a mode page, with blocks of any size allowed.
    fn set_mode_page(&mut self, mut page: Vec<u8>) -> Result<()> {
        self.same_tape()?;
        // The top bit is only for the drive's answers.
        page[0] &= 0x7F;
        // Header: buffered writing on, then an 8-byte block descriptor asking for the tape's own density.
        let mut list = vec![0, 0, 0, 0x10, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0];
        list.extend(page);
        let len = (list.len() as u16).to_be_bytes();
        self.drive.must(&[MODE_SELECT_10, 0x10, 0, 0, 0, 0, 0, len[0], len[1], 0], Data::Out(&list), wait::SETTING).map(drop)
    }

    /// **Erases the whole tape** and splits it the way LTFS needs: a small partition for the index, the rest for data.
    pub fn format_for_ltfs(&mut self) -> Result<()> {
        self.drive.load()?;
        let mut page = self.drive.mode_page(0x11, 0, false)?;
        page.resize(12, 0);
        page[1] = 10;
        page[3] = 1;
        // Sizes chosen here, in units of 10^9 bytes. The drive rounds the first up to its smallest partition.
        page[4] = 0x3C;
        page[6] = 9;
        page[8..12].copy_from_slice(&[0, 1, 0xFF, 0xFF]);
        self.set_mode_page(page)?;
        // The last moment to find out it's the wrong tape.
        self.confirm()?;
        // Code 2 erases first. Code 1 only divides the tape, and the real drive answers "good" and leaves every byte in
        // place when it's already divided this way.
        self.drive.must(&[FORMAT_MEDIUM, 0, 2, 0, 0, 0], Data::None, wait::FORMAT).map(drop)
    }

    /// Makes the drive refuse to overwrite anything until the tape is ejected. Winds to the start of the tape.
    pub fn protect_data(&mut self) -> Result<()> {
        self.drive.load()?;
        let mut page = self.drive.mode_page(0x10, 1, false)?;
        let mode = page.get_mut(5).ok_or(Error::BadReply("the settings are incomplete"))?;
        *mode = *mode & 0x0F | 0x10;
        self.set_mode_page(page)?;
        let now = self.drive.mode_page(0x10, 1, false)?;
        if now.get(5).is_none_or(|b| b >> 4 != 1) {
            return Err(Error::BadReply("it didn't turn on overwrite protection"));
        }
        Ok(())
    }

    /// Changes entries on the cartridge's memory chip. An empty value removes the entry.
    pub fn set_chip(&mut self, partition: u8, entries: &[Attribute]) -> Result<()> {
        self.same_tape()?;
        let mut entries: Vec<_> = entries.iter().collect();
        // The drive wants them in order.
        entries.sort_by_key(|a| a.id);
        let mut list = vec![0u8; 4];
        for a in entries {
            list.extend(a.id.to_be_bytes());
            list.push(a.format);
            list.extend((a.value.len() as u16).to_be_bytes());
            list.extend(&a.value);
        }
        let len = (list.len() - 4) as u32;
        list[..4].copy_from_slice(&len.to_be_bytes());
        let mut cdb = [0u8; 16];
        (cdb[0], cdb[7]) = (WRITE_ATTRIBUTE, partition);
        cdb[10..14].copy_from_slice(&(list.len() as u32).to_be_bytes());
        self.drive.must(&cdb, Data::Out(&list), wait::SETTING).map(drop)
    }
}

impl Attribute {
    /// Plain text, padded with spaces to the size the standard gives this entry.
    pub fn ascii(id: u16, value: &str, size: usize) -> Attribute {
        Attribute { id, format: 1, value: format!("{value:size$.size$}").into_bytes() }
    }
}
