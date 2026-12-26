//! Linux: tapes with blocks that are larger than the system moves at once, as it does behind a Thunderbolt port.
//!
//! [`CardChannel`] can move them, but only as root. So for as long as a drive is open, and only once a large block comes up,
//! OpenLTO starts itself a second time through `pkexec`, with [`COMMAND`]. That copy opens nothing but the tape drive, and
//! passes on nothing but blocks: reading and writing one, and reading the drive's memory to test the cable. That's no more than
//! whoever is signed in may do with the drive anyway. It ends when the drive is closed, or OpenLTO is.
//!
//! Everything else goes to the drive the usual way. Both ways are the same connection to the drive, and there's only one command
//! at a time, so the tape is where each of them expects it.
//!
//! OpenLTO asks with the command (10 bytes, after its length), the time limit in ms, 1/2 for in/out, the length, and the data if
//! it's out. The answer is a 0, the status, the sense, the bytes moved and the data if it's in; or a 1 and what `wire` says about
//! an error.

use crate::wire::{byte, failed, failure, number, sense_bytes, sense_from};
use openlto_scsi::{opcode, CardChannel, Completion, Data, Device, Error, Result, Transport};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// What the second copy is started with, before the drive's address.
pub const COMMAND: &str = "large-blocks";
const HELLO: &[u8; 8] = b"Blocks \x01";
/// If the usual way moves this much, nothing else is needed.
const ENOUGH: usize = openlto_drive::tape::BLOCK_SIZE;

static ALLOWED: AtomicBool = AtomicBool::new(false);

/// Whether large blocks may be used from now on. Off until somebody turns it on.
pub fn allow_large_blocks(on: bool) {
    ALLOWED.store(on, Ordering::Relaxed);
}

