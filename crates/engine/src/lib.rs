//! Backing up and restoring. The command line, and later the window, only choose what to do and show how it goes.

pub mod backup;
pub mod choose;
pub mod history;
mod net;
mod pace;
pub mod paths;
pub mod now;
mod queue;
pub mod restore;
pub mod shrink;
pub mod transfer;
pub mod uranium;
pub mod web;

pub use backup::{backup, check, check_and_look, Outcome};
pub use choose::{Choice, Item, Plan, Why};
pub use history::{Base, History};
pub use transfer::Transfer;
pub use restore::{restore, Destination, Existing, Fetch, Restored};

use std::path::{Path, PathBuf};

/// The day this was built, such as `Jan 31, 2026`.
pub const BUILT: &str = env!("OPENLTO_BUILT_ON");
/// The version for people to read. Wherever one is shown, the day it was built is, too.
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (built ", env!("OPENLTO_BUILT_ON"), ")");

/// Has files the way they were at one moment, for those that another program is using.
pub trait Frozen: std::fmt::Debug + Send + Sync {
    /// Where the file is there. Making a snapshot can take some seconds. If there can't be one, says why.
    fn place(&self, path: &Path) -> std::result::Result<PathBuf, String>;
}

/// How far along something is.
#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub files: u64,
    pub all_files: u64,
    pub bytes: u64,
    pub all_bytes: u64,
    /// How full the memory between the disk and the tape is, from 0 to 1. Near zero, the disk can't keep up.
    pub buffer: f32,
    /// The file it's at, how large that is, and how much was done before it.
    pub now: String,
    pub now_size: u64,
    pub(crate) now_from: u64,
    /// Seconds, when a restore knows better than the speed can tell.
    pub left: Option<f64>,
    /// Bytes downloaded so far, for files from the internet.
    pub fetched: Option<u64>,
    /// How much there is to download.
    pub to_fetch: u64,
    /// The tape waits for the internet.
    pub waiting: bool,
    pub(crate) pace: pace::Pace,
}

impl Progress {
    pub(crate) fn begin(&mut self, name: String, size: u64) {
        (self.now, self.now_size, self.now_from) = (name, size, self.bytes);
    }

    /// How much of the file it's at is done.
    pub fn now_done(&self) -> u64 {
        self.bytes.saturating_sub(self.now_from).min(self.now_size)
    }
}

/// Whoever is watching.
pub trait Watch {
    /// Called often. It decides for itself how often to show something.
    fn progress(&mut self, _: &Progress) {}
    /// A new step begins.
    fn step(&mut self, _: &str) {}
    /// Whether to finish early. What's on the tape by then is kept.
    fn stop(&self) -> bool {
        false
    }
}

/// For when nobody is.
pub struct Nobody;
impl Watch for Nobody {}

/// Counts what comes off a tape on its way to `to`, and lets a person stop in the middle of a large file.
pub(crate) struct Through<'a, W> {
    pub to: W,
    pub progress: &'a mut Progress,
    pub watch: &'a mut dyn Watch,
    pub stopped: bool,
}

impl<W: std::io::Write> std::io::Write for Through<'_, W> {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.watch.stop() {
            self.stopped = true;
            return Err(std::io::Error::other("Stopped"));
        }
        let n = self.to.write(data)?;
        self.progress.bytes += n as u64;
        self.progress.pace.bytes(n as u64, std::time::Instant::now());
        if self.progress.left.is_some() {
            self.progress.left = Some(self.progress.pace.left(self.progress.all_bytes.saturating_sub(self.progress.bytes)));
        }
        self.watch.progress(self.progress);
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.to.flush()
    }
}

/// Something about one file that a person should know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub path: PathBuf,
    pub what: String,
}
