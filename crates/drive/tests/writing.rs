//! Writing, and everything that has to stop it.

use openlto_drive::tape::Writer;
use openlto_drive::trial::{self, Options};
use openlto_drive::{status, Attribute, Contents, Drive};
use openlto_scsi::virt::{Effect, Fault, Tape, VirtualDrive};
use openlto_scsi::{key, opcode, Completion, Data, Error, Result, Sense, Transport};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

const SERIAL: &str = "VT000001";

/// Folders for tapes, removed when the test ends.
struct Shelf(PathBuf);
impl Shelf {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("openlto-writing-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Shelf(dir)
    }
    fn tape(&self, serial: &str) -> Tape {
        Tape::create(&self.0.join(serial), serial, 2_500_000_000_000).unwrap()
    }
}
impl Drop for Shelf {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone)]
struct Shared(Rc<RefCell<VirtualDrive>>);
impl Transport for Shared {
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        self.0.borrow_mut().execute(cdb, data, timeout)
    }
}

fn drive(tape: Tape) -> (Shared, Drive<Shared>) {
    let mut v = VirtualDrive::new();
    v.insert(tape).unwrap();
    let s = Shared(Rc::new(RefCell::new(v)));
    (s.clone(), Drive::new(s))
}

fn go(d: &mut Drive<Shared>) -> Result<(trial::Summary, String)> {
    trial_on(d, SERIAL)
}

fn trial_on(d: &mut Drive<Shared>, serial: &str) -> Result<(trial::Summary, String)> {
    let mut said = String::new();
    let options = Options { serial: serial.into(), bytes: 20_000_000 };
    let summary = trial::run(d, &options, &mut |s| said += &format!("{s}\n"), &mut |_, _| {}, &|| false)?;
    Ok((summary, said))
}

#[test]
fn the_whole_trial() {
    let shelf = Shelf::new("trial");
    // Start from a tape another program used, with every kind of note on its chip.
    let (_s, mut d) = drive(shelf.tape("USED"));
    let (mut w, _) = Writer::begin(&mut d, "USED").unwrap();
    w.format_for_ltfs().unwrap();
    for partition in 0..2 {
        w.set_chip(partition, &[
            Attribute { id: 0x080C, format: 0, value: vec![8; 70] },
            Attribute::ascii(0x0801, "LTFS", 32),
            Attribute { id: 0x0803, format: 2, value: b"1".to_vec() },
        ]).unwrap();
    }
    w.append_to(0).unwrap();
    w.write(b"old data").unwrap();
    w.filemarks(1).unwrap();
    assert!(matches!(status(&mut d).unwrap().cartridge.unwrap().contents, Some(Contents::Ltfs(_))));
    let (summary, said) = trial_on(&mut d, "USED").unwrap();
    assert!(summary.drive_protects_data && said.contains("Formatting left 3 old notes on the chip for partition 1"), "{said}");

    for can in [true, false] {
        let (s, mut d) = drive(shelf.tape(if can { SERIAL } else { "OTHER" }));
        s.0.borrow_mut().can_be_append_only = can;
        if !can {
            // The same tape again, in a drive that can't protect it.
            s.0.borrow_mut().take();
            s.0.borrow_mut().insert(Tape::open(&shelf.0.join(SERIAL)).unwrap()).unwrap();
        }
        let (summary, said) = go(&mut d).unwrap();
        assert_eq!(summary.drive_protects_data, can, "{said}");
        assert!(summary.write.average > 0.0 && summary.read.average > 0.0);
        let c = status(&mut d).unwrap().cartridge.unwrap();
        assert_eq!(c.contents, Some(Contents::Unknown { program: "OPENLTO OpenLTO trial".into() }));
        d.eject().expect("the tape can come out again");
        s.0.borrow_mut().take();
    }
}

/// Nothing at all may have been written.
fn untouched(shelf: &Shelf, serial: &str) {
    assert_eq!(std::fs::metadata(shelf.0.join(serial).join("partition0.dat")).unwrap().len(), 6, "{serial}");
    assert!(!shelf.0.join(serial).join("partition1.dat").exists(), "{serial}");
}

fn with_a_block(shelf: &Shelf, serial: &str) -> (Shared, Drive<Shared>) {
    let (s, mut d) = drive(shelf.tape(serial));
    let (mut w, _) = Writer::begin(&mut d, serial).unwrap();
    w.append_to(0).unwrap();
    w.write(b"x").unwrap();
    (s, d)
}

#[test]
fn the_wrong_tape_is_refused() {
    let shelf = Shelf::new("wrong");
    let (_s, mut d) = with_a_block(&shelf, "SOMEBODYS");
    let e = go(&mut d).unwrap_err().to_string();
    assert_eq!(e, "This is tape SOMEBODYS, not VT000001. Nothing was changed on it.");
    untouched(&shelf, "SOMEBODYS");
}

