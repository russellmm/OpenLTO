//! What a real drive answered, played back.

use openlto_drive::{cleaning, status, Contents, Drive, Need, State};
use openlto_scsi::{Completion, Data, Error, ReadOnly, Result, Sense, Transport};
use std::collections::HashMap;
use std::time::Duration;

struct Recording(HashMap<Vec<u8>, String>);

fn bytes(s: &str) -> Vec<u8> {
    s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
}

impl Recording {
    fn new(text: &str) -> Self {
        let mut lines = text.lines().filter(|l| !l.starts_with('#'));
        let mut all = HashMap::new();
        while let (Some(command), Some(answer)) = (lines.next(), lines.next()) {
            all.insert(bytes(command.strip_prefix("> ").unwrap()), answer.strip_prefix("< ").unwrap().to_string());
        }
        Recording(all)
    }
}

impl Transport for Recording {
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, _: Duration) -> Result<Completion> {
        let answer = self.0.get(cdb).ok_or(Error::BadReply("not in the recording"))?;
        if let Some(sense) = answer.strip_prefix("sense ") {
            let n: Vec<u8> = sense.split('/').map(|b| u8::from_str_radix(b, 16).unwrap()).collect();
            return Ok(Completion { status: 2, transferred: 0, sense: Some(Sense::new(n[0], n[1], n[2])) });
        }
        let answer = bytes(answer);
        if let Data::In(out) = data {
            out[..answer.len()].copy_from_slice(&answer);
        }
        Ok(Completion { transferred: answer.len(), ..Default::default() })
    }
}

#[test]
fn an_empty_hp_lto_6() {
    let recording = Recording::new(include_str!("data/hp-lto6-empty.txt"));
    let r = status(&mut Drive::new(ReadOnly::new(recording))).unwrap();
    assert_eq!((r.identity.product.as_str(), r.identity.firmware.as_str()), ("Ultrium 6-SCSI", "35GD"));
    // Compression wasn't asked about yet when this was recorded.
    assert_eq!((&r.state, &r.cartridge, r.compression, r.refused.len()), (&State::Empty, &None, None, 1));
    let tapes: Vec<_> = r.densities.iter().map(|d| (d.code, d.writable, d.capacity_mb)).collect();
    assert_eq!(tapes, [(0x46, false, 800_000), (0x58, true, 1_500_000), (0x5A, true, 2_500_000)]);
    assert_eq!((r.cleaning_need, r.cleanings, r.cleaning_cartridge_uses), (Some(Need::No), Some(5), Some(3)));
    assert_eq!((r.loads, r.power_on_hours, r.temperature), (Some(973), Some(63660), Some(47)));
    assert_eq!(r.alerts.as_ref().unwrap().iter().map(|a| a.0).collect::<Vec<_>>(), [11]);
    assert_eq!(cleaning::why_not_write(&r).unwrap(), "There's no tape in the drive.");
}

#[test]
fn an_empty_ltfs_tape() {
    let recording = Recording::new(include_str!("data/hp-lto6-ltfs-tape.txt"));
    let r = status(&mut Drive::new(ReadOnly::new(recording))).unwrap();
    assert_eq!((&r.state, r.refused.len(), r.alerts.as_deref(), r.compression), (&State::Ready, 0, Some(&[][..]), Some(true)));
    assert_eq!(cleaning::why_not_write(&r).unwrap(), "The tape is write-protected.");
    let c = r.cartridge.unwrap();
    assert_eq!((c.serial.as_str(), c.barcode.as_str(), c.label.as_str(), c.made.as_str()), ("L000000001", "TEST01", "1", "2016-06-18"));
    assert_eq!((c.write_protected, c.worm, c.cleaning, c.loads), (Some(true), Some(false), false, Some(13)));
    assert_eq!(c.partitions, [(36_750, 36_750), (2_425_551, 2_425_551)]);
    assert_eq!(c.previous_drive, "IBM YX0000000001");
    let Some(Contents::Ltfs(v)) = c.contents else { panic!("not recognized as LTFS") };
    assert_eq!((v.version.as_str(), v.program.as_str(), v.indexes.len()), ("2.4.0", "Hedge 2.4.5.0", 2));
    assert!(v.closed_properly() && v.looks_freshly_formatted());
}
