//! Interpreting what a user types into a cell.
//!
//! Calx only converts text to a date when the text is unambiguously a
//! date with a year. `1/2`, `MARCH1` and `SEPT2` stay exactly as typed.

use crate::date;
use crate::value::{ErrorKind, Value};

/// A typed-in constant, with the number format it implies (if any).
#[derive(Clone, Debug, PartialEq)]
pub struct Literal {
    pub value: Value,
    pub format: Option<String>,
}

/// Interprets text typed into a cell that is not a formula.
pub fn parse_literal(text: &str) -> Literal {
    if text.is_empty() {
        return Literal {
            value: Value::Empty,
            format: None,
        };
    }
    if let Some(rest) = text.strip_prefix('\'') {
        return Literal {
            value: Value::text(rest),
            format: None,
        };
    }
    let t = text.trim();
    if t.eq_ignore_ascii_case("true") {
        return Literal {
            value: Value::Bool(true),
            format: None,
        };
    }
    if t.eq_ignore_ascii_case("false") {
        return Literal {
            value: Value::Bool(false),
            format: None,
        };
    }
    if t.starts_with('#') {
        if let Some(e) = ErrorKind::parse(t) {
            return Literal {
                value: Value::Error(e),
                format: None,
            };
        }
    }
    match text_to_number(t) {
        Some((n, format)) => Literal {
            value: Value::Number(n),
            format,
        },
        None => Literal {
            value: Value::text(text),
            format: None,
        },
    }
}

/// Converts text to a number the way arithmetic on text does: plain
/// numbers, `1,234.5`, `50%`, `$5`, `(12)`, dates and times. The second
/// value is the number format the text implies.
pub fn text_to_number(text: &str) -> Option<(f64, Option<String>)> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if let Some(r) = parse_plain_number(t) {
        return Some(r);
    }
    parse_date_time(t).map(|(n, f)| (n, Some(f)))
}

fn parse_plain_number(t: &str) -> Option<(f64, Option<String>)> {
    let mut s = t;
    let mut negative = false;
    let mut currency: Option<char> = None;
    let mut percent = false;

    if s.len() >= 2 && s.starts_with('(') && s.ends_with(')') {
        negative = true;
        s = s[1..s.len() - 1].trim();
    }
    if let Some(rest) = s.strip_prefix('-') {
        if negative {
            return None;
        }
        negative = true;
        s = rest.trim_start();
    } else if let Some(rest) = s.strip_prefix('+') {
        s = rest.trim_start();
    }
    for sym in ['$', '€', '£', '¥'] {
        if let Some(rest) = s.strip_prefix(sym) {
            currency = Some(sym);
            s = rest.trim_start();
            break;
        }
        if let Some(rest) = s.strip_suffix(sym) {
            currency = Some(sym);
            s = rest.trim_end();
            break;
        }
    }
    if currency.is_some() {
        // A sign may follow the currency symbol: `$-5`.
        if let Some(rest) = s.strip_prefix('-') {
            if negative {
                return None;
            }
            negative = true;
            s = rest;
        }
    }
    if let Some(rest) = s.strip_suffix('%') {
        percent = true;
        s = rest.trim_end();
    }

    // Mantissa and exponent.
    let (mantissa, exponent) = match s.find(['e', 'E']) {
        Some(p) => (&s[..p], Some(&s[p + 1..])),
        None => (s, None),
    };
    if let Some(e) = exponent {
        let digits = e.strip_prefix(['+', '-']).unwrap_or(e);
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (mantissa, None),
    };
    if int_part.is_empty() && frac_part.is_none_or(str::is_empty) {
        return None;
    }
    if let Some(f) = frac_part {
        if !f.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
    }
    let grouped = int_part.contains(',');
    if grouped {
        let mut groups = int_part.split(',');
        let first = groups.next()?;
        if first.is_empty() || first.len() > 3 || !first.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        for g in groups {
            if g.len() != 3 || !g.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
        }
    } else if !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }

    let mut clean = String::with_capacity(s.len());
    clean.extend(int_part.chars().filter(|c| *c != ','));
    if clean.is_empty() {
        clean.push('0');
    }
    if let Some(f) = frac_part {
        clean.push('.');
        clean.push_str(if f.is_empty() { "0" } else { f });
    }
    if let Some(e) = exponent {
        clean.push('e');
        clean.push_str(e);
    }
    let mut n: f64 = clean.parse().ok()?;
    if !n.is_finite() {
        return None;
    }
    if percent {
        n /= 100.0;
    }
    if negative {
        n = -n;
    }
    let decimals = frac_part.map(|f| f.len()).unwrap_or(0);
    let format = if percent {
        Some(if decimals > 0 {
            "0.00%".to_string()
        } else {
            "0%".to_string()
        })
    } else if let Some(sym) = currency {
        Some(if sym == '$' {
            "$#,##0.00".to_string()
        } else {
            format!("[${sym}]#,##0.00")
        })
    } else if grouped {
        Some(if decimals > 0 {
            "#,##0.00".to_string()
        } else {
            "#,##0".to_string()
        })
    } else {
        None
    };
    Some((n, format))
}

