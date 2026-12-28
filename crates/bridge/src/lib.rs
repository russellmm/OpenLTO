//! The way to the tape drive.
//!
//! Windows only lets administrators send commands to the drive. OpenLTO's window runs as one and uses the drive directly,
//! which is how its owner wants it. For the command line and for trying things out without those rights, there's also a
//! helper, which has them and does one thing: it passes commands to the tape drive. It never opens a file, starts a program or touches any other device, except
//! that it can ask an LSI SAS card how warm it is, with questions nobody else has a say in. Its [`Guard`] lets nothing
//! change a tape that wasn't named when it was started. Files are read and written by the
//! window and the command line, with their user's own rights.

mod guard;
#[cfg(target_os = "linux")]
pub mod large;
#[cfg(windows)]
mod pipe;
pub mod share;
pub mod wire;

pub use guard::Guard;
#[cfg(windows)]
pub use pipe::{is_administrator, quit, serve};

use openlto_scsi::{Completion, Data, Device, Error, Found, Result, Transport};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// An open drive. Other programs can see that it's in use, and what it says about itself (see [`share`]).
pub struct Link {
    way: Way,
    shared: Option<share::Shared>,
}

/// Directly or through the helper.
enum Way {
    Direct(Device),
    #[cfg(windows)]
    Helper(wire::Remote<std::fs::File>),
    /// Directly, but for blocks that Linux doesn't move that way.
    #[cfg(target_os = "linux")]
    Large(large::Large),
}

/// With `OPENLTO_SLOW` set to a number of seconds, every command that takes longer is written to the error output, with
/// how long the drive had nothing to do before it.
struct Slow {
    over: Duration,
    begun: Instant,
    idle_since: Instant,
}

static SLOW: LazyLock<Option<Mutex<Slow>>> = LazyLock::new(|| {
    let over = Duration::try_from_secs_f64(std::env::var("OPENLTO_SLOW").ok()?.parse().ok()?).ok()?;
    Some(Mutex::new(Slow { over, begun: Instant::now(), idle_since: Instant::now() }))
});

impl Transport for Link {
    fn execute(&mut self, cdb: &[u8], mut data: Data<'_>, timeout: Duration) -> Result<Completion> {
        let again = match &mut data {
            Data::None => Data::None,
            Data::In(b) => Data::In(b),
            Data::Out(b) => Data::Out(b),
        };
        let done = self.timed(cdb, again, timeout);
        if let (Some(s), Ok(c), Data::In(b)) = (&mut self.shared, &done, &data) {
            if c.status == openlto_scsi::status::GOOD {
                s.hear(cdb, &b[..c.transferred.min(b.len())]);
            }
        }
        done
    }
    fn max_transfer(&self) -> Option<usize> {
        match &self.way {
            Way::Direct(d) => d.max_transfer(),
            #[cfg(windows)]
            Way::Helper(r) => r.max_transfer(),
            #[cfg(target_os = "linux")]
            Way::Large(l) => l.max_transfer(),
        }
    }
}

impl Link {
    fn new(way: Way, path: &str) -> Link {
        Link { way, shared: share::Shared::begin(&share::folder(), path).ok() }
    }

    fn timed(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        let Some(slow) = &*SLOW else { return self.pass(cdb, data, timeout) };
        let start = Instant::now();
        let done = self.pass(cdb, data, timeout);
        let mut s = slow.lock().unwrap_or_else(|e| e.into_inner());
        let idle = start - s.idle_since;
        if start.elapsed() > s.over || idle > s.over {
            let args: String = cdb.iter().map(|b| format!("{b:02X}")).collect();
            eprintln!("[{:6.1} s] {:5.1} s idle, then {:5.1} s: {} {args}", (start - s.begun).as_secs_f64(), idle.as_secs_f64(), start.elapsed().as_secs_f64(), openlto_scsi::opcode::name(cdb[0]));
        }
        s.idle_since = Instant::now();
        done
    }

    fn pass(&mut self, cdb: &[u8], data: Data<'_>, timeout: Duration) -> Result<Completion> {
        match &mut self.way {
            Way::Direct(d) => d.execute(cdb, data, timeout),
            #[cfg(windows)]
            Way::Helper(r) => r.execute(cdb, data, timeout),
            #[cfg(target_os = "linux")]
            Way::Large(l) => l.execute(cdb, data, timeout),
        }
    }
}

/// The helper, if this program needs one and it's open.
#[cfg(windows)]
fn helper() -> Result<Option<wire::Remote<std::fs::File>>> {
    static ADMINISTRATOR: LazyLock<bool> = LazyLock::new(pipe::is_administrator);
    if *ADMINISTRATOR { Ok(None) } else { pipe::connect() }
}

/// The tape drives on this computer.
pub fn discover() -> Result<Vec<Found>> {
    #[cfg(windows)]
    if let Some(mut r) = helper()? {
        return r.list();
    }
    openlto_scsi::discover()
}

/// The tapes the helper may change, or nothing if there's no helper.
pub fn allowed() -> Result<Option<Vec<String>>> {
    #[cfg(windows)]
    if let Some(mut r) = helper()? {
        return r.allowed().map(Some);
    }
    Ok(None)
}

/// How warm the SAS cards are: the ones with a tape drive, or all of them if none has one. On Windows
/// only LSI's SAS2 cards, and on Linux only since 7.3, whose driver says it.
/// `in_use` says that this program is using the drive right now, so it won't answer.
pub fn cards(in_use: bool) -> Result<openlto_scsi::Cards> {
    #[cfg(windows)]
    if let Some(mut r) = helper()? {
        return r.cards();
    }
    openlto_scsi::card_temperatures(!in_use)
}

/// Opens a drive by its address from [`discover`].
pub fn open(path: &str) -> Result<Link> {
    #[cfg(windows)]
    if let Some(mut r) = helper()? {
        r.open(path)?;
        return Ok(Link::new(Way::Helper(r), path));
    }
    let drive = open_directly(path)?;
    #[cfg(target_os = "linux")]
    let way = large::Large::wrap(path, drive).map_or_else(Way::Direct, Way::Large);
    #[cfg(not(target_os = "linux"))]
    let way = Way::Direct(drive);
    Ok(Link::new(way, path))
}

/// Whether blocks of 512 KB may be used where Linux doesn't move them the usual way. Means nothing elsewhere.
pub fn allow_large_blocks(on: bool) {
    #[cfg(target_os = "linux")]
    large::allow_large_blocks(on);
    #[cfg(not(target_os = "linux"))]
    let _ = on;
}

fn open_directly(path: &str) -> Result<Device> {
    let no = |why: String| Err(Error::Unsupported(why));
    // Only addresses the system itself lists are used, so a typo can't reach some other device.
    let Some(found) = openlto_scsi::discover()?.into_iter().find(|d| d.path == path) else {
        return no(format!("{path} isn't a tape drive. \"openlto list\" shows the ones there are."));
    };
    if found.claimed {
        return no("A tape driver is using this drive, and OpenLTO can't share it yet.".into());
    }
    Device::open(path)
}
