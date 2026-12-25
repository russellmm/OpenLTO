use super::*;
use std::sync::atomic::{AtomicU32, Ordering};

/// A folder that's removed when the test ends.
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("openlto-virt-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        Temp(dir)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn go(d: &mut VirtualDrive, cdb: &[u8], data: Data<'_>) -> Completion {
    d.execute(cdb, data, Duration::ZERO).unwrap()
}
fn ok(d: &mut VirtualDrive, cdb: &[u8]) {
    let c = go(d, cdb, Data::None);
    assert_eq!(c.status, status::GOOD, "{cdb:02X?}: {:?}", c.sense);
}
fn refused(d: &mut VirtualDrive, cdb: &[u8]) -> Sense {
    go(d, cdb, Data::None).sense.expect("should have been refused")
}
fn write(d: &mut VirtualDrive, b: &[u8]) -> Completion {
    let n = (b.len() as u32).to_be_bytes();
    go(d, &[WRITE_6, 0, n[1], n[2], n[3], 0], Data::Out(b))
}
fn read(d: &mut VirtualDrive, len: usize) -> (Completion, Vec<u8>) {
    let n = (len as u32).to_be_bytes();
    let mut b = vec![0; len];
    let c = go(d, &[READ_6, 0, n[1], n[2], n[3], 0], Data::In(&mut b));
    b.truncate(c.transferred);
    (c, b)
}
fn locate(partition: u8, block: u8) -> [u8; 16] {
    let mut c = [0; 16];
    (c[0], c[1], c[3], c[11]) = (LOCATE_16, 2, partition, block);
    c
}
fn position(d: &mut VirtualDrive) -> (u8, u64, u64) {
    let mut b = [0; 32];
    assert_eq!(go(d, &[READ_POSITION, 6, 0, 0, 0, 0, 0, 0, 0, 0], Data::In(&mut b)).status, 0);
    (b[7], be(&b[8..16]), be(&b[16..24]))
}
fn marks(d: &mut VirtualDrive, n: u8) {
    ok(d, &[WRITE_FILEMARKS_6, 0, 0, 0, n, 0]);
}
fn drive(t: &Temp, capacity: u64) -> VirtualDrive {
    let mut d = VirtualDrive::new();
    d.insert(Tape::create(&t.0, "VT0001", capacity).unwrap()).unwrap();
    assert_eq!(refused(&mut d, &[TEST_UNIT_READY, 0, 0, 0, 0, 0]).asc, 0x28);
    d
}
fn append_only(d: &mut VirtualDrive) {
    let mut b = vec![0u8; 40];
    b[8..14].copy_from_slice(&[0x50, 1, 0, 0x1C, 0, 0x12]);
    assert_eq!(go(d, &[MODE_SELECT_10, 0x10, 0, 0, 0, 0, 0, 0, 40, 0], Data::Out(&b)).status, 0);
}

#[test]
fn blocks_and_filemarks_come_back_as_written() {
    let t = Temp::new();
    let mut d = drive(&t, 10_000_000);
    write(&mut d, b"first");
    marks(&mut d, 1);
    write(&mut d, &[7; 100_000]);
    assert_eq!(position(&mut d), (0, 3, 1));
    ok(&mut d, &[REWIND, 0, 0, 0, 0, 0]);
    assert_eq!(read(&mut d, 5).1, b"first");
    let (c, b) = read(&mut d, 5);
    assert!(c.sense.unwrap().filemark && b.is_empty());
    assert_eq!(read(&mut d, 100_000).1, vec![7; 100_000]);
    assert!(read(&mut d, 10).0.sense.unwrap().is(key::BLANK_CHECK, 0, 5));
}

#[test]
fn a_block_of_another_size_is_reported() {
    let t = Temp::new();
    let mut d = drive(&t, 10_000_000);
    write(&mut d, b"0123456789");
    ok(&mut d, &[REWIND, 0, 0, 0, 0, 0]);
    let (c, b) = read(&mut d, 4);
    let s = c.sense.unwrap();
    assert_eq!((b.as_slice(), s.wrong_length, s.information), (&b"0123"[..], true, Some(-6)));
    ok(&mut d, &[REWIND, 0, 0, 0, 0, 0]);
    let (c, b) = read(&mut d, 16);
    assert_eq!((b.as_slice(), c.sense.unwrap().information), (&b"0123456789"[..], Some(6)));
}

#[test]
fn writing_in_the_middle_loses_the_rest() {
    let t = Temp::new();
    let mut d = drive(&t, 10_000_000);
    for b in [b"a", b"b", b"c"] {
        write(&mut d, b);
    }
    ok(&mut d, &locate(0, 1));
    write(&mut d, b"X");
    assert!(read(&mut d, 1).0.sense.unwrap().is(key::BLANK_CHECK, 0, 5));
    ok(&mut d, &[REWIND, 0, 0, 0, 0, 0]);
    assert_eq!((read(&mut d, 1).1, read(&mut d, 1).1), (b"a".to_vec(), b"X".to_vec()));
}

