//! What goes back and forth between OpenLTO and its helper. Numbers are big-endian.
//!
//! Whoever connects says [`HELLO`] and gets it back. Then each question gets one answer:
//!
//! | Question | Answer, after a 0 |
//! |---|---|
//! | `L` | the drives, as lines with fields separated by tabs |
//! | `T` | the tapes that may be changed, as lines |
//! | `C` | the SAS cards and their temperatures in °C (the chip's, then the board's), as lines with tabs. Helpers from before 2026-12-23 don't know this one, and end the conversation |
//! | `O`, path | largest transfer, 0 if unknown |
//! | `X`, command (16 bytes, after its length), timeout in ms, 0/1/2 for none/in/out, length, data if out | status, sense, bytes moved, data if in |
//! | `Q` | nothing. The helper ends |
//!
//! Anything that went wrong is a 1, a kind, the system's error number and a text.

use crate::Guard;
use openlto_scsi::{opcode, Cards, Completion, Data, Error, Found, Result, Sense, Temperatures, Transport};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The last byte is the version of all this.
const HELLO: &[u8; 8] = b"OpenLTO\x01";
/// More than any drive takes at once.
const MOST_DATA: usize = 16 << 20;
pub(crate) const MOST_TEXT: usize = 64 * 1024;

/// The helper's side of getting at drives. The tests have virtual ones.
pub trait Drives {
    type Link: Transport;
    fn list(&self) -> Result<Vec<Found>>;
    fn open(&self, path: &str) -> Result<Self::Link>;
    /// How warm the SAS cards are.
    fn cards(&self) -> Result<Cards>;
}

/// Why a conversation ended.
#[derive(Debug, PartialEq)]
pub enum End {
    Left,
    Quit,
}

fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend((bytes.len() as u32).to_be_bytes());
    out.extend(bytes);
}

pub(crate) fn number(s: &mut impl Read) -> io::Result<u32> {
    let mut b = [0; 4];
    s.read_exact(&mut b)?;
    Ok(u32::from_be_bytes(b))
}

pub(crate) fn byte(s: &mut impl Read) -> io::Result<u8> {
    let mut b = [0];
    s.read_exact(&mut b)?;
    Ok(b[0])
}

fn take(s: &mut impl Read, most: usize) -> io::Result<Vec<u8>> {
    let len = number(s)? as usize;
    if len > most {
        return Err(io::Error::other("it's longer than anything OpenLTO sends"));
    }
    let mut b = vec![0; len];
    s.read_exact(&mut b)?;
    Ok(b)
}

pub(crate) fn failure(e: &Error) -> Vec<u8> {
    let (kind, system) = match e {
        Error::Disconnected => (1, 0),
        Error::TapeChanged => (2, 0),
        Error::NoRights => (4, 0),
        Error::InUse => (5, 0),
        Error::Winding => (6, 0),
        Error::Io(e) if e.raw_os_error().is_some() => (3, e.raw_os_error().unwrap_or(0)),
        _ => (0, 0),
    };
    let mut out = vec![1, kind];
    out.extend(system.to_be_bytes());
    put(&mut out, e.to_string().as_bytes());
    out
}

pub(crate) fn sense_bytes(s: Option<Sense>) -> [u8; 12] {
    let mut b = [0; 12];
    if let Some(s) = s {
        let flags = [true, s.filemark, s.end_of_medium, s.wrong_length, s.deferred, s.information.is_some()];
        b[0] = flags.iter().enumerate().map(|(i, f)| (*f as u8) << i).sum();
        (b[1], b[2], b[3]) = (s.key, s.asc, s.ascq);
        b[4..].copy_from_slice(&s.information.unwrap_or(0).to_be_bytes());
    }
    b
}

pub(crate) fn sense_from(b: [u8; 12]) -> Option<Sense> {
    let flag = |i: u8| b[0] >> i & 1 == 1;
    let n = i64::from_be_bytes([b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11]]);
    flag(0).then(|| Sense {
        filemark: flag(1),
        end_of_medium: flag(2),
        wrong_length: flag(3),
        deferred: flag(4),
        information: flag(5).then_some(n),
        ..Sense::new(b[1], b[2], b[3])
    })
}

/// What [`failure`] wrote, after its first byte.
pub(crate) fn failed(s: &mut impl Read) -> io::Result<Error> {
    let kind = byte(s)?;
    let system = number(s)? as i32;
    let text = String::from_utf8_lossy(&take(s, MOST_TEXT)?).into_owned();
    Ok(match kind {
        1 => Error::Disconnected,
        2 => Error::TapeChanged,
        4 => Error::NoRights,
        5 => Error::InUse,
        6 => Error::Winding,
        3 => Error::Io(io::Error::from_raw_os_error(system)),
        _ => Error::Unsupported(text),
    })
}