/// Something that moves blocks. The tests have a virtual one.
trait Blocks {
    fn pass(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion>;
}

impl Blocks for CardChannel {
    fn pass(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        self.execute(cdb, data, timeout)
    }
}

/// Whether this command is one of the few that go this way, and moves exactly `len` bytes.
fn is_block(cdb: &[u8], out: bool, len: usize) -> bool {
    let size = |b: &[u8]| (b[0] as usize) << 16 | (b[1] as usize) << 8 | b[2] as usize;
    len > 0
        && len <= CardChannel::MOST
        && match (cdb, out) {
            // One block of a size that isn't fixed. Bit 1 only says not to complain about shorter ones.
            ([opcode::READ_6, how, a, b, c, 0], false) => how & !2 == 0 && size(&[*a, *b, *c]) == len,
            ([opcode::WRITE_6, 0, a, b, c, 0], true) => size(&[*a, *b, *c]) == len,
            ([opcode::READ_BUFFER, 2, 0, 0, 0, 0, a, b, c, 0], false) => size(&[*a, *b, *c]) == len,
            _ => false,
        }
}

/// The second copy's side, until OpenLTO hangs up.
fn answer(from: &mut impl Read, to: &mut impl Write, blocks: &mut impl Blocks) -> io::Result<()> {
    let mut buffer = vec![];
    loop {
        // Hanging up between two questions is how this ends.
        let Ok(n) = byte(from) else { return Ok(()) };
        let mut cdb = [0; 10];
        from.read_exact(&mut cdb)?;
        let timeout = Duration::from_millis(number(from)? as u64);
        let (way, len) = (byte(from)?, number(from)? as usize);
        let Some(cdb) = cdb.get(..n as usize).filter(|c| matches!(way, 1 | 2) && is_block(c, way == 2, len)) else {
            return Err(io::Error::other("only blocks of tapes go this way"));
        };
        buffer.resize(len, 0);
        if way == 2 {
            from.read_exact(&mut buffer)?;
        }
        let done = blocks.pass(cdb, if way == 2 { Data::Out(&buffer) } else { Data::In(&mut buffer) }, timeout);
        match done {
            Ok(c) => {
                let moved = c.transferred.min(len);
                let mut head = vec![0, c.status];
                head.extend(sense_bytes(c.sense));
                head.extend((moved as u32).to_be_bytes());
                to.write_all(&head)?;
                if way == 1 {
                    to.write_all(&buffer[..moved])?;
                }
            }
            Err(e) => to.write_all(&failure(&e))?,
        }
        to.flush()?;
    }
}

/// OpenLTO's side.
fn ask(to: &mut impl Write, from: &mut impl Read, cdb: &[u8], mut data: Data<'_>, timeout: Duration) -> io::Result<Result<Completion>> {
    let (way, len) = match &data {
        Data::In(b) => (1, b.len()),
        Data::Out(b) => (2, b.len()),
        Data::None => (0, 0),
    };
    if cdb.len() > 10 || !is_block(cdb, way == 2, len) {
        return Ok(Err(Error::Unsupported("Only blocks of tapes go this way".into())));
    }
    let mut head = vec![cdb.len() as u8];
    head.extend(cdb);
    head.resize(11, 0);
    head.extend((timeout.as_millis().min(u32::MAX as u128) as u32).to_be_bytes());
    head.push(way);
    head.extend((len as u32).to_be_bytes());
    to.write_all(&head)?;
    if let Data::Out(b) = &data {
        to.write_all(b)?;
    }
    to.flush()?;
    if byte(from)? != 0 {
        return Ok(Err(failed(from)?));
    }
    let status = byte(from)?;
    let mut sense = [0; 12];
    from.read_exact(&mut sense)?;
    let moved = number(from)? as usize;
    if moved > len {
        return Err(io::Error::other("it says it moved more than there was"));
    }
    if let Data::In(b) = &mut data {
        from.read_exact(&mut b[..moved])?;
    }
    Ok(Ok(Completion { status, transferred: moved, sense: sense_from(sense) }))
}

/// What the second copy does, from start to end.
pub fn serve(path: &str) -> std::result::Result<(), String> {
    // Ctrl+C is for OpenLTO, which finishes the tape first and needs this for it.
    openlto_scsi::ignore_interrupts();
    let mut to = io::stdout().lock();
    let opened = CardChannel::open(path);
    let first = match &opened {
        Ok(_) => [&[0], HELLO.as_slice()].concat(),
        Err(e) => failure(e),
    };
    to.write_all(&first).and_then(|()| to.flush()).map_err(|e| e.to_string())?;
    let mut channel = opened.map_err(|e| e.to_string())?;
    answer(&mut io::stdin().lock(), &mut to, &mut channel).map_err(|e| e.to_string())
}

/// The second copy.
struct Copy {
    child: Child,
    to: Option<ChildStdin>,
    from: ChildStdout,
}

impl Drop for Copy {
    fn drop(&mut self) {
        // It ends once nobody can ask it anything anymore.
        self.to = None;
        let _ = self.child.wait();
    }
}

/// The command line, which is next to the window's program.
fn program() -> io::Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name("openlto"))
}

impl Copy {
    fn start(path: &str) -> Result<Copy> {
        let no = |why: &str| Error::Unsupported(format!("Linux didn't let OpenLTO use 512 KB blocks: {why}"));
        let mut child = Command::new("pkexec")
            .arg(program()?)
            .args([COMMAND, path])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| no(if e.kind() == io::ErrorKind::NotFound { "the program pkexec isn't installed" } else { "pkexec didn't start" }))?;
        let (Some(to), Some(from)) = (child.stdin.take(), child.stdout.take()) else { return Err(no("pkexec didn't start")) };
        let mut copy = Copy { child, to: Some(to), from };
        match byte(&mut copy.from) {
            Ok(0) => {
                let mut hello = [0; HELLO.len()];
                copy.from.read_exact(&mut hello)?;
                if hello == *HELLO { Ok(copy) } else { Err(no("the program next to it is another version")) }
            }
            Ok(_) => Err(failed(&mut copy.from)?),
            // It ended without a word. 126 is a question that was answered with no.
            Err(_) => {
                copy.to = None;
                let code = copy.child.wait().ok().and_then(|s| s.code());
                Err(no(if matches!(code, Some(126 | 127)) { "it wasn't given permission" } else { "its second part didn't start" }))
            }
        }
    }
}

