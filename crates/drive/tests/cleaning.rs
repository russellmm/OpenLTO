//! Cleaning, from "the drive asks for it" to "it worked" or "it didn't".

use openlto_drive::cleaning::{why_not_write, Outcome, Step, Watch};
use openlto_drive::{status, Drive, Need};
use openlto_scsi::virt::{CleaningCartridge, Tape, VirtualDrive};
use openlto_scsi::{Completion, Data, ReadOnly, Result, Transport};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

/// A drive the test can reach into while it's being watched.
#[derive(Clone)]
struct Shared(Rc<RefCell<VirtualDrive>>);
impl Transport for Shared {
    fn execute(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        self.0.borrow_mut().execute(cdb, data, timeout)
    }
}

fn drive() -> (Shared, Drive<ReadOnly<Shared>>) {
    let s = Shared(Rc::new(RefCell::new(VirtualDrive::new())));
    (s.clone(), Drive::new(ReadOnly::new(s)))
}

fn cartridge() -> CleaningCartridge {
    CleaningCartridge { uses: 11, limit: 50, right_kind: true, looks: 4 }
}

/// Every different step, in order.
fn follow(watch: &mut Watch, d: &mut Drive<ReadOnly<Shared>>) -> Vec<Step> {
    let mut steps = vec![];
    for _ in 0..50 {
        let step = watch.look(d).unwrap();
        if steps.last() != Some(&step) {
            steps.push(step);
        }
        if matches!(step, Step::Done(_)) {
            return steps;
        }
    }
    panic!("never finished: {steps:?}");
}

#[test]
fn a_cleaning_that_works() {
    let (s, mut d) = drive();
    s.0.borrow_mut().set_alert(20);
    assert_eq!(d.cleaning_need().unwrap(), Need::Now);
    let mut w = Watch::start(&mut d).unwrap();
    assert_eq!(w.look(&mut d).unwrap(), Step::WaitingForCartridge);
    s.0.borrow_mut().insert_cleaner(cartridge());
    let done = Outcome::Cleaned { uses: Some(12) };
    assert_eq!(follow(&mut w, &mut d), [Step::Cleaning, Step::Done(done)]);
    assert_eq!(done.message(), "The drive is clean. This cleaning cartridge has been used 12 of about 50 times.");
    assert_eq!(d.cleaning_need().unwrap(), Need::No);
}

#[test]
fn cartridges_the_drive_rejects() {
    for (c, outcome) in [
        (CleaningCartridge { uses: 50, ..cartridge() }, Outcome::UsedUp),
        (CleaningCartridge { right_kind: false, ..cartridge() }, Outcome::WrongCartridge),
    ] {
        let (s, mut d) = drive();
        let mut w = Watch::start(&mut d).unwrap();
        s.0.borrow_mut().insert_cleaner(c);
        assert_eq!(follow(&mut w, &mut d), [Step::Done(outcome)]);
        assert!(!outcome.is_clean());
    }
}

#[test]
fn a_second_used_up_cartridge_is_not_mistaken_for_success() {
    let (s, mut d) = drive();
    // Left over from the first one: warnings stay on until another cartridge goes in.
    s.0.borrow_mut().set_alert(22);
    let mut w = Watch::start(&mut d).unwrap();
    assert_eq!(w.look(&mut d).unwrap(), Step::WaitingForCartridge, "an old warning isn't about this cartridge");
    s.0.borrow_mut().insert_cleaner(CleaningCartridge { uses: 50, ..cartridge() });
    assert_eq!(follow(&mut w, &mut d).last(), Some(&Step::Done(Outcome::NotCleaned)));
}

#[test]
fn a_fresh_cartridge_works_after_a_used_up_one() {
    let (s, mut d) = drive();
    s.0.borrow_mut().set_alert(22);
    let mut w = Watch::start(&mut d).unwrap();
    s.0.borrow_mut().insert_cleaner(CleaningCartridge { uses: 0, ..cartridge() });
    assert_eq!(follow(&mut w, &mut d).last(), Some(&Step::Done(Outcome::Cleaned { uses: Some(1) })));
}

#[test]
fn a_data_tape_by_mistake() {
    let dir = std::env::temp_dir().join(format!("openlto-clean-{}", std::process::id()));
    let (s, mut d) = drive();
    let mut w = Watch::start(&mut d).unwrap();
    s.0.borrow_mut().insert(Tape::create(&dir, "VT1", 1_000_000).unwrap()).unwrap();
    let steps = follow(&mut w, &mut d);
    let report = status(&mut d).unwrap();
    drop(s.0.borrow_mut().take());
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(steps, [Step::Done(Outcome::DataTape)]);
    assert_eq!(why_not_write(&report), None, "a healthy drive with a writable tape may write");
}

#[test]
fn nothing_may_write_until_the_drive_is_fit() {
    let dir = std::env::temp_dir().join(format!("openlto-fit-{}", std::process::id()));
    let (s, mut d) = drive();
    let mut why = || why_not_write(&status(&mut d).unwrap());
    assert_eq!(why().unwrap(), "There's no tape in the drive.");

    s.0.borrow_mut().insert_cleaner(cartridge());
    let mut other = Drive::new(ReadOnly::new(s.clone()));
    assert!(status(&mut other).unwrap().cartridge.unwrap().cleaning, "its chip says what it is");
    assert_eq!(why().unwrap(), "There's a cleaning cartridge in the drive.");
    s.0.replace(VirtualDrive::new());

    s.0.borrow_mut().insert(Tape::create(&dir, "VT1", 1_000_000).unwrap()).unwrap();
    s.0.borrow_mut().set_alert(21);
    assert_eq!(why(), None, "a cleaning that's only due doesn't stop a job");
    s.0.borrow_mut().set_alert(20);
    assert_eq!(why().unwrap(), "The drive needs cleaning first. Insert a cleaning cartridge.");
    drop(s.0.borrow_mut().take());
    std::fs::remove_dir_all(&dir).unwrap();
}