/// The helper's side of one conversation. `alone` is asked before a drive is opened: only one conversation at a time may
/// have it. What it gives back is kept until this one is over. `winding` is shared by all conversations, and says whether
/// the drive is winding the tape for one of them. That goes on when whoever asked for it is gone.
pub fn answer<S: Read + Write, D: Drives, A>(s: &mut S, drives: &D, allowed: &[String], winding: &AtomicBool, alone: impl Fn() -> Option<A>) -> io::Result<End> {
    let mut hello = [0; HELLO.len()];
    s.read_exact(&mut hello)?;
    s.write_all(HELLO)?;
    if hello != *HELLO {
        return Ok(End::Left);
    }
    // The right to use the drive, and the drive.
    let mut mine: (Option<A>, Option<Guard<D::Link>>) = (None, None);
    let end = loop {
        let question = match byte(s) {
            Ok(q) => q,
            Err(_) => break Ok(End::Left),
        };
        match one(s, question, drives, allowed, winding, &alone, &mut mine) {
            Ok(true) => {}
            Ok(false) => break Ok(End::Quit),
            Err(e) => break Err(e),
        }
    };
    if let Some(d) = &mut mine.1 {
        d.leave();
    }
    end
}

fn one<S: Read + Write, D: Drives, A>(
    s: &mut S,
    question: u8,
    drives: &D,
    allowed: &[String],
    winding: &AtomicBool,
    alone: &impl Fn() -> Option<A>,
    (held, drive): &mut (Option<A>, Option<Guard<D::Link>>),
) -> io::Result<bool> {
    let mut out = vec![0];
    match question {
        b'L' => match drives.list() {
            Ok(all) => {
                let lines: Vec<String> = all.iter().map(|d| format!("{}\t{}\t{}\t{}\t{}", d.path, d.vendor, d.product, d.revision, d.claimed as u8)).collect();
                put(&mut out, lines.join("\n").as_bytes());
            }
            Err(e) => out = failure(&e),
        },
        b'T' => put(&mut out, allowed.join("\n").as_bytes()),
        // It has nothing to do with who has the drive.
        b'C' => match drives.cards() {
            Ok(all) => {
                let text = |t: Option<i32>| t.map_or(String::new(), |t| t.to_string());
                let lines: Vec<String> = all.iter().map(|(name, t)| format!("{name}\t{}\t{}", text(t.chip), text(t.board))).collect();
                put(&mut out, lines.join("\n").as_bytes());
            }
            Err(e) => out = failure(&e),
        },
        b'O' => {
            let path = String::from_utf8_lossy(&take(s, MOST_TEXT)?).into_owned();
            if held.is_none() {
                *held = alone();
            }
            let opened = if held.is_some() { drives.open(&path) } else { Err(if winding.load(Ordering::Relaxed) { Error::Winding } else { Error::InUse }) };
            match opened {
                Ok(d) => {
                    out.extend((d.max_transfer().unwrap_or(0).min(u32::MAX as usize) as u32).to_be_bytes());
                    if let Some(mut before) = drive.replace(Guard::new(d, allowed.to_vec())) {
                        before.leave();
                    }
                }
                Err(e) => {
                    out = failure(&e);
                    // Somebody without a drive doesn't keep the others from it.
                    if drive.is_none() {
                        *held = None;
                    }
                }
            }
        }
        b'X' => {
            let mut cdb = [0; 17];
            s.read_exact(&mut cdb)?;
            let timeout = Duration::from_millis(number(s)? as u64);
            let way = byte(s)?;
            let mut b = if way == 2 { take(s, MOST_DATA)? } else { vec![0; (number(s)? as usize).min(MOST_DATA)] };
            let cdb = &cdb[1..1 + (cdb[0] as usize).clamp(1, 16)];
            let data = match way {
                0 => Data::None,
                1 => Data::In(&mut b),
                2 => Data::Out(&b),
                _ => return Err(io::Error::other("it sent something in a way that doesn't exist")),
            };
            let winds = matches!(cdb[0], opcode::REWIND | opcode::SPACE_6 | opcode::SPACE_16 | opcode::LOCATE_10 | opcode::LOCATE_16 | opcode::LOAD_UNLOAD);
            // Only whoever has the drive gets here with one, so nobody else's wind is forgotten.
            if winds && drive.is_some() {
                winding.store(true, Ordering::Relaxed);
            }
            let done = drive.as_mut().ok_or_else(|| Error::Unsupported("No drive was opened".into())).and_then(|d| d.execute(cdb, data, timeout));
            if winds && drive.is_some() {
                winding.store(false, Ordering::Relaxed);
            }
            match done {
                Ok(c) => {
                    out.push(c.status);
                    out.extend(sense_bytes(c.sense));
                    out.extend((c.transferred as u32).to_be_bytes());
                    if way == 1 {
                        out.extend(&b[..c.transferred.min(b.len())]);
                    }
                }
                Err(e) => out = failure(&e),
            }
        }
        b'Q' => {
            s.write_all(&out)?;
            return Ok(false);
        }
        _ => return Err(io::Error::other("it asked something that doesn't exist")),
    }
    s.write_all(&out)?;
    Ok(true)
}

