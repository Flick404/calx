//! Dates and times. Dates are serial day numbers; see `crate::date`.

use super::{arg, func, num, Agg, EvalCtx, FnResult, FuncSpec, Operand, NONE, VOLATILE, XLFN};
use crate::date::{self, days_in_month, serial_to_ymd, ymd_to_serial};
use crate::input::text_to_number;
use crate::value::{ErrorKind, Value};

/// A date argument as a whole serial day.
fn day_arg(c: &EvalCtx, op: &Operand) -> Result<f64, ErrorKind> {
    let n = c.num(op)?.floor();
    if !(0.0..=date::MAX_SERIAL).contains(&n) {
        return Err(ErrorKind::Num);
    }
    Ok(n)
}

fn ymd(serial: f64) -> Result<(i64, u32, u32), ErrorKind> {
    serial_to_ymd(serial)
        .map(|(y, m, d)| (y as i64, m, d))
        .ok_or(ErrorKind::Num)
}

fn serial(y: i64, m: i64, d: i64) -> Result<f64, ErrorKind> {
    ymd_to_serial(y, m, d).ok_or(ErrorKind::Num)
}

fn date_fn(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let mut y = c.num(&a[0])?.trunc() as i64;
    let m = c.num(&a[1])?.trunc() as i64;
    let d = c.num(&a[2])?.trunc() as i64;
    if (0..1900).contains(&y) {
        y += 1900;
    }
    if !(0..10_000).contains(&y) {
        return Err(ErrorKind::Num);
    }
    num(serial(y, m, d)?)
}

fn time_fn(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (h, m, s) = (
        c.num(&a[0])?.trunc(),
        c.num(&a[1])?.trunc(),
        c.num(&a[2])?.trunc(),
    );
    let total = h * 3600.0 + m * 60.0 + s;
    if total < 0.0 || h > 32_767.0 || m > 32_767.0 || s > 32_767.0 {
        return Err(ErrorKind::Num);
    }
    num((total % 86_400.0) / 86_400.0)
}

fn today(c: &mut EvalCtx, _: &[Operand]) -> FnResult {
    num(c.wb.now().floor())
}

fn now(c: &mut EvalCtx, _: &[Operand]) -> FnResult {
    num(c.wb.now())
}

fn year(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(ymd(day_arg(c, &a[0])?)?.0 as f64)
}

fn month(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(ymd(day_arg(c, &a[0])?)?.1 as f64)
}

fn day(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(ymd(day_arg(c, &a[0])?)?.2 as f64)
}

fn time_parts(c: &EvalCtx, op: &Operand) -> Result<(u32, u32, u32), ErrorKind> {
    let n = c.num(op)?;
    if n < 0.0 {
        return Err(ErrorKind::Num);
    }
    let (h, m, s, _) = date::serial_to_hms(n);
    Ok((h, m, s))
}

fn hour(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(time_parts(c, &a[0])?.0 as f64)
}

fn minute(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(time_parts(c, &a[0])?.1 as f64)
}

fn second(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(time_parts(c, &a[0])?.2 as f64)
}

/// The weekday that numbering scheme `kind` treats as day one (1 = Sunday … 7 = Saturday),
/// and whether counting starts at zero.
fn week_start(kind: f64) -> Result<(u32, bool), ErrorKind> {
    Ok(match kind as i64 {
        1 | 17 => (1, false),
        2 | 11 => (2, false),
        3 => (2, true),
        12 => (3, false),
        13 => (4, false),
        14 => (5, false),
        15 => (6, false),
        16 => (7, false),
        _ => return Err(ErrorKind::Num),
    })
}

fn weekday(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = day_arg(c, &a[0])?;
    let (start, zero_based) = week_start(c.num_or(a, 1, 1.0)?.trunc())?;
    let wd = date::weekday(s);
    let n = (wd + 7 - start) % 7;
    num(if zero_based { n as f64 } else { n as f64 + 1.0 })
}

fn iso_week(s: f64) -> Result<f64, ErrorKind> {
    // ISO weeks start on Monday; week 1 holds the year's first Thursday.
    let monday_based = (date::weekday(s) + 5) % 7; // Monday = 0
    let thursday = s - monday_based as f64 + 3.0;
    let (y, _, _) = ymd(thursday)?;
    let jan1 = serial(y, 1, 1)?;
    Ok(((thursday - jan1) / 7.0).floor() + 1.0)
}

