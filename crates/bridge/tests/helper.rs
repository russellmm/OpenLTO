//! The helper with a virtual drive, over a real connection.

use openlto_bridge::wire::{answer, Drives, End, Remote};
use openlto_drive::{report::status, tape::Writer, Drive};
use openlto_ltfs::{Session, Source, Volume};
use openlto_scsi::opcode::*;
use openlto_scsi::virt::{Effect, Fault, Tape, VirtualDrive};
use openlto_scsi::{Cards, Completion, Data, Error, Found, Result, Temperatures, Transport};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

const SOON: Duration = Duration::from_secs(5);

#[derive(Clone)]
struct Shared(Arc<Mutex<VirtualDrive>>);

impl Transport for Shared {
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        self.0.lock().unwrap().execute(cdb, data, timeout)
    }
    fn max_transfer(&self) -> Option<usize> {
        self.0.lock().unwrap().max_transfer()
    }
}

impl Drives for Shared {
    type Link = Shared;
    fn list(&self) -> Result<Vec<Found>> {
        Ok(vec![Found { path: "V".into(), vendor: "HP".into(), product: "Ultrium 6-SCSI".into(), revision: "35GD".into(), claimed: false }])
    }
    fn open(&self, path: &str) -> Result<Shared> {
        if path == "V" { Ok(self.clone()) } else { Err(Error::Unsupported(format!("{path} isn't a tape drive"))) }
    }
    fn cards(&self) -> Result<Cards> {
        Ok(vec![("Scsi9".into(), Temperatures { chip: Some(61), board: None }), ("Scsi10".into(), Temperatures { chip: Some(-5), board: Some(40) })])
    }
}

struct Bench {
    dir: PathBuf,
    drive: Shared,
    busy: Arc<Mutex<()>>,
    winding: Arc<AtomicBool>,
}