fn month_from_name(s: &str) -> Option<u32> {
    let lower = s.to_ascii_lowercase();
    if lower.len() < 3 {
        return None;
    }
    date::MONTH_NAMES
        .iter()
        .position(|m| {
            let m = m.to_ascii_lowercase();
            m == lower
                || (lower.len() == 3 && m.starts_with(&lower))
                || (lower == "sept" && m == "september")
        })
        .map(|p| p as u32 + 1)
}

fn expand_year(y: i64, digits: usize) -> Option<i64> {
    match digits {
        4 => Some(y),
        2 => Some(if y < 30 { 2000 + y } else { 1900 + y }),
        _ => None,
    }
}

fn valid_date(y: i64, m: u32, d: u32) -> Option<f64> {
    if !(1900..=9999).contains(&y)
        || !(1..=12).contains(&m)
        || d < 1
        || d > date::days_in_month(y, m)
    {
        return None;
    }
    date::ymd_to_serial(y, m as i64, d as i64)
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

/// Parses a date. Returns the serial number and a matching format.
fn parse_date(s: &str) -> Option<(f64, &'static str)> {
    let s = s.trim();
    // Numeric forms: yyyy-mm-dd, yyyy/mm/dd, m/d/yyyy, m-d-yyyy.
    for sep in ['-', '/'] {
        let parts: Vec<&str> = s.split(sep).collect();
        if parts.len() == 3 && parts.iter().all(|p| all_digits(p)) {
            let nums: Vec<i64> = parts.iter().filter_map(|p| p.parse().ok()).collect();
            if nums.len() != 3 {
                return None;
            }
            if parts[0].len() == 4 {
                let serial = valid_date(nums[0], nums[1] as u32, nums[2] as u32)?;
                return Some((
                    serial,
                    if sep == '-' {
                        "yyyy-mm-dd"
                    } else {
                        "yyyy/mm/dd"
                    },
                ));
            }
            if parts[0].len() <= 2 && parts[1].len() <= 2 {
                let y = expand_year(nums[2], parts[2].len())?;
                let serial = valid_date(y, nums[0] as u32, nums[1] as u32)?;
                return Some((serial, "m/d/yyyy"));
            }
            return None;
        }
    }
    // Forms with a month name.
    let tokens: Vec<&str> = s
        .split([' ', '-', ',', '/'])
        .filter(|t| !t.is_empty())
        .collect();
    match tokens.as_slice() {
        // 15-Jan-2024, 15 January 2024
        [d, m, y] if all_digits(d) && all_digits(y) => {
            let month = month_from_name(m)?;
            let year = expand_year(y.parse().ok()?, y.len())?;
            let serial = valid_date(year, month, d.parse().ok()?)?;
            Some((serial, "d-mmm-yy"))
        }
        // Jan 15, 2024
        [m, d, y] if all_digits(d) && all_digits(y) => {
            let month = month_from_name(m)?;
            let year = expand_year(y.parse().ok()?, 4.min(y.len()).max(y.len()))?;
            let serial = valid_date(year, month, d.parse().ok()?)?;
            Some((serial, "mmm d, yyyy"))
        }
        // Jan 2024
        [m, y] if all_digits(y) && y.len() == 4 => {
            let month = month_from_name(m)?;
            let serial = valid_date(y.parse().ok()?, month, 1)?;
            Some((serial, "mmm yyyy"))
        }
        _ => None,
    }
}

/// Parses a time of day (or a duration such as `36:00`) into a fraction of a day.
fn parse_time(s: &str) -> Option<(f64, &'static str)> {
    let s = s.trim();
    let lower = s.to_ascii_lowercase();
    let (body, meridiem) = if let Some(b) = lower.strip_suffix("am") {
        (b.trim_end(), Some(false))
    } else if let Some(b) = lower.strip_suffix("pm") {
        (b.trim_end(), Some(true))
    } else if let Some(b) = lower.strip_suffix(" a") {
        (b.trim_end(), Some(false))
    } else if let Some(b) = lower.strip_suffix(" p") {
        (b.trim_end(), Some(true))
    } else {
        (lower.as_str(), None)
    };
    let parts: Vec<&str> = body.split(':').collect();
    if parts.len() < 2 && meridiem.is_none() {
        return None;
    }
    if parts.len() > 3 || parts.is_empty() {
        return None;
    }
    if !all_digits(parts[0]) || parts[0].len() > 4 {
        return None;
    }
    let mut h: f64 = parts[0].parse().ok()?;
    let mut m = 0.0;
    let mut sec = 0.0;
    let mut has_seconds = false;
    if parts.len() >= 2 {
        if !all_digits(parts[1]) || parts[1].len() > 2 {
            return None;
        }
        m = parts[1].parse().ok()?;
        if m >= 60.0 {
            return None;
        }
    }
    if parts.len() == 3 {
        let (whole, frac) = match parts[2].split_once('.') {
            Some((w, f)) => (w, Some(f)),
            None => (parts[2], None),
        };
        if !all_digits(whole) || whole.len() > 2 || frac.is_some_and(|f| !all_digits(f)) {
            return None;
        }
        sec = parts[2].parse().ok()?;
        if sec >= 60.0 {
            return None;
        }
        has_seconds = true;
    }
    match meridiem {
        Some(pm) => {
            if !(1.0..=12.0).contains(&h) {
                return None;
            }
            if h == 12.0 {
                h = 0.0;
            }
            if pm {
                h += 12.0;
            }
        }
        None => {
            if h >= 24.0 {
                // A duration rather than a time of day.
                let v = (h * 3600.0 + m * 60.0 + sec) / 86_400.0;
                return Some((v, "[h]:mm:ss"));
            }
        }
    }
    let v = (h * 3600.0 + m * 60.0 + sec) / 86_400.0;
    let fmt = match (meridiem.is_some(), has_seconds) {
        (true, true) => "h:mm:ss AM/PM",
        (true, false) => "h:mm AM/PM",
        (false, true) => "h:mm:ss",
        (false, false) => "h:mm",
    };
    Some((v, fmt))
}

fn parse_date_time(s: &str) -> Option<(f64, String)> {
    if !s.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    if let Some((v, f)) = parse_time(s) {
        return Some((v, f.to_string()));
    }
    if let Some((v, f)) = parse_date(s) {
        return Some((v, f.to_string()));
    }
    // A date followed by a time, separated by a space or a `T`.
    for (i, c) in s.char_indices() {
        if c != ' ' && c != 'T' {
            continue;
        }
        let (left, right) = (&s[..i], &s[i + 1..]);
        if let (Some((d, df)), Some((t, tf))) = (parse_date(left), parse_time(right)) {
            if tf == "[h]:mm:ss" {
                return None;
            }
            return Some((d + t, format!("{df} {tf}")));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn num(s: &str) -> Option<f64> {
        text_to_number(s).map(|r| r.0)
    }

    fn fmt(s: &str) -> Option<String> {
        text_to_number(s).and_then(|r| r.1)
    }

    #[test]
    fn plain_numbers() {
        assert_eq!(num("42"), Some(42.0));
        assert_eq!(num(" -1.5 "), Some(-1.5));
        assert_eq!(num("+7"), Some(7.0));
        assert_eq!(num(".5"), Some(0.5));
        assert_eq!(num("5."), Some(5.0));
        assert_eq!(num("1e3"), Some(1000.0));
        assert_eq!(num("1.5E-2"), Some(0.015));
        assert_eq!(num("1,234.5"), Some(1234.5));
        assert_eq!(num("1,234,567"), Some(1_234_567.0));
        assert_eq!(num("(12)"), Some(-12.0));
        assert_eq!(num("50%"), Some(0.5));
        assert_eq!(num("$1,000"), Some(1000.0));
        assert_eq!(num("-$5.25"), Some(-5.25));
        assert_eq!(num("€9"), Some(9.0));
        assert_eq!(fmt("50%").as_deref(), Some("0%"));
        assert_eq!(fmt("12.5%").as_deref(), Some("0.00%"));
        assert_eq!(fmt("$5").as_deref(), Some("$#,##0.00"));
        assert_eq!(fmt("1,234").as_deref(), Some("#,##0"));
        assert_eq!(fmt("42"), None);
    }

    #[test]
    fn things_that_are_not_numbers() {
        for s in [
            "", "abc", "1,23", "12,3456", "1e", "e5", "--1", "1.2.3", "inf", "NaN", "0x10", "1 2",
            ".",
        ] {
            assert_eq!(num(s), None, "{s:?}");
        }
    }

    #[test]
    fn dates_need_a_year() {
        assert_eq!(num("2024-02-29"), Some(45_351.0));
        assert_eq!(num("2/29/2024"), Some(45_351.0));
        assert_eq!(num("2/29/24"), Some(45_351.0));
        assert_eq!(num("29-Feb-2024"), Some(45_351.0));
        assert_eq!(num("Feb 29, 2024"), Some(45_351.0));
        assert_eq!(num("February 29, 2024"), Some(45_351.0));
        assert_eq!(num("Feb 2024"), Some(45_323.0));
        assert_eq!(fmt("2024-02-29").as_deref(), Some("yyyy-mm-dd"));
        assert_eq!(fmt("2/29/2024").as_deref(), Some("m/d/yyyy"));
        // Ambiguous or impossible: left alone.
        for s in [
            "1/2",
            "3-4",
            "MARCH1",
            "SEPT2",
            "OCT4",
            "2023-02-29",
            "13/45/2024",
            "Jan 5",
        ] {
            assert_eq!(num(s), None, "{s:?}");
        }
    }

    #[test]
    fn times() {
        assert_eq!(num("12:00"), Some(0.5));
        assert_eq!(num("6:00 PM"), Some(0.75));
        assert_eq!(num("12:00 AM"), Some(0.0));
        assert_eq!(num("18:00:00"), Some(0.75));
        assert_eq!(num("36:00"), Some(1.5));
        assert_eq!(fmt("6:30 pm").as_deref(), Some("h:mm AM/PM"));
        assert_eq!(num("2024-02-29 18:00"), Some(45_351.75));
        assert_eq!(num("2024-02-29T06:00:00"), Some(45_351.25));
        assert_eq!(fmt("2024-02-29 18:00").as_deref(), Some("yyyy-mm-dd h:mm"));
        assert_eq!(num("25:61"), None);
        assert_eq!(num("13:00 PM"), None);
    }

    #[test]
    fn literals() {
        assert_eq!(parse_literal("").value, Value::Empty);
        assert_eq!(parse_literal("hello").value, Value::text("hello"));
        assert_eq!(parse_literal("'123").value, Value::text("123"));
        assert_eq!(parse_literal("TRUE").value, Value::Bool(true));
        assert_eq!(parse_literal("false").value, Value::Bool(false));
        assert_eq!(parse_literal("#N/A").value, Value::Error(ErrorKind::NA));
        assert_eq!(parse_literal("12.5").value, Value::Number(12.5));
        assert_eq!(parse_literal(" padded ").value, Value::text(" padded "));
    }
}
