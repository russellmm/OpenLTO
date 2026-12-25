//! Makes a virtual drive take as long as a real LTO-6 one. The times were measured on the owner's drive on 2026-12-23.

use crate::opcode::*;
use std::time::{Duration, Instant};

/// Bytes per second onto and off the tape, before compression.
const SPEED: f64 = 160e6;
/// Data that fits along the tape once. Then it turns around, so twice as far on is about the same place.
const PASS: f64 = 18.75e9;
/// From one end of the tape to the other.
const WHOLE: f64 = 95.0;
/// Winding to anywhere at all.
const ANYWHERE: f64 = 2.0;
/// Changing between the partition for the index and the one for files.
const PARTITION: f64 = 15.0;
/// Finishing what's in the drive's memory, and stopping.
const SYNC: f64 = 3.5;
const ERASE: f64 = 85.0;
/// The drive takes this much before anybody has to wait for the tape.
const MEMORY: f64 = 512e6 / SPEED;

/// Where the tape is: partition, and bytes from its start.
pub type At = (u8, u64);

pub struct Pace {
    /// When the tape will be done with everything it was given.
    done: Instant,
    /// How much faster than real. The tests can't wait.
    faster: f64,
}

impl Pace {
    pub fn new(faster: f64) -> Pace {
        Pace { done: Instant::now(), faster }
    }

    /// Waits as long as the real drive would have taken for this command.
    pub fn take(&mut self, opcode: u8, moved: usize, sync: bool, from: At, to: At) {
        let (seconds, ahead) = match opcode {
            WRITE_6 => (moved as f64 / SPEED, MEMORY),
            // The drive reads ahead, so this only holds up whoever is faster than the tape.
            READ_6 => (moved as f64 / SPEED, 0.05),
            WRITE_FILEMARKS_6 if sync => (SYNC, 0.0),
            FORMAT_MEDIUM => (ERASE, 0.0),
            LOCATE_10 | LOCATE_16 | SPACE_6 | SPACE_16 | REWIND | LOAD_UNLOAD if from != to => (wind(from, to), 0.0),
            _ => return,
        };
        let cost = Duration::from_secs_f64(seconds / self.faster);
        let now = Instant::now();
        self.done = self.done.max(now) + cost;
        let wait = self.done.saturating_duration_since(now + Duration::from_secs_f64(ahead / self.faster));
        if wait > Duration::from_millis(2) {
            std::thread::sleep(wait);
        }
    }
}

/// How far along the tape's length something is, from 0 to 1.
fn along(bytes: u64) -> f64 {
    let passes = bytes as f64 / PASS;
    let part = passes.fract();
    if (passes as u64).is_multiple_of(2) { part } else { 1.0 - part }
}

fn wind(from: At, to: At) -> f64 {
    let change = if from.0 == to.0 { 0.0 } else { PARTITION };
    ANYWHERE + change + (along(from.1) - along(to.1)).abs() * WHOLE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winding_takes_as_long_as_the_way() {
        assert_eq!(along(0), 0.0);
        assert!((along(PASS as u64 * 2) - 0.0).abs() < 0.001 && (along(PASS as u64 * 3 / 2) - 0.5).abs() < 0.001);
        // To the end of 3 GB from the other partition: 17 to 28 s on the real drive.
        assert!((17.0..=33.0).contains(&wind((0, 0), (1, 3_000_000_000))));
        assert!(wind((1, 0), (1, 1_000_000)) < 2.1);
    }

    #[test]
    fn writing_is_as_fast_as_the_tape_after_its_memory_is_full() {
        let mut p = Pace::new(100.0);
        let begun = Instant::now();
        for _ in 0..4096 {
            p.take(WRITE_6, 1 << 20, false, (1, 0), (1, 0));
        }
        // 4.3 GB at 160 MB/s is 26.8 s. The last 3.2 s of it are still in memory.
        let took = begun.elapsed().as_secs_f64() * 100.0;
        assert!((22.0..=40.0).contains(&took), "{took}");
    }
}