impl Bench {
    fn new(name: &str) -> Bench {
        let dir = std::env::temp_dir().join(format!("openlto-bridge-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut v = VirtualDrive::new();
        v.insert(Tape::create(&dir.join("MINE"), "MINE", 100_000_000_000).unwrap()).unwrap();
        Tape::create(&dir.join("OTHER"), "OTHER", 100_000_000_000).unwrap();
        Bench { dir, drive: Shared(Arc::new(Mutex::new(v))), busy: Arc::default(), winding: Arc::default() }
    }

    fn swap(&self, serial: &str) {
        let mut v = self.drive.0.lock().unwrap();
        drop(v.take());
        v.insert(Tape::open(&self.dir.join(serial)).unwrap()).unwrap();
    }

    /// A conversation in which only the tape "MINE" may be changed.
    fn talk(&self) -> (Remote<TcpStream>, JoinHandle<std::io::Result<End>>) {
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let near = TcpStream::connect(door.local_addr().unwrap()).unwrap();
        let mut far = door.accept().unwrap().0;
        let (drive, busy, winding) = (self.drive.clone(), self.busy.clone(), self.winding.clone());
        let t = std::thread::spawn(move || answer(&mut far, &drive, &["MINE".into()], &winding, || busy.try_lock().ok()));
        (Remote::new(near).unwrap(), t)
    }

    fn open(&self) -> (Drive<Remote<TcpStream>>, JoinHandle<std::io::Result<End>>) {
        let (mut r, t) = self.talk();
        r.open("V").unwrap();
        (Drive::new(r), t)
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        drop(self.drive.0.lock().unwrap().take());
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_whole_tape_goes_through() {
    let b = Bench::new("whole");
    let (mut d, t) = b.open();
    let mut direct = Drive::new(b.drive.clone());
    // Loading, waiting and every answer are the same as without the helper.
    assert_eq!(status(&mut d).unwrap().to_string(), status(&mut direct).unwrap().to_string());
    let data: Vec<u8> = (0..3_000_000u32).map(|n| (n.wrapping_mul(n) >> 7) as u8).collect();
    let (mut w, _) = Writer::begin(&mut d, "MINE").unwrap();
    openlto_ltfs::format(&mut w, "Through", "").unwrap();
    let mut s = Session::begin(&mut w, false).unwrap();
    s.add_file(&["a.bin"], &Source::default(), &mut &data[..]).unwrap();
    s.finish().unwrap();
    let v = Volume::open(&mut d).unwrap();
    let Some(openlto_ltfs::Entry::File(f)) = v.index.find(&["a.bin"]) else { panic!() };
    let mut back = vec![];
    openlto_ltfs::Reader::new(&mut d, &v).read(f, &mut back).unwrap();
    assert!(back == data);
    drop(d);
    assert_eq!(t.join().unwrap().unwrap(), End::Left);
}

#[test]
fn only_the_named_tapes_can_be_changed() {
    let b = Bench::new("named");
    b.swap("OTHER");
    let (mut r, _t) = b.talk();
    r.open("V").unwrap();
    // Even if everything else in OpenLTO is wrong about which tape this is.
    let format: &[u8] = &[FORMAT_MEDIUM, 0, 2, 0, 0, 0];
    let write: &[u8] = &[WRITE_6, 0, 0, 0, 4, 0];
    let mut refused = 0;
    for _ in 0..4 {
        for (cdb, data) in [(format, Data::None), (write, Data::Out(b"data")), (&[WRITE_FILEMARKS_6, 0, 0, 0, 1, 0], Data::None)] {
            match r.execute(cdb, data, SOON) {
                Err(e) => {
                    assert!(e.to_string().contains("permission to change tape OTHER"), "{e}");
                    refused += 1;
                }
                // The drive's news about the new tape.
                Ok(c) => assert_ne!(c.status, 0),
            }
        }
    }
    assert!(refused >= 9, "{refused}");
    // Looking and winding are fine.
    assert_eq!(r.execute(&[REWIND, 0, 0, 0, 0, 0], Data::None, SOON).unwrap().status, 0);
}

#[test]
fn the_cards_temperature_while_somebody_has_the_drive() {
    let b = Bench::new("card");
    let (_drive, _t) = b.open();
    let (mut r, _u) = b.talk();
    let cards = r.cards().unwrap();
    assert_eq!(cards, [("Scsi9".to_string(), Temperatures { chip: Some(61), board: None }), ("Scsi10".into(), Temperatures { chip: Some(-5), board: Some(40) })]);
    // The conversation goes on after it.
    assert!(matches!(r.open("V"), Err(Error::InUse)));
}

#[test]
fn a_wind_goes_on_without_whoever_asked_for_it() {
    let b = Bench::new("winding");
    let (mut first, t) = b.talk();
    first.open("V").unwrap();
    let (mut second, _u) = b.talk();
    assert!(matches!(second.open("V"), Err(Error::InUse)));
    // The drive doesn't answer yet, like a real one that's winding.
    let slow = b.drive.0.lock().unwrap();
    let asked = std::thread::spawn(move || first.execute(&[REWIND, 0, 0, 0, 0, 0], Data::None, SOON).map(drop));
    let said = (0..500).find_map(|_| match second.open("V") {
        Err(Error::InUse) => {
            std::thread::sleep(Duration::from_millis(10));
            None
        }
        other => Some(other),
    });
    assert!(matches!(said, Some(Err(Error::Winding))), "{said:?}");
    drop(slow);
    let _ = asked.join().unwrap();
    t.join().unwrap().unwrap();
    // It was the first one's, and now it's over.
    second.open("V").unwrap();
}

#[test]
fn a_tape_swapped_in_the_middle_is_noticed() {
    let b = Bench::new("swap");
    let (mut d, _t) = b.open();
    status(&mut d).unwrap();
    let (mut w, _) = Writer::begin(&mut d, "MINE").unwrap();
    w.overwrite_from(0, 0).unwrap();
    w.write(b"mine").unwrap();
    b.swap("OTHER");
    // The caller hears about it, and nothing is written.
    assert!(matches!(w.write(b"more"), Err(Error::TapeChanged)));
    drop(d);
    let (mut r, _t) = b.talk();
    while r.open("V").is_err() {}
    assert!(r.execute(&[WRITE_6, 0, 0, 0, 4, 0], Data::Out(b"more"), SOON).is_err());
}

#[test]
fn unknown_commands_are_refused() {
    let b = Bench::new("unknown");
    let (mut r, _t) = b.talk();
    assert!(r.execute(&[TEST_UNIT_READY, 0, 0, 0, 0, 0], Data::None, SOON).is_err(), "nothing is open yet");
    assert!(r.open(r"\\.\C:").unwrap_err().to_string().contains("isn't a tape drive"));
    r.open("V").unwrap();
    let known = [
        TEST_UNIT_READY, REWIND, REQUEST_SENSE, FORMAT_MEDIUM, READ_BLOCK_LIMITS, READ_6, WRITE_FILEMARKS_6, SPACE_6, INQUIRY, MODE_SENSE_6, LOAD_UNLOAD,
        PREVENT_ALLOW_REMOVAL, READ_POSITION, READ_BUFFER, REPORT_DENSITY_SUPPORT, LOG_SENSE, MODE_SENSE_10, READ_ATTRIBUTE, SPACE_16, LOCATE_16,
    ];
    for op in (0..=255u8).filter(|op| !known.contains(op)) {
        assert!(r.execute(&[op, 0, 0, 0, 0, 0, 0, 0, 0, 0], Data::None, SOON).is_err(), "{op:02X}h");
    }
    for op in (0..=255u8).filter(|op| ![WRITE_6, WRITE_ATTRIBUTE].contains(op)) {
        // Such as new firmware (3Bh), or settings other than the two OpenLTO uses.
        assert!(r.execute(&[op, 0, 0, 0, 0, 0, 0, 0, 0, 0], Data::Out(&[0; 32]), SOON).is_err(), "{op:02X}h with data");
    }
}

/// Asking is fine for any tape. A key only goes to one that may be changed.
#[test]
fn encryption_only_for_our_own_tapes() {
    let b = Bench::new("crypt");
    let key = openlto_drive::crypt::Key { name: "Test".into(), secret: [7; 32] };
    let (mut d, _t) = b.open();
    status(&mut d).unwrap();
    assert!(d.can_encrypt().unwrap());
    d.use_key(Some(&key)).unwrap();
    d.use_key(None).unwrap();
    b.swap("OTHER");
    assert!(matches!(d.use_key(Some(&key)), Err(Error::TapeChanged)));
    drop(d);
    let (mut d, _t) = b.open();
    status(&mut d).unwrap();
    assert!(d.can_encrypt().unwrap());
    assert!(d.use_key(Some(&key)).unwrap_err().to_string().contains("permission to change tape OTHER"));
}

#[test]
fn one_at_a_time_and_the_button_works_again() {
    let b = Bench::new("one");
    let (mut d, t) = b.open();
    status(&mut d).unwrap();
    Writer::begin(&mut d, "MINE").unwrap().0.lock(true).unwrap();
    let (mut second, _t) = b.talk();
    assert_eq!(second.list().unwrap()[0].product, "Ultrium 6-SCSI");
    assert_eq!(second.allowed().unwrap(), ["MINE"]);
    assert!(second.open("V").unwrap_err().to_string().contains("Another OpenLTO program"));
    // The first one vanishes, as in a crash.
    drop(d);
    t.join().unwrap().unwrap();
    second.open("V").unwrap();
    // A locked tape can't be ejected.
    second.execute(&[LOAD_UNLOAD, 0, 0, 0, 0, 0], Data::None, SOON).map(|c| assert_eq!(c.status, 0)).unwrap();
}

#[test]
fn nonsense_ends_the_conversation() {
    use std::io::{Read, Write};
    let b = Bench::new("nonsense");
    for said in [&b"GET / HTTP/1.1\r\n\r\n"[..], b"OpenLTO\x01Z", b"OpenLTO\x01O\xFF\xFF\xFF\xFF", b"OpenLTO\x01X\xFF"] {
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut near = TcpStream::connect(door.local_addr().unwrap()).unwrap();
        let mut far = door.accept().unwrap().0;
        near.write_all(said).unwrap();
        near.shutdown(std::net::Shutdown::Write).unwrap();
        let end = answer(&mut far, &b.drive, &[], &b.winding, || Some(()));
        assert_ne!(end.ok(), Some(End::Quit));
        drop(far);
        let _ = near.read_to_end(&mut vec![]);
    }
}

/// Straight to the guard, with a drive that the test can reach from the side.
#[derive(Clone)]
struct Beside(Arc<Mutex<VirtualDrive>>);
impl Transport for Beside {
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        self.0.lock().unwrap().execute(cdb, data, timeout)
    }
}

const WRITE: [u8; 6] = [WRITE_6, 0, 0, 0, 4, 0];

fn guarded(name: &str) -> (std::path::PathBuf, Beside, openlto_bridge::Guard<Beside>) {
    let dir = std::env::temp_dir().join(format!("openlto-guard-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut v = VirtualDrive::new();
    v.insert(Tape::create(&dir.join("may"), "MAY", 5_000_000_000).unwrap()).unwrap();
    let b = Beside(Arc::new(Mutex::new(v)));
    let mut g = openlto_bridge::Guard::new(b.clone(), vec!["MAY".into()]);
    while g.execute(&WRITE, Data::Out(b"fine"), SOON).unwrap().status != openlto_scsi::status::GOOD {}
    (dir, b, g)
}

#[test]
fn asking_what_is_wrong_hides_no_other_tape() {
    let (dir, b, mut g) = guarded("sense");
    drop(b.0.lock().unwrap().take());
    b.0.lock().unwrap().insert(Tape::create(&dir.join("not"), "MAYNOT", 5_000_000_000).unwrap()).unwrap();
    let mut sense = [0u8; 64];
    assert_eq!(g.execute(&[REQUEST_SENSE, 0, 0, 0, 64, 0], Data::In(&mut sense), SOON).unwrap().status, openlto_scsi::status::GOOD);
    let e = g.execute(&WRITE, Data::Out(b"evil"), SOON).unwrap_err();
    assert!(e.to_string().contains("MAYNOT"), "{e}");
    drop((g, b));
    std::fs::remove_dir_all(dir).unwrap();
}

/// If the drive says that finding out the serial number took some effort, that isn't the answer to the write.
#[test]
fn an_odd_answer_is_not_a_written_block() {
    let (dir, b, mut g) = guarded("odd");
    let mut sense = [0u8; 64];
    g.execute(&[REQUEST_SENSE, 0, 0, 0, 64, 0], Data::In(&mut sense), SOON).unwrap();
    b.0.lock().unwrap().fail(Fault { opcode: READ_ATTRIBUTE, after: 0, effect: Effect::Refuse(openlto_scsi::Sense::new(openlto_scsi::key::RECOVERED_ERROR, 0x5D, 0)) });
    // It came without a serial number here, so nothing may be written.
    assert!(g.execute(&WRITE, Data::Out(b"lost"), SOON).is_err());
    assert_eq!(g.execute(&WRITE, Data::Out(b"kept"), SOON).unwrap().transferred, 4);
    drop((g, b));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn only_the_settings_it_knows() {
    let (dir, b, mut g) = guarded("settings");
    let head = [0, 0, 0, 0x10, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 0];
    let mut passes = |save: u8, pages: &[u8], head: &[u8]| {
        let list = [head, pages].concat();
        let r = g.execute(&[MODE_SELECT_10, 0x10 | save, 0, 0, 0, 0, 0, 0, list.len() as u8, 0], Data::Out(&list), SOON);
        !r.is_err_and(|e| e.to_string().contains("doesn't pass"))
    };
    let (divide, protect, compress) = ([0x11, 2, 0, 0], [0x50, 1, 0, 2, 0, 0], [0x0F, 2, 0, 0]);
    assert!(passes(0, &divide, &head) && passes(0, &protect, &head) && passes(0, &[&divide[..], &protect].concat(), &head));
    let mut far = head;
    far[6] = 1;
    for (what, save, pages, head) in [("kept for good", 1, divide.to_vec(), &head[..]), ("another page behind", 0, [divide, compress].concat(), &head), ("another page", 0, compress.to_vec(), &head), ("cut off", 0, vec![0x11, 9, 0], &head), ("a long header", 0, divide.to_vec(), &far), ("nothing", 0, vec![], &head), ("no header", 0, vec![], &head[..5])] {
        assert!(!passes(save, &pages, head), "{what}");
    }
    drop((g, b));
    std::fs::remove_dir_all(dir).unwrap();
}
