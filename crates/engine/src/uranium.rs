//! Reads tapes that Uranium Backup wrote. Nobody has published its format, so this is what tapes of version 9.8.3 from 2024
//! look like. Every number has its lowest byte first.
//!
//! The tape has one partition and blocks of one size, usually 32 KB. It starts with a list of all files:
//!
//! - `DD CC BB 7A 00 00`, then what may be the number of the tape, 1.
//! - A text in 256 bytes, the first of which is its length: `|{GUID}|date|job|version|kind|N|N|block size|320`. The date is
//!   in days since 1899-12-30 by the clock on the wall, with `«ds»` in place of the decimal point.
//! - The number of files, in 4 bytes, and for each file a record of 731 bytes: the path in UTF-16 (640 bytes), its size
//!   (8), 4 bytes that are always 0, its Windows attributes (4), its date (8, a floating-point number, counted like the one
//!   above), and nothing in the rest. The date is by the clock of the day of the backup: after a backup in summer, the
//!   winter dates are an hour later than the clock said back then.
//!
//! The files follow in the same order, the first one right behind the list. A file is a row of pieces of 32 KB, each after
//! a header of 10 bytes with its length before and after compression, and ends with an empty piece. The rest of its last
//! block is filled up, and a filemark follows. So the sizes are enough to work out where each file is.

use crate::backup::{ORIGIN, RESULT, TOP};
use crate::paths;
use openlto_drive::tape::Found;
use openlto_drive::{Drive, State};
use openlto_ltfs::index::Times;
use openlto_ltfs::volume::PIECE_HEADER;
use openlto_ltfs::{name, Dir, Entry, Error, File, Index, Result, Time, Volume, Xattr};
use openlto_scsi::Transport;

const START: [u8; 6] = [0xDD, 0xCC, 0xBB, 0x7A, 0, 0];
const HEAD: usize = 267;
const RECORD: usize = 731;
const PATH: usize = 640;
const PIECE: u64 = 32 * 1024;
/// Uranium has no limit that's known. This is far more than fits in a list on one tape in practice.
const MOST_FILES: usize = 20_000_000;

/// Opens an LTFS tape, or one from another program that OpenLTO can read. Changes nothing.
pub fn open_any<T: Transport>(drive: &mut Drive<T>) -> Result<Volume> {
    match drive.state()? {
        State::Ready => {}
        State::Empty => return Err(Error::Refused("There's no tape in the drive.".into())),
        _ => return Err(Error::Refused("The tape isn't ready.".into())),
    }
    match open(drive)? {
        Some(v) => Ok(v),
        None => Volume::open(drive),
    }
}

/// What the text at the start says.
struct Head {
    guid: String,
    made: Time,
    /// How far the clock on the wall was from UTC that day, in seconds.
    ahead: i64,
    job: String,
    version: String,
    block: usize,
    files: usize,
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap_or_default())
}

/// From days since 1899-12-30 to seconds since 1970, still by the clock on the wall.
fn seconds(days: f64) -> Option<i64> {
    (days.is_finite() && days > 0.0 && days < 2_958_466.0).then(|| ((days - 25_569.0) * 86_400.0).round() as i64)
}

impl Head {
    fn parse(b: &[u8]) -> Option<Head> {
        if b.len() < HEAD || !b.starts_with(&START) {
            return None;
        }
        // One byte is one letter in it, and only the job's name can have anything but plain ones.
        let text: String = b[8..8 + b[7] as usize].iter().map(|&c| c as char).collect();
        let mut parts = text.split('|').skip(1);
        let guid = parts.next()?.trim_matches(['{', '}']).to_lowercase();
        let wall = seconds(parts.next()?.replace("\u{ab}ds\u{bb}", ".").replace(',', ".").parse().ok()?)?;
        let made = crate::now::from_local(wall);
        // The name could have a | in it, so what's after it is counted from the end.
        let rest: Vec<&str> = parts.collect();
        let n = rest.len().checked_sub(6)?;
        let block = rest[n + 4].parse().ok().filter(|b| (512..=8 << 20).contains(b))?;
        let head = Head { guid, made, ahead: wall - made.seconds, job: rest[..n].join("|"), version: rest[n].into(), block, files: u32_at(b, 263) as usize };
        (head.guid.len() == 36 && head.files <= MOST_FILES).then_some(head)
    }
}