#[test]
fn a_protected_tape_or_dirty_drive_is_refused() {
    let shelf = Shelf::new("unfit");
    let (s, mut d) = with_a_block(&shelf, SERIAL);
    s.0.borrow_mut().set_alert(20);
    assert_eq!(go(&mut d).unwrap_err().to_string(), "The drive needs cleaning first. Insert a cleaning cartridge.");
    s.0.borrow_mut().alerts = 0;
    let mut tape = s.0.borrow_mut().take().unwrap();
    tape.write_protected = true;
    s.0.borrow_mut().insert(tape).unwrap();
    assert_eq!(go(&mut d).unwrap_err().to_string(), "The tape is write-protected.");
    untouched(&shelf, SERIAL);
}

#[test]
fn a_tape_swapped_at_the_last_moment_is_not_touched() {
    let shelf = Shelf::new("swap");
    let (_, _) = with_a_block(&shelf, "SOMEBODYS");
    let (s, mut d) = drive(shelf.tape(SERIAL));
    let (mut w, _) = Writer::begin(&mut d, SERIAL).unwrap();
    s.0.borrow_mut().take();
    s.0.borrow_mut().insert(Tape::open(&shelf.0.join("SOMEBODYS")).unwrap()).unwrap();
    // Asking something harmless first uses up the drive's one announcement.
    w.drive().attributes(0).unwrap();
    assert!(matches!(w.write(b"y"), Err(Error::TapeChanged)));
    assert!(matches!(w.format_for_ltfs(), Err(Error::TapeChanged)));
    untouched(&shelf, "SOMEBODYS");
}

#[test]
fn failures_stop_the_trial_and_free_the_tape() {
    let unreadable = || Effect::Refuse(Sense::new(key::MEDIUM_ERROR, 0x11, 0x00));
    // Data the drive had already accepted and then lost.
    let lost = || Effect::Refuse(Sense { deferred: true, end_of_medium: true, ..Sense::new(key::NO_SENSE, 0x00, 0x02) });
    let shelf = Shelf::new("faults");
    for (i, (opcode, after, effect)) in
        [(opcode::WRITE_6, 20, lost()), (opcode::WRITE_6, 9, unreadable()), (opcode::READ_6, 25, unreadable()), (opcode::FORMAT_MEDIUM, 0, unreadable())]
            .into_iter()
            .enumerate()
    {
        let (s, mut d) = drive(Tape::create(&shelf.0.join(i.to_string()), SERIAL, 2_500_000_000_000).unwrap());
        s.0.borrow_mut().fail(Fault { opcode, after, effect });
        assert!(matches!(go(&mut d), Err(Error::Check { .. })), "fault {i}");
        d.eject().expect("the tape can come out again");
    }
}

#[test]
fn a_hot_drive_or_a_request_stops_the_trial() {
    let shelf = Shelf::new("hot");
    let (s, mut d) = with_a_block(&shelf, SERIAL);
    s.0.borrow_mut().temperature = 57;
    assert!(go(&mut d).unwrap_err().to_string().contains("57 °C"));
    s.0.borrow_mut().temperature = 40;
    let options = Options { serial: SERIAL.into(), bytes: 1 };
    assert_eq!(trial::run(&mut d, &options, &mut |_| {}, &mut |_, _| {}, &|| true).unwrap_err().to_string(), "Stopped, as asked");
    untouched(&shelf, SERIAL);
}

#[test]
fn nothing_is_overwritten_by_accident() {
    let shelf = Shelf::new("accident");
    // A drive like the real one, which would let it happen.
    let (s, mut d) = drive(shelf.tape(SERIAL));
    s.0.borrow_mut().can_be_append_only = false;
    let (mut w, _) = Writer::begin(&mut d, SERIAL).unwrap();
    let refused = |r: Result<openlto_drive::tape::Room>| assert!(r.unwrap_err().to_string().contains("stopped itself"));
    refused(w.write(b"nobody said where"));
    w.append_to(0).unwrap();
    for b in [b"a", b"b", b"c"] {
        w.write(b).unwrap();
    }
    // Checking the temperature, or which tape it is, doesn't move anything.
    w.drive().log(0x0D).unwrap();
    w.drive().attributes(0).unwrap();
    w.write(b"d").unwrap();

    let mut b = [0u8; 1];
    w.drive().rewind().unwrap();
    refused(w.write(b"X"));
    w.drive().locate(0, 1).unwrap();
    refused(w.filemarks(1));
    w.append_to(0).unwrap();
    w.drive().locate(0, 2).unwrap();
    w.drive().read(&mut b).unwrap();
    refused(w.write(b"X"));

    w.drive().rewind().unwrap();
    for expected in b"abcd" {
        w.drive().read(&mut b).unwrap();
        assert_eq!(b[0], *expected);
    }
    // Being allowed to write here doesn't mean this is the end.
    w.overwrite_from(0, 1).unwrap();
    assert_eq!(w.append_to(0).unwrap(), 4);
    w.drive().rewind().unwrap();
    assert_eq!(w.append_past(0, 3).unwrap(), 4);
    assert_eq!(w.append_past(0, 999).unwrap(), 4, "a wrong idea of where things are does no harm");
    // Saying so out loud still works.
    w.overwrite_from(0, 1).unwrap();
    w.write(b"X").unwrap();
    assert_eq!(w.append_to(0).unwrap(), 2);
}

