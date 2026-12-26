//! Linux: the temperature of LSI's and Broadcom's SAS cards.
//!
//! Since Linux 7.3, their driver (`mpt3sas`) asks the card itself and shows the answer in `/sys`, like any other sensor. Anybody
//! may read that, so nothing here needs root or sends a message of its own. The driver keeps a place of its own for this
//! question. So it doesn't wait for tape blocks that go through `/dev/mpt2ctl` (see `mpt`), and other programs can ask the
//! card at the same time, the same way or through that file.

use crate::{Cards, Result, Temperatures};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The SAS cards with a tape drive, or all of them if none has one. Empty if no card or no driver says how warm it is.
///
/// This never asks the drive anything, so it doesn't matter whether somebody uses it (`_drive_first` is for Windows).
pub fn card_temperatures(_drive_first: bool) -> Result<Cards> {
    // The driver may wait long for a card that's in trouble, and nobody can take back the question.
    static CARDS: crate::patient::Patient = crate::patient::Patient::new(Duration::from_secs(5), Duration::from_secs(8));
    CARDS.ask(|| cards(Path::new("/sys")))
}

fn cards(sys: &Path) -> Result<Cards> {
    let text = |p: PathBuf| fs::read_to_string(p).map(|s| s.trim().to_string());
    let list = |folder: PathBuf| fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path());
    let drives: Vec<PathBuf> = list(sys.join("class/scsi_generic"))
        .filter_map(|d| fs::canonicalize(d.join("device")).ok())
        .filter(|d| text(d.join("type")).is_ok_and(|t| t == "1"))
        .collect();

    let mut found: Vec<(bool, String, PathBuf)> = list(sys.join("class/hwmon"))
        .filter(|s| text(s.join("name")).is_ok_and(|n| n == "mpt3sas"))
        .filter_map(|s| {
            let card = fs::canonicalize(s.join("device")).ok()?;
            let name = card.file_name()?.to_string_lossy().into_owned();
            Some((drives.iter().any(|d| d.starts_with(&card)), name, s))
        })
        .collect();
    if found.iter().any(|c| c.0) {
        found.retain(|c| c.0);
    }
    found.sort();

    let (mut all, mut failed) = (vec![], None);
    for (_, name, sensor) in found {
        let mut t = Temperatures { chip: None, board: None };
        for n in 1..=2 {
            // A card without a second sensor doesn't have these files.
            let Ok(label) = text(sensor.join(format!("temp{n}_label"))) else { continue };
            // In thousandths of a degree.
            match text(sensor.join(format!("temp{n}_input"))).map(|v| v.parse::<i32>()) {
                Ok(Ok(v)) if label == "Board" => t.board = Some(v / 1000),
                Ok(Ok(v)) => t.chip = Some(v / 1000),
                Ok(Err(_)) => {}
                Err(e) => failed = Some(e),
            }
        }
        if t.chip.is_some() || t.board.is_some() {
            all.push((name, t));
        }
    }
    // One card that doesn't answer doesn't hide another.
    match failed {
        Some(e) if all.is_empty() => Err(e.into()),
        _ => Ok(all),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    /// A folder that looks like `/sys`.
    struct Sys(PathBuf);
    impl Sys {
        fn new(name: &str) -> Sys {
            let folder = std::env::temp_dir().join(format!("openlto-sensor-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&folder);
            fs::create_dir_all(folder.join("class/hwmon")).unwrap();
            fs::create_dir_all(folder.join("class/scsi_generic")).unwrap();
            Sys(folder)
        }
        fn sensor(&self, n: u32, name: &str, pci: &str, values: &[(&str, &str)]) {
            let (sensor, card) = (self.0.join(format!("class/hwmon/hwmon{n}")), self.0.join("devices").join(pci));
            fs::create_dir_all(&sensor).unwrap();
            fs::create_dir_all(&card).unwrap();
            symlink(&card, sensor.join("device")).unwrap();
            fs::write(sensor.join("name"), format!("{name}\n")).unwrap();
            for (file, value) in values {
                fs::write(sensor.join(file), format!("{value}\n")).unwrap();
            }
        }
        fn device(&self, n: u32, pci: &str, kind: &str) {
            let (sg, device) = (self.0.join(format!("class/scsi_generic/sg{n}")), self.0.join("devices").join(pci).join(format!("host{n}/target/{n}:0:0:0")));
            fs::create_dir_all(&sg).unwrap();
            fs::create_dir_all(&device).unwrap();
            fs::write(device.join("type"), format!("{kind}\n")).unwrap();
            symlink(&device, sg.join("device")).unwrap();
        }
    }
    impl Drop for Sys {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn at(name: &str, chip: Option<i32>, board: Option<i32>) -> (String, Temperatures) {
        (name.into(), Temperatures { chip, board })
    }

    #[test]
    fn the_card_with_the_tape_drive_or_else_all() {
        let s = Sys::new("which");
        assert_eq!(cards(&s.0).unwrap(), []);
        s.sensor(0, "k10temp", "0000:00:18.3", &[("temp1_label", "Tctl"), ("temp1_input", "60000")]);
        s.sensor(1, "mpt3sas", "0000:49:00.0", &[("temp1_label", "IOC"), ("temp1_input", "44000")]);
        s.sensor(2, "mpt3sas", "0000:21:00.0", &[("temp1_label", "IOC"), ("temp1_input", "61000"), ("temp2_label", "Board"), ("temp2_input", "-5000")]);
        // A disk doesn't count.
        s.device(3, "0000:21:00.0", "0");
        assert_eq!(cards(&s.0).unwrap(), [at("0000:21:00.0", Some(61), Some(-5)), at("0000:49:00.0", Some(44), None)]);
        s.device(4, "0000:49:00.0", "1");
        assert_eq!(cards(&s.0).unwrap(), [at("0000:49:00.0", Some(44), None)]);
    }

    #[test]
    fn a_card_that_does_not_answer() {
        let s = Sys::new("silent");
        // Reading a folder fails, like a sensor whose card doesn't answer.
        s.sensor(1, "mpt3sas", "0000:49:00.0", &[("temp1_label", "IOC")]);
        fs::create_dir(s.0.join("class/hwmon/hwmon1/temp1_input")).unwrap();
        assert!(cards(&s.0).is_err());
        s.sensor(2, "mpt3sas", "0000:50:00.0", &[("temp1_label", "IOC"), ("temp1_input", "44000")]);
        assert_eq!(cards(&s.0).unwrap(), [at("0000:50:00.0", Some(44), None)]);
        s.sensor(3, "mpt3sas", "0000:51:00.0", &[("temp1_label", "IOC"), ("temp1_input", "what?")]);
        assert_eq!(cards(&s.0).unwrap().len(), 1);
    }
}
