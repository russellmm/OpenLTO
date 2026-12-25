//! What the helper lets through to the drive.

use openlto_scsi::{key, opcode::*, status, Completion, Data, Error, ReadOnly, Result, Transport};
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(60);
/// On a cartridge's chip: its serial number.
const SERIAL: u16 = 0x0401;

/// Lets anybody look, move the tape and read it. Commands that change a tape only pass if the drive holds one of the
/// `allowed` tapes, which it asks the cartridge's chip itself. Anything it doesn't know is refused.
pub struct Guard<T> {
    link: ReadOnly<T>,
    allowed: Vec<String>,
    /// The tape in the drive is an allowed one, and nothing has happened since that could mean another tape.
    sure: bool,
    /// The eject button is off.
    locked: bool,
}

enum Kind {
    Harmless,
    /// Reading and winding.
    Moves,
    Changes,
}

fn kind(cdb: &[u8], data: &Data<'_>) -> Result<Kind> {
    let out = match data {
        Data::Out(b) => Some(*b),
        _ => None,
    };
    let at = |i: usize| cdb.get(i).copied().unwrap_or(0);
    let refuse = |why: &str| Err(Error::Unsupported(format!("OpenLTO's drive helper doesn't pass this on: {why}")));
    match (at(0), out) {
        (SECURITY_PROTOCOL_IN | SECURITY_PROTOCOL_OUT, _) if at(1) != 0x20 => refuse("other security commands"),
        (READ_6 | SPACE_6 | SPACE_16 | LOCATE_16 | REWIND | LOAD_UNLOAD | PREVENT_ALLOW_REMOVAL | SECURITY_PROTOCOL_IN, None) => Ok(Kind::Moves),
        // The plain contents of the drive's memory, to test the cable.
        (READ_BUFFER, None) if at(1) == 2 && at(2) == 0 => Ok(Kind::Moves),
        // A key changes nothing on the tape, but everything that's written after it.
        (WRITE_6 | WRITE_ATTRIBUTE | SECURITY_PROTOCOL_OUT, Some(_)) | (WRITE_FILEMARKS_6 | FORMAT_MEDIUM, None) => Ok(Kind::Changes),
        // How the tape is divided, and overwrite protection. After the header and one block descriptor.
        (MODE_SELECT_10, Some(b)) if at(1) & 1 == 0 && only_pages(b, &[0x10, 0x11]) => Ok(Kind::Changes),
        (MODE_SELECT_10, _) => refuse("other settings"),
        (_, Some(_)) => refuse(name(at(0))),
        // Whether it's harmless is for the read-only list to say.
        _ => Ok(Kind::Harmless),
    }
}

/// Whether a list of settings has a header, one block descriptor and then nothing but these pages.
fn only_pages(b: &[u8], allowed: &[u8]) -> bool {
    let Some((head, mut rest)) = b.split_at_checked(16) else { return false };
    if head[6..8] != [0, 8] || rest.is_empty() {
        return false;
    }
    while let Some(first) = rest.first() {
        let len = match (first & 0x40 != 0, rest) {
            (true, [_, _, h, l, ..]) => 4 + u16::from_be_bytes([*h, *l]) as usize,
            (false, [_, n, ..]) => 2 + *n as usize,
            _ => return false,
        };
        if !allowed.contains(&(first & 0x3F)) || len > rest.len() {
            return false;
        }
        rest = &rest[len..];
    }
    true
}

impl<T: Transport> Guard<T> {
    pub fn new(link: T, allowed: Vec<String>) -> Self {
        Guard { link: ReadOnly::new(link), allowed, sure: false, locked: false }
    }

    /// Nothing if the tape is an allowed one. News from the drive has to reach whoever sent the command: swallowed here,
    /// they'd never know that the tape was changed.
    fn look(&mut self) -> Result<Option<Completion>> {
        let mut cdb = [0u8; 16];
        let mut b = [0u8; 256];
        cdb[0] = READ_ATTRIBUTE;
        cdb[8..10].copy_from_slice(&SERIAL.to_be_bytes());
        cdb[10..14].copy_from_slice(&(b.len() as u32).to_be_bytes());
        let done = self.link.execute(&cdb, Data::In(&mut b), PATIENCE)?;
        // An answer that took the drive a little effort is one, too. Handed back, it would look as if the command had worked.
        let fine = done.status == status::GOOD || done.sense.is_some_and(|s| !s.deferred && matches!(s.key, key::RECOVERED_ERROR | key::NO_SENSE));
        if !fine {
            return Ok(Some(done));
        }
        let serial = openlto_drive::parse_attributes(&b[..done.transferred]).iter().find(|a| a.id == SERIAL).map(|a| a.text()).unwrap_or_default();
        if serial.is_empty() || !self.allowed.contains(&serial) {
            let which = if serial.is_empty() { "a tape without a serial number".into() } else { format!("tape {serial}") };
            return Err(Error::Unsupported(format!("OpenLTO's drive helper wasn't started with permission to change {which}")));
        }
        self.sure = true;
        Ok(None)
    }

    /// Lets the eject button work again, if whoever turned it off is gone.
    pub fn leave(&mut self) {
        if self.locked {
            let _ = self.link.inner().execute(&[PREVENT_ALLOW_REMOVAL, 0, 0, 0, 0, 0], Data::None, PATIENCE);
            self.locked = false;
        }
    }
}

impl<T: Transport> Transport for Guard<T> {
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        let kind = kind(cdb, &data)?;
        // The second one takes the news of another tape out of the drive, in an answer that nobody looks at here.
        if matches!(cdb[0], LOAD_UNLOAD | REQUEST_SENSE) {
            self.sure = false;
        }
        if matches!(kind, Kind::Changes) && !self.sure {
            if let Some(news) = self.look()? {
                return Ok(news);
            }
        }
        let done = match kind {
            Kind::Harmless => self.link.execute(cdb, data, timeout),
            _ => self.link.inner().execute(cdb, data, timeout),
        };
        match &done {
            // The drive announces a new tape or a reset before it carries out anything else, so this is always in time.
            Ok(c) if c.status == status::GOOD || c.sense.is_some_and(|s| !matches!(s.key, key::UNIT_ATTENTION | key::NOT_READY)) => {}
            _ => self.sure = false,
        }
        if cdb[0] == PREVENT_ALLOW_REMOVAL && done.as_ref().is_ok_and(|c| c.status == status::GOOD) {
            self.locked = cdb.get(4).is_some_and(|b| b & 1 == 1);
        }
        done
    }

    fn max_transfer(&self) -> Option<usize> {
        self.link.max_transfer()
    }
}