fn weeknum(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = day_arg(c, &a[0])?;
    let kind = c.num_or(a, 1, 1.0)?.trunc();
    if kind == 21.0 {
        return num(iso_week(s)?);
    }
    let (start, _) = week_start(kind)?;
    let (y, _, _) = ymd(s)?;
    let jan1 = serial(y, 1, 1)?;
    let offset = (date::weekday(jan1) + 7 - start) % 7;
    num(((s - jan1 + offset as f64) / 7.0).floor() + 1.0)
}

fn isoweeknum(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(iso_week(day_arg(c, &a[0])?)?)
}

/// Adds months to a date, clamping the day to the length of the new month.
fn add_months(s: f64, months: i64) -> Result<f64, ErrorKind> {
    let (y, m, d) = ymd(s)?;
    let total = y * 12 + (m as i64 - 1) + months;
    let (ny, nm) = (total.div_euclid(12), total.rem_euclid(12) as u32 + 1);
    let nd = d.min(days_in_month(ny, nm));
    serial(ny, nm as i64, nd as i64)
}

fn edate(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = day_arg(c, &a[0])?;
    num(add_months(s, c.num(&a[1])?.trunc() as i64)?)
}

fn eomonth(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = day_arg(c, &a[0])?;
    let (y, m, _) = ymd(s)?;
    let total = y * 12 + (m as i64 - 1) + c.num(&a[1])?.trunc() as i64;
    let (ny, nm) = (total.div_euclid(12), total.rem_euclid(12) as u32 + 1);
    num(serial(ny, nm as i64, days_in_month(ny, nm) as i64)?)
}

fn datedif(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (s, e) = (day_arg(c, &a[0])?, day_arg(c, &a[1])?);
    let unit = c.text(&a[2])?.to_ascii_uppercase();
    if s > e {
        return Err(ErrorKind::Num);
    }
    let (y1, m1, d1) = ymd(s)?;
    let (y2, m2, d2) = ymd(e)?;
    let whole_months = (y2 - y1) * 12 + (m2 as i64 - m1 as i64) - i64::from(d2 < d1);
    num(match unit.as_str() {
        "Y" => whole_months.div_euclid(12) as f64,
        "M" => whole_months as f64,
        "D" => e - s,
        "YM" => whole_months.rem_euclid(12) as f64,
        "MD" => {
            if d2 >= d1 {
                (d2 - d1) as f64
            } else {
                // Days since the same day of the previous month.
                let (py, pm) = if m2 == 1 { (y2 - 1, 12) } else { (y2, m2 - 1) };
                let anchor = serial(py, pm as i64, d1.min(days_in_month(py, pm)) as i64)?;
                e - anchor
            }
        }
        "YD" => {
            let mut anchor = serial(y2, m1 as i64, d1.min(days_in_month(y2, m1)) as i64)?;
            if anchor > e {
                anchor = serial(y2 - 1, m1 as i64, d1.min(days_in_month(y2 - 1, m1)) as i64)?;
            }
            e - anchor
        }
        _ => return Err(ErrorKind::Num),
    })
}

fn days(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(day_arg(c, &a[0])? - day_arg(c, &a[1])?)
}

fn days360_between(s: f64, e: f64, european: bool) -> Result<f64, ErrorKind> {
    let (y1, m1, mut d1) = ymd(s)?;
    let (y2, m2, mut d2) = ymd(e)?;
    if european {
        d1 = d1.min(30);
        d2 = d2.min(30);
    } else {
        let last1 = d1 == days_in_month(y1, m1);
        let last2 = d2 == days_in_month(y2, m2);
        if m1 == 2 && last1 && m2 == 2 && last2 {
            d2 = 30;
        }
        if m1 == 2 && last1 {
            d1 = 30;
        }
        if d2 == 31 && d1 >= 30 {
            d2 = 30;
        }
        if d1 == 31 {
            d1 = 30;
        }
    }
    Ok(((y2 - y1) * 360 + (m2 as i64 - m1 as i64) * 30 + (d2 as i64 - d1 as i64)) as f64)
}

