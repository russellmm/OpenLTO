//! Times, always in UTC with nine decimals (section 7.7).

use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Hash)]
pub struct Time {
    /// Seconds since 1970. Negative before that.
    pub seconds: i64,
    pub nanos: u32,
}

/// The first and last second that fit in the format's four-digit year.
const FIRST: i64 = -62_167_219_200;
const LAST: i64 = 253_402_300_799;

impl Time {
    pub fn now() -> Time {
        SystemTime::now().into()
    }

    pub fn parse(s: &str) -> Option<Time> {
        let s = s.trim().strip_suffix('Z')?;
        let (date, clock) = s.split_once('T')?;
        // Early LTFS programs left the fraction out.
        let (clock, fraction) = clock.split_once('.').unwrap_or((clock, "0"));
        let numbers = |s: &str, by| s.split(by).map(|n| n.bytes().all(|b| b.is_ascii_digit()).then(|| n.parse::<i64>().ok())?).collect::<Option<Vec<_>>>();
        let (d, c) = (numbers(date, '-')?, numbers(clock, ':')?);
        let (&[year, month, day], &[h, m, sec]) = (&d[..], &c[..]) else { return None };
        if !(0..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) || h > 23 || m > 59 || sec > 60 {
            return None;
        }
        if fraction.is_empty() || fraction.len() > 9 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let nanos = format!("{fraction:0<9}").parse().ok()?;
        Some(Time { seconds: days(year, month, day) * 86_400 + h * 3600 + m * 60 + sec, nanos })
    }
}

/// Days from 1970-01-01. Years are counted from March, so that leap days come last.
fn days(year: i64, month: i64, day: i64) -> i64 {
    let y = year - (month <= 2) as i64;
    let era = y.div_euclid(400);
    let of_era = y.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

fn date(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let (era, d) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let of_era = (d - d / 1460 + d / 36_524 - d / 146_096) / 365;
    let of_year = d - (365 * of_era + of_era / 4 - of_era / 100);
    let m = (5 * of_year + 2) / 153;
    let month = (m + 2) % 12 + 1;
    (era * 400 + of_era + (month <= 2) as i64, month, of_year - (153 * m + 2) / 5 + 1)
}

impl std::fmt::Display for Time {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // A file's date can be nonsense, and that mustn't spoil the whole index.
        let s = self.seconds.clamp(FIRST, LAST);
        let (year, month, day) = date(s.div_euclid(86_400));
        let c = s.rem_euclid(86_400);
        write!(f, "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:09}Z", c / 3600, c / 60 % 60, c % 60, self.nanos.min(999_999_999))
    }
}

impl From<SystemTime> for Time {
    fn from(t: SystemTime) -> Self {
        match t.duration_since(UNIX_EPOCH) {
            Ok(d) => Time { seconds: d.as_secs() as i64, nanos: d.subsec_nanos() },
            Err(e) => {
                let d = e.duration();
                let up = (d.subsec_nanos() > 0) as i64;
                Time { seconds: -(d.as_secs() as i64) - up, nanos: if up == 1 { 1_000_000_000 - d.subsec_nanos() } else { 0 } }
            }
        }
    }
}

impl From<Time> for SystemTime {
    fn from(t: Time) -> Self {
        let whole = Duration::from_secs(t.seconds.unsigned_abs());
        let start = if t.seconds >= 0 { UNIX_EPOCH.checked_add(whole) } else { UNIX_EPOCH.checked_sub(whole) };
        start.and_then(|s| s.checked_add(Duration::from_nanos(t.nanos as u64))).unwrap_or(UNIX_EPOCH)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        for (text, seconds) in [
            ("2013-02-01T18:35:47.866846222Z", 1_359_743_747),
            ("1970-01-01T00:00:00.000000000Z", 0),
            ("1969-12-31T23:59:59.500000000Z", -1),
            ("2000-02-29T12:00:00.000000001Z", 951_825_600),
            ("2100-03-01T00:00:00.000000000Z", 4_107_542_400),
            ("1601-01-01T00:00:00.000000000Z", -11_644_473_600),
        ] {
            let t = Time::parse(text).unwrap();
            assert_eq!((t.seconds, t.to_string()), (seconds, text.into()));
            assert_eq!(Time::from(SystemTime::from(t)).seconds, seconds);
        }
        assert_eq!(Time::parse("2013-02-01T18:35:47Z").unwrap().nanos, 0);
        assert_eq!((Time { seconds: FIRST, nanos: 0 }).to_string(), "0000-01-01T00:00:00.000000000Z");
        assert_eq!((Time { seconds: i64::MAX, nanos: 0 }).to_string(), "9999-12-31T23:59:59.000000000Z");
    }

    #[test]
    fn every_day_for_a_thousand_years() {
        for d in -200_000..200_000 {
            let (y, m, day) = date(d);
            assert_eq!(days(y, m, day), d);
        }
    }

    #[test]
    fn nonsense() {
        for bad in ["", "Z", "2013-02-01", "2013-13-01T00:00:00Z", "2013-02-01T24:00:00Z", "2013-02-01T00:00:00.1234567890Z", "+013-02-01T00:00:00Z", "a-b-cTd:e:fZ"] {
            assert_eq!(Time::parse(bad), None, "{bad}");
        }
    }
}