/// Nothing if Uranium didn't write this tape.
fn open<T: Transport>(drive: &mut Drive<T>) -> Result<Option<Volume>> {
    let mut buffer = vec![0u8; drive.max_transfer().unwrap_or(1 << 20).min(8 << 20)];
    drive.locate(0, 0)?;
    let Ok(Found::Block(n)) = drive.read(&mut buffer) else { return Ok(None) };
    let Some(head) = Head::parse(&buffer[..n]) else { return Ok(None) };
    let bad = |what: &str| Err(Error::Damaged(format!("the list of files from Uranium Backup is damaged: {what}")));
    if n != head.block {
        return bad("its blocks have another size than it says");
    }
    let whole = HEAD + head.files * RECORD;
    // It says how many files there are, and that could be wrong. So this grows with what's really there.
    let mut list = Vec::with_capacity(whole.min(64 << 20));
    list.extend_from_slice(&buffer[..n]);
    while list.len() < whole {
        match drive.read(&mut buffer)? {
            Found::Block(n) if n == head.block => list.extend_from_slice(&buffer[..n]),
            _ => return bad("it ends early"),
        }
    }

    let mut index = Index::new(&head.guid, &head.job);
    (index.updated, index.creator) = (head.made, format!("Uranium Backup {}", head.version));
    let [y, mo, d, h, mi, s] = crate::now::local(head.made);
    // Where OpenLTO keeps its own backups, so that it shows up as one.
    let run = format!("{y:04}-{mo:02}-{d:02} {h:02}.{mi:02}.{s:02}, full");
    let there = Times::all(head.made);
    let block = head.block as u64;
    // Where the next file starts: its block, how far into it, and the filemarks before it.
    let (mut at, mut skip, mut marks) = (whole as u64 / block, whole as u64 % block, 0u64);
    let mut everything = Dir::new(0, there);
    everything.xattrs.push(Xattr { key: RESULT.into(), value: b"complete".to_vec() });
    for record in list[HEAD..whole].as_chunks::<RECORD>().0 {
        let letters: Vec<u16> = record[..PATH].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).take_while(|&c| c != 0).collect();
        let path = String::from_utf16_lossy(&letters);
        let size = u64::from_le_bytes(record[640..648].try_into().unwrap_or_default());
        let days = f64::from_le_bytes(record[656..664].try_into().unwrap_or_default());
        if size > 1 << 50 {
            return bad("a file has an impossible size");
        }
        let mut file = File::in_pieces(size, Times::all(seconds(days).map_or(head.made, |s| Time { seconds: s - head.ahead, nanos: 0 })), at, skip, marks);
        file.read_only = u32_at(record, 652) & 1 != 0;
        // One header for each piece, and one for the empty piece at the end.
        let length = skip + size + (size.div_ceil(PIECE) + 1) * PIECE_HEADER as u64;
        (at, skip, marks) = (at + length.div_ceil(block) + 1, 0, marks + 1);
        let Some((origin, top, names)) = split(&path) else { return bad("a file has no path") };
        let Some((last, folders)) = names.split_last() else { return bad("a file has no name") };
        let mut dir = folder(&mut everything, &harmless(&top), there);
        if dir.xattrs.is_empty() {
            dir.xattrs.push(Xattr { key: ORIGIN.into(), value: origin.into_bytes() });
        }
        for f in folders {
            dir = folder(dir, &harmless(f), there);
        }
        dir.entries.insert(name::tidy(&harmless(last)), Entry::File(file));
    }
    let job = if head.job.trim().is_empty() { "Uranium".into() } else { paths::windows_name(&head.job) };
    *folder(folder(folder(&mut index.root, TOP, there), &job, there), &run, there) = everything;
    Ok(Some(Volume::from_pieces(index, head.block)))
}

/// Windows has no names such as `..` or `a/b`, so Uranium didn't write them. On Linux, they'd lead out of the folder somebody
/// restores to.
fn harmless(name: &str) -> String {
    if matches!(name, "." | "..") || name.contains(['/', '\0']) { paths::windows_name(name) } else { name.into() }
}

/// Uranium doesn't list folders, so they have the date of the backup.
fn folder<'a>(dir: &'a mut Dir, name: &str, times: Times) -> &'a mut Dir {
    let place = dir.entries.entry(name::tidy(name)).or_insert_with(|| Entry::Dir(Dir::new(0, times)));
    if matches!(place, Entry::File(_)) {
        // A file and a folder can't have the same name on Windows, so this doesn't happen on a tape that's whole.
        *place = Entry::Dir(Dir::new(0, times));
    }
    match place {
        Entry::Dir(d) => d,
        Entry::File(_) => unreachable!("it was just made a folder"),
    }
}

/// Splits a Windows path into where it's from, what that's called on OpenLTO's tapes, and the names below that.
fn split(path: &str) -> Option<(String, String, Vec<&str>)> {
    // The long way to write one.
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        return share(rest);
    }
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    if let Some(rest) = path.strip_prefix(r"\\") {
        return share(rest);
    }
    let (drive, rest) = path.split_once(':')?;
    let letter = drive.chars().next().filter(|c| drive.len() == 1 && c.is_ascii_alphabetic())?.to_ascii_uppercase();
    Some((format!(r"{letter}:\"), letter.to_string(), rest.split('\\').filter(|p| !p.is_empty()).collect()))
}

fn share(path: &str) -> Option<(String, String, Vec<&str>)> {
    let mut parts = path.split('\\').filter(|p| !p.is_empty());
    let (server, share) = (parts.next()?, parts.next()?);
    Some((format!(r"\\{server}\{share}\"), format!("{share} on {server}"), parts.collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_files_were() {
        let parts = |p: &str| split(p).map(|(origin, top, names)| (origin, top, names.join("/")));
        let all = |a: &str, b: &str, c: &str| Some((a.to_string(), b.to_string(), c.to_string()));
        assert_eq!(parts(r"d:\Mail\a.pst"), all(r"D:\", "D", "Mail/a.pst"));
        assert_eq!(parts(r"\\?\D:\Mail\a.pst"), all(r"D:\", "D", "Mail/a.pst"));
        assert_eq!(parts(r"\\nas\media\a"), all(r"\\nas\media\", "media on nas", "a"));
        assert_eq!(parts(r"\\?\UNC\nas\media\a"), all(r"\\nas\media\", "media on nas", "a"));
        assert_eq!((parts("a.txt"), parts(r"\\nas")), (None, None));
    }
}