fn days360(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (s, e) = (day_arg(c, &a[0])?, day_arg(c, &a[1])?);
    num(days360_between(s, e, c.truth_or(a, 2, false)?)?)
}

/// Which days of the week are days off; index 0 is Monday.
fn weekend_mask(c: &EvalCtx, op: Option<&Operand>) -> Result<[bool; 7], ErrorKind> {
    let Some(op) = op else {
        return Ok([false, false, false, false, false, true, true]);
    };
    match c.scalar(op) {
        Value::Text(s) => {
            if s.len() != 7 || !s.bytes().all(|b| b == b'0' || b == b'1') || &*s == "1111111" {
                return Err(ErrorKind::Value);
            }
            let mut mask = [false; 7];
            for (i, b) in s.bytes().enumerate() {
                mask[i] = b == b'1';
            }
            Ok(mask)
        }
        v => {
            let n = crate::eval::to_number(&v)?.trunc() as i64;
            let mut mask = [false; 7];
            match n {
                // 1 = Saturday+Sunday, 2 = Sunday+Monday, … 7 = Friday+Saturday.
                1..=7 => {
                    let first = ((n + 4) % 7) as usize;
                    mask[first] = true;
                    mask[(first + 1) % 7] = true;
                }
                // 11 = Sunday only, 12 = Monday only, … 17 = Saturday only.
                11..=17 => mask[((n - 11 + 6) % 7) as usize] = true,
                _ => return Err(ErrorKind::Num),
            }
            Ok(mask)
        }
    }
}

fn holiday_list(c: &EvalCtx, op: Option<&Operand>) -> Result<Vec<f64>, ErrorKind> {
    match op {
        None => Ok(Vec::new()),
        Some(op) => {
            let mut v: Vec<f64> = c
                .numbers(std::slice::from_ref(op), Agg::Numbers)?
                .iter()
                .map(|x| x.floor())
                .collect();
            v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            v.dedup();
            Ok(v)
        }
    }
}

fn is_working(s: f64, mask: &[bool; 7], holidays: &[f64]) -> bool {
    let monday_based = ((date::weekday(s) + 5) % 7) as usize;
    !mask[monday_based]
        && holidays
            .binary_search_by(|h| h.partial_cmp(&s).unwrap_or(std::cmp::Ordering::Equal))
            .is_err()
}

fn count_workdays(s: f64, e: f64, mask: &[bool; 7], holidays: &[f64]) -> f64 {
    let (lo, hi, sign) = if s <= e { (s, e, 1.0) } else { (e, s, -1.0) };
    let span = (hi - lo) as i64 + 1;
    let working_per_week = mask.iter().filter(|off| !**off).count() as i64;
    // Whole weeks in one step, then the remainder day by day.
    let weeks = span / 7;
    let mut n = weeks * working_per_week;
    let mut d = lo + (weeks * 7) as f64;
    while d <= hi {
        let monday_based = ((date::weekday(d) + 5) % 7) as usize;
        if !mask[monday_based] {
            n += 1;
        }
        d += 1.0;
    }
    for h in holidays {
        if *h >= lo && *h <= hi {
            let monday_based = ((date::weekday(*h) + 5) % 7) as usize;
            if !mask[monday_based] {
                n -= 1;
            }
        }
    }
    sign * n as f64
}

fn networkdays(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (s, e) = (day_arg(c, &a[0])?, day_arg(c, &a[1])?);
    let holidays = holiday_list(c, c.opt(a, 2))?;
    num(count_workdays(s, e, &weekend_mask(c, None)?, &holidays))
}

fn networkdays_intl(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (s, e) = (day_arg(c, &a[0])?, day_arg(c, &a[1])?);
    let mask = weekend_mask(c, c.opt(a, 2))?;
    let holidays = holiday_list(c, c.opt(a, 3))?;
    num(count_workdays(s, e, &mask, &holidays))
}

