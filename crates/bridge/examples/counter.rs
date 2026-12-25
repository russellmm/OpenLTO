//! When does the drive raise the change counter on a tape's chip? Writes a few blocks to the end of a test tape, which
//! spoils the LTFS volume on it: `counter SERIAL`.

use openlto_drive::{tape::Writer, Attribute, Drive};
use openlto_scsi::Result;
use std::time::{Duration, Instant};

fn main() -> Result<()> {
    let serial = std::env::args().nth(1).expect("the test tape's serial number");
    let found = openlto_bridge::discover()?.remove(0);
    let mut d = Drive::new(openlto_bridge::open(&found.path)?);
    let begun = Instant::now();
    let (mut w, _) = Writer::begin(&mut d, &serial)?;
    macro_rules! see {
        ($what:expr) => {
            {
                // With the rest of the chip first, because asking by name could change it.
                let all = w.drive().attributes(0)?.into_iter().find(|a| a.id == 9).and_then(|a| a.number());
                let named = w.drive().change_counter()?;
                println!("[{:>6.2} s] all {all:?}, by name {named:?}  {}", begun.elapsed().as_secs_f64(), $what)
            }
        };
    }
    see!("at the start");
    for round in 1..=2 {
        println!("Round {round}");
        w.append_to(1)?;
        see!("wound to the end");
        w.write(&[7; 1000])?;
        see!("one block sent");
        w.filemarks(1)?;
        see!("filemark, on tape");
        see!("asked again");
        w.write(&[8; 1000])?;
        w.filemarks(1)?;
        see!("another block and filemark");
        w.drive().position()?;
        see!("asked for the position");
        w.set_chip(0, &[Attribute::ascii(0x0802, "0.0.1", 8)])?;
        see!("a note on the chip");
        std::thread::sleep(Duration::from_secs(3));
        see!("3 seconds later");
        w.drive().locate(1, 0)?;
        see!("wound to block 0");
        w.drive().locate(0, 0)?;
        see!("wound to the other partition");
    }
    Ok(())
}
