//! Encryption with the virtual drive, which follows the HP manual's pages and refusals but has no real cipher.

use openlto_drive::crypt::{Block, Key};
use openlto_drive::tape::{Found, Writer};
use openlto_drive::{status, Drive};
use openlto_scsi::virt::{Tape, VirtualDrive};
use openlto_scsi::Error;
use std::path::PathBuf;

struct Shelf(PathBuf);

impl Drop for Shelf {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn drive(name: &str) -> (Shelf, Drive<VirtualDrive>) {
    let dir = std::env::temp_dir().join(format!("openlto-crypt-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut v = VirtualDrive::new();
    v.insert(Tape::create(&dir.join("T"), "TAPE1", 5_000_000_000).unwrap()).unwrap();
    let shelf = Shelf(dir);
    let mut d = Drive::new(v);
    while d.state().unwrap() != openlto_drive::State::Ready {}
    (shelf, d)
}

fn key(name: &str, n: u8) -> Key {
    Key { name: name.into(), secret: std::array::from_fn(|i| n.wrapping_add(i as u8)) }
}

fn sense(e: Error) -> (u8, u8) {
    match e {
        Error::Check { sense, .. } => (sense.asc, sense.ascq),
        e => panic!("{e}"),
    }
}

#[test]
fn only_the_right_key_opens_a_tape() {
    let (shelf, mut d) = drive("keys");
    let (one, two) = (key("OpenLTO 1A2B3C4D", 1), key("OpenLTO 99999999", 2));
    assert!(d.can_encrypt().unwrap() && !d.encrypts().unwrap());
    let text = b"Nobody else should read this";
    d.use_key(Some(&one)).unwrap();
    assert!(d.encrypts().unwrap());
    {
        let mut w = Writer::begin(&mut d, "TAPE1").unwrap().0;
        w.format_for_ltfs().unwrap();
        w.overwrite_from(0, 0).unwrap();
        w.write(text).unwrap();
        w.filemarks(1).unwrap();
    }
    let mut b = [0u8; 100];
    let read = |d: &mut Drive<VirtualDrive>, b: &mut [u8]| {
        d.locate(0, 0).unwrap();
        d.read(b)
    };
    assert_eq!(read(&mut d, &mut b).unwrap(), Found::Block(text.len()));
    assert_eq!(&b[..text.len()], text);
    d.locate(0, 0).unwrap();
    assert_eq!(d.next_block().unwrap(), Block::Encrypted { key: one.name.clone(), readable: true });
    assert!(status(&mut d).unwrap().cartridge.unwrap().encrypted);

    // Without the key, the drive says which one it needs, and nothing else. On the disk, nothing can be read either.
    d.use_key(None).unwrap();
    assert!(!d.encrypts().unwrap());
    d.locate(0, 0).unwrap();
    assert_eq!(d.next_block().unwrap(), Block::Encrypted { key: one.name.clone(), readable: false });
    assert_eq!(sense(read(&mut d, &mut b).unwrap_err()), (0x74, 0x01));
    d.use_key(Some(&two)).unwrap();
    let e = read(&mut d, &mut b).unwrap_err();
    assert!(e.to_string().contains("encrypted with another key"), "{e}");
    assert_eq!(sense(e), (0x74, 0x03));
    let raw = std::fs::read(shelf.0.join("T/partition0.dat")).unwrap();
    assert!(!raw.windows(6).any(|w| w == b"Nobody"));

    // It's forgotten with the tape.
    d.use_key(Some(&one)).unwrap();
    d.eject().unwrap();
    d.load().unwrap();
    assert!(!d.encrypts().unwrap());

    // Erased without a key, it's a plain tape again.
    let mut w = Writer::begin(&mut d, "TAPE1").unwrap().0;
    w.format_for_ltfs().unwrap();
    w.overwrite_from(0, 0).unwrap();
    w.write(text).unwrap();
    d.locate(0, 0).unwrap();
    assert_eq!(d.next_block().unwrap(), Block::Plain);
    assert!(!status(&mut d).unwrap().cartridge.unwrap().encrypted);
}

#[test]
fn keys_that_make_no_sense_and_drives_that_cannot() {
    let (_shelf, mut d) = drive("cannot");
    for name in ["", "a name that is longer than thirty-two characters", "Schlüssel"] {
        assert!(d.use_key(Some(&key(name, 1))).is_err(), "{name}");
    }
    assert_eq!(format!("{:?}", key("Name", 7)), "Key(Name)", "the secret stays out of logs");
    let (_shelf, mut d) = {
        let dir = std::env::temp_dir().join(format!("openlto-crypt-{}-old", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut v = VirtualDrive::new();
        v.can_encrypt = false;
        v.insert(Tape::create(&dir.join("T"), "TAPE1", 1_000_000_000).unwrap()).unwrap();
        (Shelf(dir), Drive::new(v))
    };
    while d.state().unwrap() != openlto_drive::State::Ready {}
    assert!(!d.can_encrypt().unwrap() && !d.encrypts().unwrap());
    assert!(d.use_key(Some(&key("Name", 1))).is_err());
}
