//! Time stamps for `winglide.log` that say the date and the time zone.
//!
//! Until 16 Dec 2026 every line carried only a UTC clock time (`unix_now() % 86400`), so the log
//! could not be lined up with Windows' event logs or another app's log without guessing the day
//! and the zone. The disk log now writes local time with the date and the UTC offset
//! (`2026-12-16 11:41:52 +05:30`); the window shows the local clock time.
//!
//! Std only, so its tests run without the Windows build: `rustc --test src/log_stamp.rs`.

/// A calendar date and clock time, local or UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

/// Days since 1970-01-01 for a date in the proleptic Gregorian calendar.
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    // Howard Hinnant's days_from_civil.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = month as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The UTC date and time of a Unix time.
pub fn utc_civil(unix_secs: u64) -> Civil {
    let days = (unix_secs / 86_400) as i64;
    let secs = (unix_secs % 86_400) as u32;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    Civil {
        year,
        month,
        day,
        hour: secs / 3600,
        minute: (secs % 3600) / 60,
        second: secs % 60,
    }
}

/// Local time minus UTC, in minutes, rounded to the nearest quarter hour (the two clocks are read
/// a moment apart, and every real zone offset is a whole quarter hour).
pub fn offset_minutes(local: &Civil, utc_unix_secs: u64) -> i32 {
    let local_secs = days_from_civil(local.year, local.month, local.day) * 86_400
        + local.hour as i64 * 3600
        + local.minute as i64 * 60
        + local.second as i64;
    let diff_secs = local_secs - utc_unix_secs as i64;
    let quarters = (diff_secs as f64 / 900.0).round() as i64;
    (quarters * 15) as i32
}

/// `2026-12-16 11:41:52 +05:30`, for the disk log.
pub fn disk_stamp(local: &Civil, offset_min: i32) -> String {
    let sign = if offset_min < 0 { '-' } else { '+' };
    let off = offset_min.unsigned_abs();
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02} {sign}{:02}:{:02}",
        local.year,
        local.month,
        local.day,
        local.hour,
        local.minute,
        local.second,
        off / 60,
        off % 60
    )
}

/// `11:41:52`, for the window's log.
pub fn ui_stamp(local: &Civil) -> String {
    format!("{:02}:{:02}:{:02}", local.hour, local.minute, local.second)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-16 00:00:00 UTC.
    const DEC16_UTC: u64 = 1_797_379_200;

    fn civil(year: i64, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> Civil {
        Civil { year, month, day, hour, minute, second }
    }

    #[test]
    fn days_are_counted_from_1970() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(days_from_civil(2026, 12, 16) * 86_400, DEC16_UTC as i64);
        assert_eq!(days_from_civil(1969, 12, 31), -1);
    }

    #[test]
    fn utc_civil_reads_back_a_unix_time() {
        // A line of WinGlide's helper log: [1797400337] = 05:52:17 UTC = 11:22:17 IST.
        assert_eq!(utc_civil(1_797_400_337), civil(2026, 12, 16, 5, 52, 17));
        assert_eq!(utc_civil(0), civil(1970, 1, 1, 0, 0, 0));
        assert_eq!(utc_civil(951_782_400), civil(2000, 2, 29, 0, 0, 0));
    }

    #[test]
    fn india_is_five_and_a_half_hours_ahead() {
        let utc = DEC16_UTC + 6 * 3600 + 11 * 60 + 52;
        assert_eq!(offset_minutes(&civil(2026, 12, 16, 11, 41, 52), utc), 330);
        // The local clock read a second later still gives the zone.
        assert_eq!(offset_minutes(&civil(2026, 12, 16, 11, 41, 53), utc), 330);
    }

    #[test]
    fn a_zone_behind_utc_can_be_on_the_day_before() {
        assert_eq!(offset_minutes(&civil(2026, 12, 15, 19, 0, 0), DEC16_UTC), -300);
    }

    #[test]
    fn the_disk_stamp_has_the_date_and_the_zone() {
        let t = civil(2026, 12, 16, 11, 41, 52);
        assert_eq!(disk_stamp(&t, 330), "2026-12-16 11:41:52 +05:30");
        assert_eq!(disk_stamp(&civil(2026, 1, 2, 3, 4, 5), -300), "2026-01-02 03:04:05 -05:00");
        assert_eq!(disk_stamp(&t, 0), "2026-12-16 11:41:52 +00:00");
        assert_eq!(disk_stamp(&t, 345), "2026-12-16 11:41:52 +05:45");
    }

    #[test]
    fn the_window_shows_the_local_clock() {
        assert_eq!(ui_stamp(&civil(2026, 12, 16, 9, 5, 7)), "09:05:07");
    }
}
