//! The whole report, against the virtual drive and through the read-only guard.

use openlto_drive::tape::Writer;
use openlto_drive::{status, Attribute, Contents, Drive, State};
use openlto_scsi::virt::{Effect, Fault, Tape, VirtualDrive};
use openlto_scsi::{key, opcode, Error, ReadOnly, Sense};
use std::path::PathBuf;

struct Temp(PathBuf);
impl Temp {
    fn new(name: &str) -> Self {
        Temp(std::env::temp_dir().join(format!("openlto-drive-{}-{name}", std::process::id())))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn with_tape(t: &Temp) -> VirtualDrive {
    let mut v = VirtualDrive::new();
    v.insert(Tape::create(&t.0, "VT000042", 2_500_000_000_000).unwrap()).unwrap();
    v
}

#[test]
fn an_empty_drive() {
    let mut d = Drive::new(ReadOnly::new(VirtualDrive::new()));
    let r = status(&mut d).unwrap();
    assert_eq!((r.state, r.cartridge, r.refused.len()), (State::Empty, None, 0));
    assert_eq!((r.temperature, r.identity.serial.as_str()), (Some(34), "VIRTUAL001"));
    assert!(d.changed, "the drive said it was just turned on");
}

#[test]
fn a_loaded_tape() {
    let t = Temp::new("loaded");
    let r = status(&mut Drive::new(ReadOnly::new(with_tape(&t)))).unwrap();
    let c = r.cartridge.as_ref().unwrap();
    assert_eq!((c.serial.as_str(), c.write_protected, c.loads), ("VT000042", Some(false), Some(1)));
    assert_eq!(c.partitions, [(2_384_185, 2_384_185)]);
    assert_eq!(r.refused, Vec::<String>::new());
    assert!(r.to_string().contains("2.50 TB free of 2.50 TB"), "{r}");
}

#[test]
fn a_tape_that_says_nothing_is_not_called_blank() {
    let t = Temp::new("unknown");
    let r = status(&mut Drive::new(ReadOnly::new(with_tape(&t)))).unwrap();
    assert_eq!(r.cartridge.unwrap().contents, Some(Contents::Unknown { program: String::new() }));
}

/// The notes LTFS programs leave on the chip.
fn notes(d: &mut Drive<VirtualDrive>, two_partitions: bool) {
    let (mut w, _) = Writer::begin(d, "VT000042").unwrap();
    if two_partitions {
        w.format_for_ltfs().unwrap();
    }
    w.set_chip(0, &[Attribute::ascii(0x0801, "LTFS", 32), Attribute::ascii(0x080B, "2.4.0", 16)]).unwrap();
}

#[test]
fn an_ltfs_tape_is_recognized() {
    let t = Temp::new("ltfs");
    let mut d = Drive::new(with_tape(&t));
    notes(&mut d, true);
    let Some(Contents::Ltfs(v)) = status(&mut d).unwrap().cartridge.unwrap().contents else { panic!("not recognized") };
    assert_eq!((v.version.as_str(), v.closed_properly()), ("2.4.0", false), "with no index notes, nothing is promised");
}

#[test]
fn notes_from_an_earlier_ltfs_are_not_believed() {
    // Another program wrote over it, as one big partition, and left the chip alone.
    let t = Temp::new("was-ltfs");
    let mut d = Drive::new(with_tape(&t));
    notes(&mut d, false);
    assert_eq!(status(&mut d).unwrap().cartridge.unwrap().contents, Some(Contents::Unknown { program: String::new() }));
}

#[test]
fn a_refused_question_does_not_spoil_the_rest() {
    let mut v = VirtualDrive::new();
    v.fail(Fault { opcode: opcode::READ_BLOCK_LIMITS, after: 0, effect: Effect::Refuse(Sense::new(key::ILLEGAL_REQUEST, 0x20, 0)) });
    let r = status(&mut Drive::new(ReadOnly::new(v))).unwrap();
    assert_eq!((r.block_limits, r.refused.len(), r.temperature), (None, 1, Some(34)));
}

#[test]
fn losing_the_drive_ends_the_report() {
    let mut v = VirtualDrive::new();
    v.fail(Fault { opcode: opcode::LOG_SENSE, after: 1, effect: Effect::Unplug });
    assert!(matches!(status(&mut Drive::new(ReadOnly::new(v))), Err(Error::Disconnected)));
}

#[test]
fn looking_leaves_the_warnings_in_place() {
    let mut v = VirtualDrive::new();
    v.alerts = 1 << (64 - 21);
    let mut d = Drive::new(ReadOnly::new(v));
    for _ in 0..2 {
        let r = status(&mut d).unwrap();
        assert_eq!(r.alerts.as_ref().unwrap()[0].0, 21);
        assert!(r.to_string().contains("The drive is due for cleaning. Insert a cleaning cartridge."));
    }
}