#[test]
fn append_only_protects_what_is_on_the_tape() {
    let t = Temp::new();
    let mut d = drive(&t, 10_000_000);
    for b in [b"a", b"b"] {
        write(&mut d, b);
    }
    append_only(&mut d);
    assert_eq!(write(&mut d, b"c").status, 0, "adding at the end is allowed");
    ok(&mut d, &locate(0, 1));
    assert_eq!(write(&mut d, b"X").sense.unwrap().key, key::DATA_PROTECT);
    assert_eq!(refused(&mut d, &[WRITE_FILEMARKS_6, 0, 0, 0, 1, 0]).key, key::DATA_PROTECT);
    assert_eq!(refused(&mut d, &[ERASE, 0, 0, 0, 0, 0]).key, key::DATA_PROTECT);
    ok(&mut d, &[REWIND, 0, 0, 0, 0, 0]);
    assert_eq!(refused(&mut d, &[FORMAT_MEDIUM, 0, 0, 0, 0, 0]).key, key::DATA_PROTECT);
    assert_eq!([1, 1, 1].map(|n| read(&mut d, n).1), [b"a".to_vec(), b"b".to_vec(), b"c".to_vec()]);

    // An exception covers one place, once.
    ok(&mut d, &locate(0, 1));
    let mut allow = locate(0, 1);
    (allow[0], allow[1], allow[2]) = (ALLOW_OVERWRITE, 0, 1);
    ok(&mut d, &allow);
    assert_eq!(write(&mut d, b"Y").status, 0);
    ok(&mut d, &locate(0, 1));
    assert_eq!(write(&mut d, b"Z").sense.unwrap().key, key::DATA_PROTECT);
}

#[test]
fn write_protected_tapes_stay_as_they_are() {
    let t = Temp::new();
    let mut tape = Tape::create(&t.0, "VT0001", 1_000_000).unwrap();
    tape.write_protected = true;
    let mut d = VirtualDrive::new();
    d.insert(tape).unwrap();
    d.attention = None;
    assert!(write(&mut d, b"x").sense.unwrap().is(key::DATA_PROTECT, 0x27, 0));
    assert_eq!(refused(&mut d, &[FORMAT_MEDIUM, 0, 0, 0, 0, 0]).asc, 0x27);
}

#[test]
fn the_end_of_the_tape_warns_first() {
    let t = Temp::new();
    let mut d = drive(&t, 100_000);
    let block = [1u8; 1000];
    let (mut good, mut warned) = (0, 0);
    let last = loop {
        let c = write(&mut d, &block);
        match c.sense {
            None => good += 1,
            Some(s) if s.is(key::NO_SENSE, 0, 2) => {
                assert_eq!((c.transferred, s.end_of_medium), (1000, true));
                warned += 1;
            }
            Some(s) => break s,
        }
    };
    assert_eq!((good + warned, last.key), (100, key::VOLUME_OVERFLOW));
    assert!(warned > 0);
    assert_eq!(position(&mut d).1, 100);
}

#[test]
fn partitions() {
    let t = Temp::new();
    let mut d = drive(&t, 10_000_000);
    write(&mut d, b"old");
    ok(&mut d, &[REWIND, 0, 0, 0, 0, 0]);
    let mut b = vec![0u8; 8];
    b.extend([0x11, 10, 0, 1, 0x3C, 3, 6, 0, 0, 2, 0xFF, 0xFF]);
    assert_eq!(go(&mut d, &[MODE_SELECT_10, 0x10, 0, 0, 0, 0, 0, 0, b.len() as u8, 0], Data::Out(&b)).status, 0);
    ok(&mut d, &[FORMAT_MEDIUM, 0, 1, 0, 0, 0]);
    assert_eq!(d.tape.as_ref().unwrap().partitions.iter().map(|p| p.capacity).collect::<Vec<_>>(), [2_000_000, 8_000_000]);
    write(&mut d, b"index");
    ok(&mut d, &locate(1, 0));
    write(&mut d, b"data");
    ok(&mut d, &locate(0, 0));
    assert_eq!(read(&mut d, 5).1, b"index", "each partition keeps its own contents");
    assert!(refused(&mut d, &locate(2, 0)).is(key::ILLEGAL_REQUEST, 0x24, 0));
}

