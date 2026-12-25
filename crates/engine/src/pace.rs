//! How long a restore still takes. Files from all over a tape take little reading and a lot of winding, so a guess from the
//! speed alone would jump between seconds and hours.

use std::time::Instant;

/// Files closer together than this are read in one go, as far as anybody would notice.
pub(crate) const NEAR: u64 = 1_000_000_000;
/// Until a tape has shown how long it takes: seconds for a wind, and bytes a second.
const WIND: f64 = 40.0;
const SPEED: f64 = 100e6;

#[derive(Debug, Clone, Default)]
pub(crate) struct Pace {
    /// Winds that haven't begun yet.
    pub ahead: u64,
    winding: Option<Instant>,
    winds: f64,
    wound: f64,
    last: Option<Instant>,
    bytes: f64,
    read: f64,
}

impl Pace {
    pub fn wind(&mut self, now: Instant) {
        self.ahead = self.ahead.saturating_sub(1);
        self.winding = Some(now);
    }

    pub fn bytes(&mut self, n: u64, now: Instant) {
        if let Some(began) = self.winding.take() {
            self.winds += 1.0;
            self.wound += (now - began).as_secs_f64();
        } else if let Some(last) = self.last {
            self.read += (now - last).as_secs_f64();
        }
        self.bytes += n as f64;
        self.last = Some(now);
    }

    /// Seconds, with this many bytes to go.
    pub fn left(&self, bytes: u64) -> f64 {
        let wind = if self.winds > 0.0 { self.wound / self.winds } else { WIND };
        let speed = if self.read > 2.0 { (self.bytes / self.read).max(1.0) } else { SPEED };
        self.ahead as f64 * wind + bytes as f64 / speed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn winding_counts() {
        let at = |s: f64| Duration::from_secs_f64(s);
        let start = Instant::now();
        // Three files of 100 MB, 30 seconds of winding apart, at 50 MB a second.
        let mut p = Pace { ahead: 3, ..Pace::default() };
        assert_eq!(p.left(300_000_000), 123.0);
        let mut now = start;
        for file in 1..=2u64 {
            p.wind(now);
            now += at(30.0);
            for _ in 0..101 {
                p.bytes(1_000_000, now);
                now += at(0.02);
            }
            let left = p.left((3 - file) * 100_000_000);
            let right = (3 - file) as f64 * 32.0;
            assert!((left - right).abs() < 2.0, "{left} instead of {right}");
        }
        // In one go, only the speed counts.
        let mut p = Pace { ahead: 1, ..Pace::default() };
        p.wind(start);
        for i in 0..=400 {
            p.bytes(1_000_000, start + at(90.0 + i as f64 * 0.01));
        }
        assert!((p.left(1_000_000_000) - 10.0).abs() < 0.1, "{}", p.left(1_000_000_000));
    }
}