#[test]
fn the_speed_check_keeps_what_was_on_the_tape() {
    let shelf = Shelf::new("speed");
    let (_s, mut d) = drive(shelf.tape(SERIAL));
    let (mut w, _) = Writer::begin(&mut d, SERIAL).unwrap();
    w.format_for_ltfs().unwrap();
    w.append_to(1).unwrap();
    w.write(b"keep").unwrap();
    let mut said = String::new();
    openlto_drive::speed::run(&mut d, SERIAL, Duration::from_millis(30), &mut |s| said += &format!("{s}\n"), &|| false).unwrap();
    assert!(said.contains("0 failed"), "{said}");
    d.locate(1, 0).unwrap();
    let mut b = [0u8; 4];
    d.read(&mut b).unwrap();
    assert_eq!(&b, b"keep");
}

/// Somebody changes the tape in the middle, and a question hears about it first.
#[test]
fn nothing_meant_for_one_tape_is_done_to_another() {
    let shelf = Shelf::new("other");
    let (s, mut d) = drive(shelf.tape(SERIAL));
    let (mut w, _) = Writer::begin(&mut d, SERIAL).unwrap();
    drop(s.0.borrow_mut().take());
    s.0.borrow_mut().insert(shelf.tape("VT000002")).unwrap();
    w.drive().change_counter().unwrap();
    assert!(matches!(w.set_chip(0, &[Attribute::ascii(0x0801, "WRONG", 32)]), Err(Error::TapeChanged)));
    assert!(matches!(w.append_to(0), Err(Error::TapeChanged)));
    assert!(matches!(w.overwrite_from(0, 0), Err(Error::TapeChanged)));
    assert!(matches!(w.write(b"X"), Err(Error::TapeChanged)));
    assert!(!w.drive().attributes(0).unwrap().iter().any(|a| a.id == 0x0801 && !a.value.is_empty()));
}

/// Moves no more than this at once, and says so.
struct Narrow(Shared, usize);
impl Transport for Narrow {
    fn max_transfer(&self) -> Option<usize> {
        Some(self.1)
    }
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        let len = match &data {
            Data::In(b) => b.len(),
            Data::Out(b) => b.len(),
            Data::None => 0,
        };
        assert!(len <= self.1, "{len} bytes at once");
        self.0.execute(cdb, data, timeout)
    }
}

#[test]
fn an_adapter_with_a_low_limit() {
    let shelf = Shelf::new("narrow");
    let (s, _) = drive(shelf.tape(SERIAL));
    let options = Options { serial: SERIAL.into(), bytes: 20_000_000 };
    trial::run(&mut Drive::new(Narrow(s.clone(), 512 * 1024)), &options, &mut |_| {}, &mut |_, _| {}, &|| false).unwrap();
    openlto_drive::speed::run(&mut Drive::new(Narrow(s.clone(), 512 * 1024)), SERIAL, Duration::from_millis(30), &mut |_| {}, &|| false).unwrap();
    let end = |d: &mut Drive<Narrow>| {
        d.locate(1, 0).unwrap();
        d.to_end_of_data().unwrap();
        d.position().unwrap().block
    };
    let mut d = Drive::new(Narrow(s.clone(), 256 * 1024));
    trial::run(&mut d, &options, &mut |_| {}, &mut |_, _| {}, &|| false).unwrap();
    openlto_drive::speed::connection(&mut d, Duration::from_millis(30)).unwrap();
    // Two blocks from the basics, 77 of 256 KB, and a mark behind each.
    assert_eq!(end(&mut d), 2 + 77 + 1);
    let mut d = Drive::new(Narrow(s, 128 * 1024));
    let before = end(&mut d);
    let e = trial::run(&mut d, &options, &mut |_| {}, &mut |_, _| {}, &|| false).unwrap_err();
    assert!(e.to_string().contains("Nothing was changed"), "{e}");
    assert!(before > 0 && end(&mut d) == before);
}

/// Says that it went well, and took only half.
struct Half(Shared);
impl Transport for Half {
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        let c = self.0.execute(cdb, data, timeout)?;
        Ok(if cdb[0] == opcode::WRITE_6 { Completion { transferred: c.transferred / 2, ..c } } else { c })
    }
}

#[test]
fn half_a_block_is_not_a_block() {
    let shelf = Shelf::new("half");
    let (s, _) = drive(shelf.tape(SERIAL));
    let mut d = Drive::new(Half(s));
    let (mut w, _) = Writer::begin(&mut d, SERIAL).unwrap();
    w.append_to(0).unwrap();
    assert!(matches!(w.write(b"whole"), Err(Error::BadReply(_))));
    // Where the tape is now isn't known, so writing on takes finding the end again.
    assert!(w.write(b"next").is_err());
    w.append_to(0).unwrap();
}
