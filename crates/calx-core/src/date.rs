//! Serial dates.
//!
//! Dates are stored as day counts, the way .xlsx files store them: day 1 is
//! 1 January 1900 and the time of day is the fractional part. The format
//! inherits a historical quirk: it counts a 29 February 1900 that never
//! existed (serial 60). Calx keeps the quirk so that files round-trip.

/// The serial number of 31 December 9999, the last supported date.
pub const MAX_SERIAL: f64 = 2_958_465.0;

pub const MONTH_NAMES: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

pub const DAY_NAMES: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

pub fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

pub fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if is_leap_year(y) {
                29
            } else {
                28
            }
        }
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian date.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The inverse of [`days_from_civil`].
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

const EPOCH_OFFSET: i64 = 25_569; // serial number of 1970-01-01

/// Serial number of a calendar date. Months and days outside their normal
/// range roll over (`month 13` is January of the next year, `day 0` is the
/// last day of the previous month). Returns `None` outside 1900..=9999.
pub fn ymd_to_serial(y: i64, m: i64, d: i64) -> Option<f64> {
    let months = y.checked_mul(12)?.checked_add(m - 1)?;
    let y = months.div_euclid(12);
    let m = months.rem_euclid(12) as u32 + 1;
    if !(1899..=10_000).contains(&y) {
        return None;
    }
    // The first of a month is unambiguous. 1900-03-01 is day -25508 since
    // 1970; earlier dates sit one lower because of the phantom leap day.
    let first = days_from_civil(y, m, 1);
    let first = if first >= -25_508 {
        first + EPOCH_OFFSET
    } else {
        first + EPOCH_OFFSET - 1
    };
    // Adding the day in serial space makes `1900-02-29` serial 60.
    let serial = first.checked_add(d - 1)?;
    if serial < 0 || serial as f64 > MAX_SERIAL {
        return None;
    }
    Some(serial as f64)
}

/// Calendar date for a serial number. Serial 60 reports the phantom
/// `1900-02-29`; serial 0 reports `1900-01-00`.
pub fn serial_to_ymd(serial: f64) -> Option<(i32, u32, u32)> {
    if !(0.0..MAX_SERIAL + 1.0).contains(&serial) {
        return None;
    }
    let day = serial.floor() as i64;
    if day == 60 {
        return Some((1900, 2, 29));
    }
    if day == 0 {
        return Some((1900, 1, 0));
    }
    let days = if day > 60 {
        day - EPOCH_OFFSET
    } else {
        day - EPOCH_OFFSET + 1
    };
    let (y, m, d) = civil_from_days(days);
    Some((y as i32, m, d))
}

/// Hours, minutes and seconds of the time-of-day part, rounded to the nearest second.
/// The fourth value is the number of whole days carried by the rounding (0 or 1).
pub fn serial_to_hms(serial: f64) -> (u32, u32, u32, u32) {
    let frac = serial - serial.floor();
    let total = (frac * 86_400.0).round() as u32;
    if total >= 86_400 {
        (0, 0, 0, 1)
    } else {
        (total / 3600, (total / 60) % 60, total % 60, 0)
    }
}

/// Day of the week, 1 = Sunday … 7 = Saturday.
pub fn weekday(serial: f64) -> u32 {
    let day = serial.floor() as i64;
    ((day - 1).rem_euclid(7) + 1) as u32
}

/// Serial number for a Unix timestamp in seconds, plus an offset from UTC in seconds.
pub fn unix_to_serial(unix_seconds: f64, utc_offset_seconds: f64) -> f64 {
    (unix_seconds + utc_offset_seconds) / 86_400.0 + EPOCH_OFFSET as f64
}

/// The current time (UTC) as a serial number. Returns 0 where no clock is available.
pub fn now_utc() -> f64 {
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::time::{SystemTime, UNIX_EPOCH};
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(d) => unix_to_serial(d.as_secs_f64(), 0.0),
            Err(_) => 0.0,
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serials_match_the_xlsx_date_system() {
        assert_eq!(ymd_to_serial(1900, 1, 1), Some(1.0));
        assert_eq!(ymd_to_serial(1900, 2, 28), Some(59.0));
        assert_eq!(ymd_to_serial(1900, 2, 29), Some(60.0));
        assert_eq!(ymd_to_serial(1900, 3, 1), Some(61.0));
        assert_eq!(ymd_to_serial(1970, 1, 1), Some(25_569.0));
        assert_eq!(ymd_to_serial(2000, 1, 1), Some(36_526.0));
        assert_eq!(ymd_to_serial(2024, 2, 29), Some(45_351.0));
        assert_eq!(ymd_to_serial(9999, 12, 31), Some(2_958_465.0));
        assert_eq!(ymd_to_serial(10_000, 1, 1), None);
    }

    #[test]
    fn serial_round_trip() {
        for serial in [
            1.0,
            59.0,
            61.0,
            366.0,
            25_569.0,
            36_526.0,
            45_351.0,
            2_958_465.0,
        ] {
            let (y, m, d) = serial_to_ymd(serial).unwrap();
            assert_eq!(
                ymd_to_serial(y as i64, m as i64, d as i64),
                Some(serial),
                "{serial}"
            );
        }
        assert_eq!(serial_to_ymd(60.0), Some((1900, 2, 29)));
        assert_eq!(serial_to_ymd(45_351.75), Some((2024, 2, 29)));
        assert_eq!(serial_to_ymd(-1.0), None);
    }

    #[test]
    fn overflowing_months_and_days_roll_over() {
        assert_eq!(ymd_to_serial(2023, 13, 1), ymd_to_serial(2024, 1, 1));
        assert_eq!(ymd_to_serial(2024, 3, 0), ymd_to_serial(2024, 2, 29));
        assert_eq!(ymd_to_serial(2024, 1, 32), ymd_to_serial(2024, 2, 1));
        assert_eq!(ymd_to_serial(2024, 0, 15), ymd_to_serial(2023, 12, 15));
    }

    #[test]
    fn weekdays_and_times() {
        assert_eq!(weekday(45_292.0), 2); // 2024-01-01 was a Monday
        assert_eq!(weekday(45_298.0), 1); // 2024-01-07 was a Sunday
        assert_eq!(serial_to_hms(0.5), (12, 0, 0, 0));
        assert_eq!(serial_to_hms(0.75 + 1.0 / 86_400.0), (18, 0, 1, 0));
        assert_eq!(serial_to_hms(0.999_999), (0, 0, 0, 1));
    }
}
