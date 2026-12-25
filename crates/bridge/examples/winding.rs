//! How long the drive takes to get from one place on the tape to another. Only winds and reads: `winding`.

use openlto_drive::Drive;
use openlto_scsi::Result;
use std::time::Instant;

fn main() -> Result<()> {
    let found = openlto_bridge::discover()?.remove(0);
    let mut d = Drive::new(openlto_bridge::open(&found.path)?);
    macro_rules! timed {
        ($what:expr, $do:expr) => {{
            let t = Instant::now();
            $do?;
            let p = d.position()?;
            println!("{:6.1} s  {}  (partition {}, block {})", t.elapsed().as_secs_f64(), $what, p.partition, p.block);
            p.block
        }};
    }
    timed!("load", d.state());
    timed!("to the start of partition 0", d.locate(0, 0));
    timed!("to the start of partition 1", d.locate(1, 0));
    let end = timed!("to the end of data", d.to_end_of_data());
    timed!("to the end of data again", d.to_end_of_data());
    timed!("back to block 0", d.locate(1, 0));
    timed!("to the last block by number", d.locate(1, end));
    timed!("to the end of data from there", d.to_end_of_data());
    timed!("to the start of partition 0", d.locate(0, 0));
    timed!("straight to the last block of partition 1", d.locate(1, end));
    timed!("to the end of data from there", d.to_end_of_data());
    timed!("to the middle", d.locate(1, end / 2));
    timed!("to the end of data", d.to_end_of_data());
    Ok(())
}