enum Way {
    /// This program is root itself.
    Own(CardChannel),
    Copy(Copy),
}

/// A drive whose large blocks take the other way.
pub struct Large {
    direct: Device,
    path: String,
    way: Option<Way>,
}

impl Large {
    /// The drive as it is, if that will do or has to.
    pub(crate) fn wrap(path: &str, direct: Device) -> std::result::Result<Large, Device> {
        let narrow = direct.max_transfer().is_some_and(|m| m < ENOUGH);
        if narrow && ALLOWED.load(Ordering::Relaxed) && CardChannel::exists_for(path) { Ok(Large { direct, path: path.into(), way: None }) } else { Err(direct) }
    }

    fn block(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        let way = match &mut self.way {
            Some(w) => w,
            none => none.insert(match CardChannel::open(&self.path) {
                Err(Error::NoRights) => Way::Copy(Copy::start(&self.path)?),
                own => Way::Own(own?),
            }),
        };
        match way {
            Way::Own(c) => c.execute(cdb, data, timeout),
            Way::Copy(c) => {
                let Some(to) = &mut c.to else { return Err(Error::Disconnected) };
                match ask(to, &mut c.from, cdb, data, timeout) {
                    Ok(done) => done,
                    // Nobody knows whether the block still made it. So this has to look like a lost connection, and never be
                    // tried again by itself.
                    Err(_) => {
                        self.way = None;
                        Err(Error::Disconnected)
                    }
                }
            }
        }
    }
}