/// OpenLTO's side.
pub struct Remote<S> {
    stream: S,
    max_transfer: Option<usize>,
}

/// The helper ending has the same effect as the drive going away.
fn gone(_: io::Error) -> Error {
    Error::Disconnected
}

impl<S: Read + Write> Remote<S> {
    pub fn new(mut stream: S) -> Result<Self> {
        let mut hello = [0; HELLO.len()];
        stream.write_all(HELLO).and_then(|()| stream.read_exact(&mut hello)).map_err(gone)?;
        if hello != *HELLO {
            return Err(Error::Unsupported("OpenLTO's drive helper is from another version. Close it and start it again".into()));
        }
        Ok(Remote { stream, max_transfer: None })
    }

    fn ask(&mut self, question: &[u8]) -> Result<()> {
        self.stream.write_all(question).map_err(gone)?;
        self.heard()
    }

    /// Reads the start of the answer: whether it worked.
    fn heard(&mut self) -> Result<()> {
        match byte(&mut self.stream).map_err(gone)? {
            0 => Ok(()),
            _ => Err(failed(&mut self.stream).map_err(gone)?),
        }
    }

    fn lines(&mut self, question: u8) -> Result<Vec<String>> {
        self.ask(&[question])?;
        let text = take(&mut self.stream, MOST_TEXT).map_err(gone)?;
        Ok(String::from_utf8_lossy(&text).lines().map(String::from).collect())
    }

    pub fn list(&mut self) -> Result<Vec<Found>> {
        let found = self.lines(b'L')?;
        Ok(found
            .iter()
            .filter_map(|l| match l.split('\t').collect::<Vec<_>>()[..] {
                [path, vendor, product, revision, claimed] => {
                    Some(Found { path: path.into(), vendor: vendor.into(), product: product.into(), revision: revision.into(), claimed: claimed == "1" })
                }
                _ => None,
            })
            .collect())
    }

    pub fn allowed(&mut self) -> Result<Vec<String>> {
        self.lines(b'T')
    }

    pub fn cards(&mut self) -> Result<Cards> {
        let lines = self.lines(b'C').map_err(|e| match e {
            Error::Disconnected => Error::Unsupported("OpenLTO's drive helper is from an older version, which can't ask the SAS card. Close it and start it again".into()),
            e => e,
        })?;
        Ok(lines
            .iter()
            .filter_map(|l| match l.split('\t').collect::<Vec<_>>()[..] {
                [name, chip, board] => Some((name.into(), Temperatures { chip: chip.parse().ok(), board: board.parse().ok() })),
                _ => None,
            })
            .collect())
    }

    pub fn open(&mut self, path: &str) -> Result<()> {
        let mut q = vec![b'O'];
        put(&mut q, path.as_bytes());
        self.ask(&q)?;
        self.max_transfer = Some(number(&mut self.stream).map_err(gone)? as usize).filter(|n| *n > 0);
        Ok(())
    }

    pub fn quit(&mut self) -> Result<()> {
        self.ask(b"Q")
    }
}

impl<S: Read + Write> Transport for Remote<S> {
    fn max_transfer(&self) -> Option<usize> {
        self.max_transfer
    }

    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        let len = match &data {
            Data::None => 0,
            Data::In(b) => b.len(),
            Data::Out(b) => b.len(),
        };
        if cdb.is_empty() || cdb.len() > 16 || len > MOST_DATA {
            return Err(Error::Unsupported("This command can't go through OpenLTO's drive helper".into()));
        }
        let mut q = vec![b'X', cdb.len() as u8];
        q.extend(cdb);
        q.resize(2 + 16, 0);
        q.extend((timeout.as_millis().min(u32::MAX as u128) as u32).to_be_bytes());
        q.push(match &data {
            Data::None => 0,
            Data::In(_) => 1,
            Data::Out(_) => 2,
        });
        q.extend((len as u32).to_be_bytes());
        self.stream.write_all(&q).map_err(gone)?;
        if let Data::Out(b) = &data {
            self.stream.write_all(b).map_err(gone)?;
        }
        self.heard()?;
        let s = &mut self.stream;
        let status = byte(s).map_err(gone)?;
        let mut sense = [0; 12];
        s.read_exact(&mut sense).map_err(gone)?;
        let transferred = number(s).map_err(gone)? as usize;
        if let Data::In(b) = data {
            let part = b.get_mut(..transferred).ok_or(Error::BadReply("more than was asked for"))?;
            s.read_exact(part).map_err(gone)?;
        }
        Ok(Completion { status, transferred, sense: sense_from(sense) })
    }
}