#[test]
fn spacing() {
    let t = Temp::new();
    let mut d = drive(&t, 10_000_000);
    write(&mut d, b"a");
    marks(&mut d, 1);
    write(&mut d, b"b");
    write(&mut d, b"c");
    marks(&mut d, 1);
    ok(&mut d, &[REWIND, 0, 0, 0, 0, 0]);
    ok(&mut d, &[SPACE_6, 1, 0, 0, 1, 0]);
    assert_eq!(position(&mut d).1, 2);
    ok(&mut d, &[SPACE_6, 3, 0, 0, 0, 0]);
    assert_eq!(position(&mut d).1, 5);
    ok(&mut d, &[SPACE_6, 1, 0xFF, 0xFF, 0xFE, 0]);
    assert_eq!(position(&mut d).1, 1, "two marks back lands in front of the first one");
    let s = refused(&mut d, &[SPACE_6, 0, 0, 0, 9, 0]);
    assert!(s.filemark && s.information == Some(9));
}

#[test]
fn tapes_keep_their_contents_between_loads() {
    let t = Temp::new();
    let mut d = drive(&t, 10_000_000);
    write(&mut d, b"kept");
    marks(&mut d, 1);
    let attribute = [&[0, 0, 0, 8, 0x08, 0x01, 1, 0, 3][..], b"abc"].concat();
    let mut c = [0u8; 16];
    (c[0], c[13]) = (WRITE_ATTRIBUTE, attribute.len() as u8);
    assert_eq!(go(&mut d, &c, Data::Out(&attribute)).status, 0);
    drop(d);
    // A write cut off by a crash.
    OpenOptions::new().append(true).open(t.0.join("partition0.dat")).unwrap().write_all(&[BLOCK, 200, 0, 0, 0, 1, 2]).unwrap();

    let mut d = VirtualDrive::new();
    d.insert(Tape::open(&t.0).unwrap()).unwrap();
    d.attention = None;
    assert_eq!(read(&mut d, 4).1, b"kept");
    assert!(read(&mut d, 4).0.sense.unwrap().filemark);
    assert!(read(&mut d, 4).0.sense.unwrap().is(key::BLANK_CHECK, 0, 5));
    let tape = d.take().unwrap();
    assert_eq!((tape.loads, tape.attributes[&(0, 0x0801)].as_slice()), (2, &b"abc"[..]));
}

#[test]
fn an_unplugged_drive_stays_gone_until_it_is_back() {
    let t = Temp::new();
    let mut d = drive(&t, 10_000_000);
    d.fail(Fault { opcode: WRITE_6, after: 2, effect: Effect::Unplug });
    write(&mut d, b"1");
    write(&mut d, b"2");
    assert!(matches!(d.execute(&[WRITE_6, 0, 0, 0, 1, 0], Data::Out(b"3"), Duration::ZERO), Err(Error::Disconnected)));
    assert!(matches!(d.execute(&[TEST_UNIT_READY, 0, 0, 0, 0, 0], Data::None, Duration::ZERO), Err(Error::Disconnected)));
    d.reconnect();
    assert_eq!(refused(&mut d, &[TEST_UNIT_READY, 0, 0, 0, 0, 0]).asc, 0x29);
    ok(&mut d, &[REWIND, 0, 0, 0, 0, 0]);
    assert_eq!([read(&mut d, 1).1, read(&mut d, 1).1], [b"1".to_vec(), b"2".to_vec()]);
}

#[test]
fn reading_tape_alerts_the_usual_way_clears_them() {
    let mut d = VirtualDrive::new();
    d.attention = None;
    d.alerts = 1 << 63;
    let mut log = |page: u8| {
        let mut b = [0u8; 400];
        go(&mut d, &[LOG_SENSE, 0, 0x40 | page, 0, 0, 0, 0, 1, 0x90, 0], Data::In(&mut b));
        b
    };
    assert_eq!(log(0x12)[8], 0x80);
    assert_eq!(log(0x12)[8], 0x80, "page 12h leaves them alone");
    assert_eq!(log(0x2E)[8], 1);
    assert_eq!(log(0x12)[8], 0);
}

#[test]
fn junk_commands_never_panic() {
    let t = Temp::new();
    let mut d = drive(&t, 1_000_000);
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..20_000 {
        let mut cdb = [0u8; 16];
        cdb[..8].copy_from_slice(&next().to_le_bytes());
        cdb[8..].copy_from_slice(&next().to_le_bytes());
        // Keep counts small, or "write 16 million filemarks" takes all day.
        if cdb[0] == WRITE_FILEMARKS_6 {
            (cdb[2], cdb[3]) = (0, 0);
        }
        let mut b = [0u8; 64];
        b[..8].copy_from_slice(&next().to_le_bytes());
        let data = match next() % 3 {
            0 => Data::None,
            1 => Data::In(&mut b),
            _ => Data::Out(&b),
        };
        let _ = d.execute(&cdb, data, Duration::ZERO);
    }
}