fn step_workdays(
    start: f64,
    days: f64,
    mask: &[bool; 7],
    holidays: &[f64],
) -> Result<f64, ErrorKind> {
    let mut d = start;
    let mut left = days.trunc().abs() as i64;
    let step = if days < 0.0 { -1.0 } else { 1.0 };
    let mut guard = 0u32;
    while left > 0 {
        d += step;
        if !(0.0..=date::MAX_SERIAL).contains(&d) {
            return Err(ErrorKind::Num);
        }
        if is_working(d, mask, holidays) {
            left -= 1;
        }
        guard += 1;
        if guard > 5_000_000 {
            return Err(ErrorKind::Num);
        }
    }
    Ok(d)
}

fn workday(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = day_arg(c, &a[0])?;
    let n = c.num(&a[1])?;
    let holidays = holiday_list(c, c.opt(a, 2))?;
    num(step_workdays(s, n, &weekend_mask(c, None)?, &holidays)?)
}

fn workday_intl(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = day_arg(c, &a[0])?;
    let n = c.num(&a[1])?;
    let mask = weekend_mask(c, c.opt(a, 2))?;
    let holidays = holiday_list(c, c.opt(a, 3))?;
    num(step_workdays(s, n, &mask, &holidays)?)
}

fn yearfrac(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (mut s, mut e) = (day_arg(c, &a[0])?, day_arg(c, &a[1])?);
    let basis = c.num_or(a, 2, 0.0)?.trunc();
    if s > e {
        std::mem::swap(&mut s, &mut e);
    }
    num(match basis as i64 {
        0 => days360_between(s, e, false)? / 360.0,
        1 => {
            let (y1, m1, d1) = ymd(s)?;
            let (y2, m2, d2) = ymd(e)?;
            let within_a_year = y1 == y2 || (y2 == y1 + 1 && (m2, d2) <= (m1, d1));
            let year_length = if within_a_year {
                // One year or less: a leap day inside the span makes it a 366-day year.
                let leap_day_inside = if y1 == y2 {
                    date::is_leap_year(y1)
                } else {
                    (date::is_leap_year(y1) && (m1, d1) <= (2, 29))
                        || (date::is_leap_year(y2) && (m2, d2) >= (2, 29))
                };
                if leap_day_inside {
                    366.0
                } else {
                    365.0
                }
            } else {
                // Longer spans: the average length of the calendar years touched.
                let years = (y2 - y1 + 1) as f64;
                (serial(y2 + 1, 1, 1)? - serial(y1, 1, 1)?) / years
            };
            (e - s) / year_length
        }
        2 => (e - s) / 360.0,
        3 => (e - s) / 365.0,
        4 => days360_between(s, e, true)? / 360.0,
        _ => return Err(ErrorKind::Num),
    })
}

fn datevalue(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    match text_to_number(&s) {
        Some((n, Some(_))) if n >= 1.0 => num(n.floor()),
        _ => Err(ErrorKind::Value),
    }
}

fn timevalue(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    match text_to_number(&s) {
        Some((n, Some(_))) => num(n - n.floor()),
        _ => Err(ErrorKind::Value),
    }
}