impl Transport for Large {
    fn max_transfer(&self) -> Option<usize> {
        Some(CardChannel::MOST)
    }

    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        let len = match &data {
            Data::In(b) => b.len(),
            Data::Out(b) => b.len(),
            Data::None => 0,
        };
        if self.direct.max_transfer().is_some_and(|m| len > m) { self.block(cdb, data, timeout) } else { self.direct.execute(cdb, data, timeout) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openlto_scsi::{status, Sense};

    const BIG: usize = 512 * 1024;

    fn read(len: usize) -> [u8; 6] {
        let n = (len as u32).to_be_bytes();
        [opcode::READ_6, 0, n[1], n[2], n[3], 0]
    }
    fn write(len: usize) -> [u8; 6] {
        let n = (len as u32).to_be_bytes();
        [opcode::WRITE_6, 0, n[1], n[2], n[3], 0]
    }

    /// Keeps the last block, and gives it back. A second read finds a filemark, and a third one no drive.
    #[derive(Default)]
    struct Memory(Vec<u8>, u32);
    impl Blocks for Memory {
        fn pass(&mut self, _: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
            assert_eq!(timeout, Duration::from_secs(1800));
            match data {
                Data::Out(b) => {
                    self.0 = b.to_vec();
                    Ok(Completion { status: status::GOOD, transferred: b.len(), sense: None })
                }
                Data::In(b) => {
                    self.1 += 1;
                    match self.1 {
                        1 => {
                            b[..self.0.len()].copy_from_slice(&self.0);
                            Ok(Completion { status: status::GOOD, transferred: self.0.len(), sense: None })
                        }
                        2 => Ok(Completion { status: status::CHECK_CONDITION, transferred: 0, sense: Some(Sense { filemark: true, information: Some(b.len() as i64), ..Sense::new(0, 0, 1) }) }),
                        _ => Err(Error::Disconnected),
                    }
                }
                Data::None => unreachable!(),
            }
        }
    }

    #[test]
    fn blocks_go_there_and_back() {
        let (mut back_from, mut back_to) = io::pipe().unwrap();
        let (mut there_from, mut there_to) = io::pipe().unwrap();
        let other = std::thread::spawn(move || answer(&mut there_from, &mut back_to, &mut Memory::default()));
        let time = Duration::from_secs(1800);
        let block: Vec<u8> = (0..BIG).map(|i| (i * 7 % 251) as u8).collect();
        let c = ask(&mut there_to, &mut back_from, &write(BIG), Data::Out(&block), time).unwrap().unwrap();
        assert_eq!((c.status, c.transferred), (status::GOOD, BIG));
        let mut got = vec![0; 2 * BIG];
        let c = ask(&mut there_to, &mut back_from, &read(2 * BIG), Data::In(&mut got), time).unwrap().unwrap();
        assert!(c.transferred == BIG && got[..BIG] == block);
        let c = ask(&mut there_to, &mut back_from, &read(BIG), Data::In(&mut got[..BIG]), time).unwrap().unwrap();
        let s = c.sense.unwrap();
        assert_eq!((c.status, c.transferred, s.filemark, s.information, s.ascq), (status::CHECK_CONDITION, 0, true, Some(BIG as i64), 1));
        let gone = ask(&mut there_to, &mut back_from, &read(BIG), Data::In(&mut got[..BIG]), time).unwrap();
        assert!(matches!(gone, Err(Error::Disconnected)));
        drop(there_to);
        other.join().unwrap().unwrap();
    }

    #[test]
    fn nothing_but_blocks() {
        assert!(is_block(&read(BIG), false, BIG) && is_block(&write(BIG), true, BIG));
        assert!(is_block(&[opcode::READ_BUFFER, 2, 0, 0, 0, 0, 8, 0, 0, 0], false, BIG));
        // Another length, another direction, too much, nothing, and fixed blocks.
        assert!(!is_block(&read(BIG), false, BIG - 1) && !is_block(&read(BIG), true, BIG) && !is_block(&write(BIG), false, BIG));
        assert!(!is_block(&read(2 * CardChannel::MOST), false, 2 * CardChannel::MOST) && !is_block(&read(0), false, 0));
        assert!(!is_block(&[opcode::READ_6, 1, 8, 0, 0, 0], false, BIG) && !is_block(&[opcode::WRITE_6, 1, 8, 0, 0, 0], true, BIG));
        // Everything else the drive knows, and the same with the length in the right place.
        for op in (0..=255).filter(|o| ![opcode::READ_6, opcode::WRITE_6].contains(o)) {
            for out in [false, true] {
                assert!(!is_block(&[op, 0, 8, 0, 0, 0], out, BIG), "{op:02X}");
                assert!(op == opcode::READ_BUFFER && !out || !is_block(&[op, 2, 0, 0, 0, 0, 8, 0, 0, 0], out, BIG), "{op:02X}");
            }
        }
        // The other modes of that one: some of them aren't plain contents.
        assert!((0..=255).filter(|m| *m != 2).all(|m| !is_block(&[opcode::READ_BUFFER, m, 0, 0, 0, 0, 8, 0, 0, 0], false, BIG)));
    }

    #[test]
    fn the_second_copy_checks_for_itself() {
        struct Nobody;
        impl Blocks for Nobody {
            fn pass(&mut self, cdb: &[u8], _: Data<'_>, _: Duration) -> Result<Completion> {
                panic!("{cdb:02X?} came through")
            }
        }
        let n = (BIG as u32).to_be_bytes();
        for (len, cdb, way) in [(6u8, [0x04, 0, 8, 0, 0, 0, 0, 0, 0, 0], 1u8), (6, [0x0A, 0, 8, 0, 0, 0, 0, 0, 0, 0], 1), (6, [0x08, 0, 8, 0, 0, 0, 0, 0, 0, 0], 0), (200, [0; 10], 1), (0, [0; 10], 2)] {
            let mut q = vec![len];
            q.extend(cdb);
            q.extend([0, 0, 0, 1, way]);
            q.extend(n);
            q.resize(q.len() + BIG, 0);
            let mut out = vec![];
            assert!(answer(&mut q.as_slice(), &mut out, &mut Nobody).is_err() && out.is_empty());
        }
    }
}
