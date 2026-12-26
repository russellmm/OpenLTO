// The day of this build, for the build scripts of the crates that show it. The scripts in `tools` say which day it is here, so that
// everything in one build has the same. Otherwise it's today, in UTC.

/// Year, month and day.
fn built() -> [i64; 3] {
    println!("cargo:rerun-if-env-changed=OPENLTO_BUILT");
    if let Ok(day) = std::env::var("OPENLTO_BUILT") {
        let parts: Vec<i64> = day.split('-').filter_map(|p| p.parse().ok()).collect();
        return match parts[..] {
            [y @ 2000..=9999, m @ 1..=12, d @ 1..=31] => [y, m, d],
            _ => panic!("OPENLTO_BUILT has to be a day such as 2026-01-31, not {day}"),
        };
    }
    let seconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    // Days since March 1 of the year 0, so that a leap day is always the last day of a year.
    let days = seconds / 86400 + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let (d, m) = (day - (153 * month + 2) / 5 + 1, if month < 10 { month + 3 } else { month - 9 });
    [era * 400 + year + i64::from(m <= 2), m, d]
}
