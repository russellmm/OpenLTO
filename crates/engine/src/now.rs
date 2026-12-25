//! Times by the clock on the wall. Tapes and disks count in UTC.

use openlto_ltfs::Time;

/// Now, as in `2026-12-23 16.05.12`, for names of folders. No colons, because no system but Linux takes them in names.
pub fn stamp() -> String {
    let [y, mo, d, h, mi, s] = local(Time::now());
    format!("{y:04}-{mo:02}-{d:02} {h:02}.{mi:02}.{s:02}")
}

/// Year, month, day, hour, minute and second.
#[cfg(windows)]
pub fn local(t: Time) -> [u32; 6] {
    use windows_sys::Win32::{Foundation::FILETIME, System::Time::*};
    // Windows counts in tenths of a microsecond, from 1601.
    let ticks = (t.seconds.saturating_add(11_644_473_600).max(0) as u64).saturating_mul(10_000_000);
    let ticks = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut t) = unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
    unsafe {
        FileTimeToSystemTime(&ticks, &mut utc);
        SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut t);
    }
    [t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond].map(u32::from)
}

/// Year, month, day, hour, minute and second.
#[cfg(unix)]
pub fn local(t: Time) -> [u32; 6] {
    let mut l: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t.seconds, &mut l) };
    [l.tm_year + 1900, l.tm_mon + 1, l.tm_mday, l.tm_hour, l.tm_min, l.tm_sec].map(|n| n as u32)
}

/// When a day such as `2020-01-31` begins here.
pub fn midnight(day: &str) -> Option<Time> {
    Some(from_local(Time::parse(&format!("{day}T00:00:00Z"))?.seconds))
}

/// From the clock on the wall, given as if it were UTC.
pub fn from_local(seconds: i64) -> Time {
    let mut t = Time { seconds, nanos: 0 };
    // The second round is for days close to a change of the clocks.
    for _ in 0..2 {
        let [y, mo, d, h, mi, s] = local(t);
        let Some(shown) = Time::parse(&format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z")) else { break };
        t.seconds += seconds - shown.seconds;
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_begin_at_midnight_here() {
        for (day, date) in [("2026-01-15", [2026, 1, 15]), ("2026-07-15", [2026, 7, 15]), ("1999-12-31", [1999, 12, 31])] {
            assert_eq!(local(midnight(day).unwrap()), [date[0], date[1], date[2], 0, 0, 0]);
        }
        assert_eq!(midnight("2026-13-01"), None);
    }
}