pub(crate) static FUNCS: &[FuncSpec] = &[
    func!(
        "DATE",
        3,
        3,
        NONE,
        0,
        DateTime,
        date_fn,
        "DATE(year, month, day)",
        "Builds a date from a year, a month and a day."
    ),
    func!(
        "TIME",
        3,
        3,
        NONE,
        0,
        DateTime,
        time_fn,
        "TIME(hour, minute, second)",
        "Builds a time of day from hours, minutes and seconds."
    ),
    func!(
        "TODAY",
        0,
        0,
        NONE,
        VOLATILE,
        DateTime,
        today,
        "TODAY()",
        "Gives today's date."
    ),
    func!(
        "NOW",
        0,
        0,
        NONE,
        VOLATILE,
        DateTime,
        now,
        "NOW()",
        "Gives the current date and time."
    ),
    func!(
        "YEAR",
        1,
        1,
        NONE,
        0,
        DateTime,
        year,
        "YEAR(date)",
        "Gives the year of a date."
    ),
    func!(
        "MONTH",
        1,
        1,
        NONE,
        0,
        DateTime,
        month,
        "MONTH(date)",
        "Gives the month of a date, 1 to 12."
    ),
    func!(
        "DAY",
        1,
        1,
        NONE,
        0,
        DateTime,
        day,
        "DAY(date)",
        "Gives the day of the month of a date."
    ),
    func!(
        "HOUR",
        1,
        1,
        NONE,
        0,
        DateTime,
        hour,
        "HOUR(time)",
        "Gives the hour of a time, 0 to 23."
    ),
    func!(
        "MINUTE",
        1,
        1,
        NONE,
        0,
        DateTime,
        minute,
        "MINUTE(time)",
        "Gives the minute of a time, 0 to 59."
    ),
    func!(
        "SECOND",
        1,
        1,
        NONE,
        0,
        DateTime,
        second,
        "SECOND(time)",
        "Gives the second of a time, 0 to 59."
    ),
    func!(
        "WEEKDAY",
        1,
        2,
        NONE,
        0,
        DateTime,
        weekday,
        "WEEKDAY(date, [type])",
        "Gives the day of the week as a number."
    ),
    func!(
        "WEEKNUM",
        1,
        2,
        NONE,
        0,
        DateTime,
        weeknum,
        "WEEKNUM(date, [type])",
        "Gives the week of the year a date falls in."
    ),
    func!(
        "ISOWEEKNUM",
        1,
        1,
        NONE,
        XLFN,
        DateTime,
        isoweeknum,
        "ISOWEEKNUM(date)",
        "Gives the ISO 8601 week number of a date."
    ),
    func!(
        "EDATE",
        2,
        2,
        NONE,
        0,
        DateTime,
        edate,
        "EDATE(start_date, months)",
        "Gives the date a number of months before or after a date."
    ),
    func!(
        "EOMONTH",
        2,
        2,
        NONE,
        0,
        DateTime,
        eomonth,
        "EOMONTH(start_date, months)",
        "Gives the last day of the month a number of months away."
    ),
    func!(
        "DATEDIF",
        3,
        3,
        NONE,
        0,
        DateTime,
        datedif,
        "DATEDIF(start_date, end_date, unit)",
        "Counts whole years, months or days between two dates."
    ),
    func!(
        "DAYS",
        2,
        2,
        NONE,
        XLFN,
        DateTime,
        days,
        "DAYS(end_date, start_date)",
        "Counts the days between two dates."
    ),
    func!(
        "DAYS360",
        2,
        3,
        NONE,
        0,
        DateTime,
        days360,
        "DAYS360(start_date, end_date, [european])",
        "Counts the days between two dates on a 360-day calendar."
    ),
    func!(
        "NETWORKDAYS",
        2,
        3,
        arg(2),
        0,
        DateTime,
        networkdays,
        "NETWORKDAYS(start_date, end_date, [holidays])",
        "Counts the working days between two dates."
    ),
    func!(
        "NETWORKDAYS.INTL",
        2,
        4,
        arg(3),
        XLFN,
        DateTime,
        networkdays_intl,
        "NETWORKDAYS.INTL(start_date, end_date, [weekend], [holidays])",
        "Counts the working days between two dates with a custom weekend."
    ),
    func!(
        "WORKDAY",
        2,
        3,
        arg(2),
        0,
        DateTime,
        workday,
        "WORKDAY(start_date, days, [holidays])",
        "Gives the date a number of working days away."
    ),
    func!(
        "WORKDAY.INTL",
        2,
        4,
        arg(3),
        XLFN,
        DateTime,
        workday_intl,
        "WORKDAY.INTL(start_date, days, [weekend], [holidays])",
        "Gives the date a number of working days away with a custom weekend."
    ),
    func!(
        "YEARFRAC",
        2,
        3,
        NONE,
        0,
        DateTime,
        yearfrac,
        "YEARFRAC(start_date, end_date, [basis])",
        "Gives the fraction of a year between two dates."
    ),
    func!(
        "DATEVALUE",
        1,
        1,
        NONE,
        0,
        DateTime,
        datevalue,
        "DATEVALUE(date_text)",
        "Converts a date written as text into a date."
    ),
    func!(
        "TIMEVALUE",
        1,
        1,
        NONE,
        0,
        DateTime,
        timevalue,
        "TIMEVALUE(time_text)",
        "Converts a time written as text into a time."
    ),
];
