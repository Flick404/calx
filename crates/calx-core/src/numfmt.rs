//! Number formats: turning values into display text.
//!
//! Format codes use the notation .xlsx files store, e.g. `#,##0.00`,
//! `0.0%`, `yyyy-mm-dd`, `[Red]-0.00;0.00` or `0.00E+00`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::date;
use crate::style::Rgb;
use crate::value::Value;

/// Display text for a value, plus the colour the format asks for, if any.
#[derive(Clone, Debug, PartialEq)]
pub struct Formatted {
    pub text: String,
    pub color: Option<Rgb>,
}

impl Formatted {
    fn plain(text: impl Into<String>) -> Formatted {
        Formatted {
            text: text.into(),
            color: None,
        }
    }
}

/// A broad classification of a format code, used by the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatKind {
    General,
    Number,
    Percent,
    Scientific,
    Fraction,
    Date,
    Time,
    DateTime,
    Text,
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Lit(String),
    /// A digit placeholder: `0`, `#` or `?`.
    Digit(u8),
    Point,
    Comma,
    Percent,
    /// Exponent marker; `true` when the sign is always shown (`E+`).
    Exp(bool),
    Slash,
    At,
    General,
    Year(u8),
    Month(u8),
    Day(u8),
    Hour(u8),
    Minute(u8),
    Second(u8),
    FracSec(u8),
    /// `true` for `AM/PM`, `false` for `A/P`.
    AmPm(bool),
    /// Elapsed time such as `[h]`: the unit and the minimum number of digits.
    Elapsed(u8, u8),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    General,
    Number,
    Date,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Cmp {
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

#[derive(Clone, Debug)]
struct Section {
    toks: Vec<Tok>,
    color: Option<Rgb>,
    cond: Option<(Cmp, f64)>,
    kind: Kind,
}

impl Section {
    fn new() -> Section {
        Section {
            toks: Vec::new(),
            color: None,
            cond: None,
            kind: Kind::Number,
        }
    }

    fn lit(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        if let Some(Tok::Lit(prev)) = self.toks.last_mut() {
            prev.push_str(s);
        } else {
            self.toks.push(Tok::Lit(s.to_string()));
        }
    }
}

fn is_general(code: &str) -> bool {
    code.is_empty() || code.eq_ignore_ascii_case("general")
}

fn matches_at(chars: &[char], i: usize, word: &str) -> bool {
    let w: Vec<char> = word.chars().collect();
    i + w.len() <= chars.len()
        && chars[i..i + w.len()]
            .iter()
            .zip(&w)
            .all(|(a, b)| a.eq_ignore_ascii_case(b))
}

fn run_len(chars: &[char], i: usize) -> usize {
    let c = chars[i].to_ascii_lowercase();
    chars[i..]
        .iter()
        .take_while(|x| x.to_ascii_lowercase() == c)
        .count()
}

fn parse(code: &str) -> Vec<Section> {
    let chars: Vec<char> = code.chars().collect();
    let mut sections = Vec::new();
    let mut cur = Section::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            ';' => {
                sections.push(finish(cur));
                cur = Section::new();
                i += 1;
            }
            '"' => {
                let mut s = String::new();
                i += 1;
                while i < chars.len() && chars[i] != '"' {
                    s.push(chars[i]);
                    i += 1;
                }
                i += 1;
                cur.lit(&s);
            }
            '\\' => {
                if i + 1 < chars.len() {
                    cur.lit(&chars[i + 1].to_string());
                }
                i += 2;
            }
            '_' => {
                cur.lit(" ");
                i += 2;
            }
            '*' => i += 2,
            '[' => match chars[i..].iter().position(|&x| x == ']') {
                None => {
                    cur.lit("[");
                    i += 1;
                }
                Some(p) => {
                    let inner: String = chars[i + 1..i + p].iter().collect();
                    i += p + 1;
                    bracket(&mut cur, &inner);
                }
            },
            '0' | '#' | '?' => {
                cur.toks.push(Tok::Digit(c as u8));
                i += 1;
            }
            '.' => {
                cur.toks.push(Tok::Point);
                i += 1;
            }
            ',' => {
                cur.toks.push(Tok::Comma);
                i += 1;
            }
            '%' => {
                cur.toks.push(Tok::Percent);
                i += 1;
            }
            '/' => {
                cur.toks.push(Tok::Slash);
                i += 1;
            }
            '@' => {
                cur.toks.push(Tok::At);
                i += 1;
            }
            'E' | 'e' if i + 1 < chars.len() && (chars[i + 1] == '+' || chars[i + 1] == '-') => {
                cur.toks.push(Tok::Exp(chars[i + 1] == '+'));
                i += 2;
            }
            'G' | 'g' if matches_at(&chars, i, "general") => {
                cur.toks.push(Tok::General);
                i += 7;
            }
            'A' | 'a' if matches_at(&chars, i, "am/pm") => {
                cur.toks.push(Tok::AmPm(true));
                i += 5;
            }
            'A' | 'a' if matches_at(&chars, i, "a/p") => {
                cur.toks.push(Tok::AmPm(false));
                i += 3;
            }
            'y' | 'Y' | 'e' | 'E' => {
                let n = run_len(&chars, i);
                cur.toks.push(Tok::Year(if c.eq_ignore_ascii_case(&'e') {
                    4
                } else {
                    n.min(4) as u8
                }));
                i += n;
            }
            'm' | 'M' => {
                let n = run_len(&chars, i);
                cur.toks.push(Tok::Month(n.min(5) as u8));
                i += n;
            }
            'd' | 'D' => {
                let n = run_len(&chars, i);
                cur.toks.push(Tok::Day(n.min(4) as u8));
                i += n;
            }
            'h' | 'H' => {
                let n = run_len(&chars, i);
                cur.toks.push(Tok::Hour(n.min(2) as u8));
                i += n;
            }
            's' | 'S' => {
                let n = run_len(&chars, i);
                cur.toks.push(Tok::Second(n.min(2) as u8));
                i += n;
            }
            _ => {
                cur.lit(&c.to_string());
                i += 1;
            }
        }
    }
    sections.push(finish(cur));
    sections
}

fn bracket(sec: &mut Section, inner: &str) {
    let lower = inner.to_ascii_lowercase();
    if !lower.is_empty() {
        let first = lower.as_bytes()[0];
        if matches!(first, b'h' | b'm' | b's') && lower.bytes().all(|b| b == first) {
            sec.toks.push(Tok::Elapsed(first, lower.len().min(9) as u8));
            return;
        }
    }
    if let Some(rest) = inner.strip_prefix('$') {
        let symbol = rest.split('-').next().unwrap_or("");
        sec.lit(symbol);
        return;
    }
    if lower.starts_with(['<', '>', '=']) {
        let (op, rest) = if let Some(r) = lower.strip_prefix("<=") {
            (Cmp::Le, r)
        } else if let Some(r) = lower.strip_prefix(">=") {
            (Cmp::Ge, r)
        } else if let Some(r) = lower.strip_prefix("<>") {
            (Cmp::Ne, r)
        } else if let Some(r) = lower.strip_prefix('<') {
            (Cmp::Lt, r)
        } else if let Some(r) = lower.strip_prefix('>') {
            (Cmp::Gt, r)
        } else {
            (Cmp::Eq, &lower[1..])
        };
        if let Ok(n) = rest.trim().parse::<f64>() {
            sec.cond = Some((op, n));
        }
        return;
    }
    let color = match lower.as_str() {
        "black" | "color1" | "color 1" => Some(Rgb(0, 0, 0)),
        "white" | "color2" | "color 2" => Some(Rgb(255, 255, 255)),
        "red" | "color3" | "color 3" => Some(Rgb(220, 38, 38)),
        "green" | "color4" | "color 4" => Some(Rgb(22, 163, 74)),
        "blue" | "color5" | "color 5" => Some(Rgb(37, 99, 235)),
        "yellow" | "color6" | "color 6" => Some(Rgb(202, 138, 4)),
        "magenta" | "color7" | "color 7" => Some(Rgb(192, 38, 211)),
        "cyan" | "color8" | "color 8" => Some(Rgb(8, 145, 178)),
        _ => None,
    };
    if color.is_some() {
        sec.color = color;
    }
}

fn finish(mut sec: Section) -> Section {
    let is_date = sec.toks.iter().any(|t| {
        matches!(
            t,
            Tok::Year(_)
                | Tok::Month(_)
                | Tok::Day(_)
                | Tok::Hour(_)
                | Tok::Second(_)
                | Tok::AmPm(_)
                | Tok::Elapsed(..)
        )
    });
    let has_digit = sec.toks.iter().any(|t| matches!(t, Tok::Digit(_)));
    if is_date {
        sec.kind = Kind::Date;
        // `.0` after seconds is a fraction of a second.
        let mut toks: Vec<Tok> = Vec::with_capacity(sec.toks.len());
        let mut i = 0;
        let old = std::mem::take(&mut sec.toks);
        while i < old.len() {
            match &old[i] {
                Tok::Point
                    if matches!(old.get(i + 1), Some(Tok::Digit(b'0')))
                        && toks
                            .iter()
                            .rev()
                            .find(|t| !matches!(t, Tok::Lit(_)))
                            .is_some_and(|t| {
                                matches!(t, Tok::Second(_) | Tok::Elapsed(b's', _))
                            }) =>
                {
                    let mut n = 0;
                    while matches!(old.get(i + 1 + n), Some(Tok::Digit(b'0'))) {
                        n += 1;
                    }
                    toks.push(Tok::FracSec(n.min(3) as u8));
                    i += 1 + n;
                }
                Tok::Point => {
                    push_lit(&mut toks, ".");
                    i += 1;
                }
                Tok::Comma => {
                    push_lit(&mut toks, ",");
                    i += 1;
                }
                Tok::Slash => {
                    push_lit(&mut toks, "/");
                    i += 1;
                }
                Tok::Percent => {
                    push_lit(&mut toks, "%");
                    i += 1;
                }
                Tok::Digit(d) => {
                    push_lit(&mut toks, &(*d as char).to_string());
                    i += 1;
                }
                t => {
                    toks.push(t.clone());
                    i += 1;
                }
            }
        }
        // An `m` next to hours or seconds means minutes.
        let idx: Vec<usize> = (0..toks.len())
            .filter(|&k| !matches!(toks[k], Tok::Lit(_)))
            .collect();
        for (pos, &k) in idx.iter().enumerate() {
            if let Tok::Month(n) = toks[k] {
                if n > 2 {
                    continue;
                }
                let prev = pos.checked_sub(1).map(|p| &toks[idx[p]]);
                let next = idx.get(pos + 1).map(|&p| &toks[p]);
                let after_hour = matches!(prev, Some(Tok::Hour(_)) | Some(Tok::Elapsed(b'h', _)));
                let before_sec = matches!(next, Some(Tok::Second(_)));
                if after_hour || before_sec {
                    toks[k] = Tok::Minute(n);
                }
            }
        }
        sec.toks = toks;
    } else if has_digit {
        sec.kind = Kind::Number;
    } else if sec.toks.iter().any(|t| matches!(t, Tok::General)) {
        sec.kind = Kind::General;
    } else if sec.toks.iter().any(|t| matches!(t, Tok::At)) {
        sec.kind = Kind::Text;
    } else {
        sec.kind = Kind::Number;
    }
    sec
}

fn push_lit(toks: &mut Vec<Tok>, s: &str) {
    if let Some(Tok::Lit(prev)) = toks.last_mut() {
        prev.push_str(s);
    } else {
        toks.push(Tok::Lit(s.to_string()));
    }
}

thread_local! {
    static CACHE: RefCell<HashMap<String, Rc<Vec<Section>>>> = RefCell::new(HashMap::new());
}

fn sections(code: &str) -> Rc<Vec<Section>> {
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(s) = cache.get(code) {
            return s.clone();
        }
        if cache.len() > 2000 {
            cache.clear();
        }
        let parsed = Rc::new(parse(code));
        cache.insert(code.to_string(), parsed.clone());
        parsed
    })
}

/// Formats any value with a format code.
pub fn format_value(v: &Value, code: &str) -> Formatted {
    match v {
        Value::Empty => Formatted::plain(""),
        Value::Error(e) => Formatted::plain(e.as_str()),
        Value::Bool(b) => Formatted::plain(if *b { "TRUE" } else { "FALSE" }),
        Value::Array(a) => format_value(a.get(0, 0), code),
        Value::Text(s) => format_text(s, code),
        Value::Number(n) => format_number(*n, code),
    }
}

fn format_text(s: &str, code: &str) -> Formatted {
    if is_general(code) || code == "@" {
        return Formatted::plain(s);
    }
    let secs = sections(code);
    let sec = if secs.len() >= 4 {
        Some(&secs[3])
    } else if secs.len() == 1 && secs[0].kind == Kind::Text {
        Some(&secs[0])
    } else {
        None
    };
    match sec {
        None => Formatted::plain(s),
        Some(sec) => {
            let mut out = String::new();
            for t in &sec.toks {
                match t {
                    Tok::Lit(l) => out.push_str(l),
                    Tok::At => out.push_str(s),
                    _ => {}
                }
            }
            Formatted {
                text: out,
                color: sec.color,
            }
        }
    }
}

/// Formats a number with a format code.
pub fn format_number(n: f64, code: &str) -> Formatted {
    if !n.is_finite() {
        return Formatted::plain("#NUM!");
    }
    if is_general(code) {
        return Formatted::plain(format_general(n));
    }
    let secs = sections(code);
    let (sec, auto_minus) = pick_section(&secs, n);
    let text = match sec.kind {
        Kind::General => {
            let mut out = String::new();
            for t in &sec.toks {
                match t {
                    Tok::Lit(l) => out.push_str(l),
                    Tok::General => {
                        out.push_str(&format_general(if auto_minus { n } else { n.abs() }))
                    }
                    _ => {}
                }
            }
            out
        }
        Kind::Text => {
            // A text-only format shows numbers the way General would.
            let mut out = String::new();
            for t in &sec.toks {
                match t {
                    Tok::Lit(l) => out.push_str(l),
                    Tok::At => out.push_str(&format_general(n)),
                    _ => {}
                }
            }
            out
        }
        Kind::Date => render_date(sec, n),
        Kind::Number => render_number(sec, n.abs(), auto_minus && n < 0.0),
    };
    Formatted {
        text,
        color: sec.color,
    }
}

fn pick_section(secs: &[Section], n: f64) -> (&Section, bool) {
    let test = |c: (Cmp, f64)| match c.0 {
        Cmp::Lt => n < c.1,
        Cmp::Le => n <= c.1,
        Cmp::Gt => n > c.1,
        Cmp::Ge => n >= c.1,
        Cmp::Eq => n == c.1,
        Cmp::Ne => n != c.1,
    };
    if secs.iter().take(3).any(|s| s.cond.is_some()) {
        let numeric = &secs[..secs.len().min(3)];
        for s in numeric {
            match s.cond {
                Some(c) if test(c) => return (s, true),
                Some(_) => {}
                None => return (s, true),
            }
        }
        return (&numeric[numeric.len() - 1], true);
    }
    match secs.len() {
        1 => (&secs[0], true),
        2 => {
            if n < 0.0 {
                (&secs[1], false)
            } else {
                (&secs[0], true)
            }
        }
        _ => {
            if n > 0.0 {
                (&secs[0], true)
            } else if n < 0.0 {
                (&secs[1], false)
            } else {
                (&secs[2], true)
            }
        }
    }
}

/// Digits of a non-negative number in fixed notation, rounded half-up at
/// `decimals` places. Works on the 15 significant digits a spreadsheet
/// shows, so `1.005` rounds to `1.01` rather than `1.00`.
pub(crate) fn fixed_digits(x: f64, decimals: usize) -> (String, String) {
    if x == 0.0 || !x.is_finite() {
        return ("0".to_string(), "0".repeat(decimals));
    }
    let s = format!("{:.14e}", x);
    let (mant, exp) = s.split_once('e').unwrap_or((&s, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let digits: Vec<u8> = mant
        .bytes()
        .filter(u8::is_ascii_digit)
        .map(|b| b - b'0')
        .collect();
    let mut int: Vec<u8>;
    let mut frac: Vec<u8>;
    if exp >= 0 {
        let e = exp as usize;
        if e + 1 >= digits.len() {
            int = digits.clone();
            int.resize(e + 1, 0);
            frac = Vec::new();
        } else {
            int = digits[..=e].to_vec();
            frac = digits[e + 1..].to_vec();
        }
    } else {
        let lead = (-exp - 1) as usize;
        if lead > decimals + 1 {
            return ("0".to_string(), "0".repeat(decimals));
        }
        int = vec![0];
        frac = vec![0; lead];
        frac.extend_from_slice(&digits);
    }
    if frac.len() > decimals {
        let round_up = frac[decimals] >= 5;
        frac.truncate(decimals);
        if round_up {
            let mut carry = true;
            for d in frac.iter_mut().rev() {
                if *d == 9 {
                    *d = 0;
                } else {
                    *d += 1;
                    carry = false;
                    break;
                }
            }
            if carry {
                for d in int.iter_mut().rev() {
                    if *d == 9 {
                        *d = 0;
                    } else {
                        *d += 1;
                        carry = false;
                        break;
                    }
                }
            }
            if carry {
                int.insert(0, 1);
            }
        }
    } else {
        frac.resize(decimals, 0);
    }
    let to_s = |v: &[u8]| v.iter().map(|d| (b'0' + d) as char).collect::<String>();
    (to_s(&int), to_s(&frac))
}

/// Powers of ten a double holds exactly.
const POW10: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

/// A few bytes of text on the stack, for formatting without the heap.
struct Scratch {
    buf: [u8; 40],
    len: usize,
}

impl std::fmt::Write for Scratch {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let end = self.len + s.len();
        if end > self.buf.len() {
            return Err(std::fmt::Error);
        }
        self.buf[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// Reads `d.ddde±x` as (digits as one integer, how many digits, exponent).
fn read_exp(text: &[u8]) -> Option<(u64, u32, i32)> {
    let mut digits = 0u64;
    let mut count = 0u32;
    let mut i = 0;
    while i < text.len() && text[i] != b'e' {
        if text[i].is_ascii_digit() {
            digits = digits * 10 + (text[i] - b'0') as u64;
            count += 1;
        }
        i += 1;
    }
    let exp = std::str::from_utf8(text.get(i + 1..)?).ok()?.parse().ok()?;
    Some((digits, count, exp))
}

/// The fifteen significant digits a spreadsheet keeps of a positive
/// number: an integer from 10^14 up to (not including) 10^15, and the
/// power of ten of its first digit. This is exactly what `{:.14e}` prints,
/// reached more quickly for the many numbers that need fewer digits.
fn digits15(x: f64) -> (u64, i32) {
    use std::fmt::Write;
    if let Some(quick) = digits15_quick(x) {
        return quick;
    }
    // The shortest digits that identify a double are, when there are no
    // more than fifteen of them, also its first fifteen digits. (Not so for
    // the subnormal numbers next to zero, which carry fewer digits.)
    let mut short = Scratch {
        buf: [0; 40],
        len: 0,
    };
    if x >= f64::MIN_POSITIVE && write!(short, "{x:e}").is_ok() {
        if let Some((digits, count, exp)) = read_exp(&short.buf[..short.len]) {
            if count <= 15 {
                return (digits * 10u64.pow(15 - count), exp);
            }
        }
    }
    let mut exact = Scratch {
        buf: [0; 40],
        len: 0,
    };
    if write!(exact, "{x:.14e}").is_ok() {
        if let Some((digits, 15, exp)) = read_exp(&exact.buf[..exact.len]) {
            return (digits, exp);
        }
    }
    (0, 0)
}

/// The fifteen digits of `x` by scaling it to a whole number with a single
/// multiplication. The product is off by less than a sixteenth, so this
/// answers only when it lies well clear of a half, where rounding it to a
/// whole number cannot go the wrong way.
fn digits15_quick(x: f64) -> Option<(u64, i32)> {
    if !(1e-7..1e15).contains(&x) {
        return None;
    }
    // The power of ten of the first digit, from the power of two.
    let two = ((x.to_bits() >> 52) & 0x7ff) as i32 - 1023;
    let mut e = (two * 1233) >> 12;
    let mut y = 0.0;
    for _ in 0..3 {
        let k = 14 - e;
        if !(0..=22).contains(&k) {
            return None;
        }
        y = x * POW10[k as usize];
        if y >= 1e15 {
            e += 1;
        } else if y < 1e14 {
            e -= 1;
        } else {
            break;
        }
    }
    if !(1e14..1e15).contains(&y) {
        return None;
    }
    let whole = y.floor();
    let part = y - whole;
    if (part - 0.5).abs() < 0.1 {
        return None;
    }
    let mut m = whole as u64 + (part > 0.5) as u64;
    if m >= 1_000_000_000_000_000 {
        m = 100_000_000_000_000;
        e += 1;
    }
    Some((m, e))
}

/// `m × 10^p` as a double, when that takes a single correctly rounded step.
fn scale10(m: u64, p: i32) -> Option<f64> {
    match p {
        0 => Some(m as f64),
        1..=22 => Some(m as f64 * POW10[p as usize]),
        -22..=-1 => Some(m as f64 / POW10[(-p) as usize]),
        _ => None,
    }
}

/// A positive number rounded half up at `decimals` places of its
/// fifteen-digit form. `None` for the rare sizes the quick way does not cover.
fn round_at(a: f64, decimals: usize) -> Option<f64> {
    // Well away from a tie, the digits past the fifteenth cannot change
    // which way the number rounds, and neither can the rounding of this
    // one multiplication.
    if decimals <= 8 {
        let scaled = a * POW10[decimals];
        if scaled < 1e8 {
            // Positive and small: cutting off the fraction is rounding down.
            let whole = scaled as u64 as f64;
            let part = scaled - whole;
            if (part - 0.5).abs() > 1e-6 {
                let up = if part > 0.5 { 1.0 } else { 0.0 };
                return Some((whole + up) / POW10[decimals]);
            }
        }
    }
    let (m, e) = digits15(a);
    if m == 0 {
        return None;
    }
    let drop = 14 - e as i64 - decimals as i64;
    if drop <= 0 {
        // Nothing beyond the wanted place: the fifteen-digit form itself.
        return scale10(m, e - 14);
    }
    if drop > 15 {
        return Some(0.0);
    }
    let unit = 10u64.pow(drop as u32);
    let mut q = m / unit;
    if m % unit >= unit / 2 {
        q += 1;
    }
    Some(q as f64 / POW10[decimals])
}

/// Rounds half away from zero at `digits` decimal places (negative values
/// round to tens, hundreds, …), working on the decimal representation.
pub fn round_half_away(x: f64, digits: i32) -> f64 {
    if !x.is_finite() || x == 0.0 {
        return x;
    }
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let a = x.abs();
    if digits >= 0 {
        if digits > 15 {
            return x;
        }
        if let Some(r) = round_at(a, digits as usize) {
            return sign * r;
        }
        let (i, f) = fixed_digits(a, digits as usize);
        let s = if f.is_empty() { i } else { format!("{i}.{f}") };
        sign * s.parse::<f64>().unwrap_or(a)
    } else {
        let scale = 10f64.powi(-digits);
        if let Some(r) = round_at(a / scale, 0) {
            return sign * r * scale;
        }
        let (i, _) = fixed_digits(a / scale, 0);
        sign * i.parse::<f64>().unwrap_or(0.0) * scale
    }
}

fn exponent_of(x: f64) -> i32 {
    // Decimal exponent of the 15-digit representation.
    let s = format!("{:.14e}", x.abs());
    s.split_once('e')
        .and_then(|(_, e)| e.parse().ok())
        .unwrap_or(0)
}

fn sci(x: f64, max_decimals: usize) -> String {
    let neg = x < 0.0;
    let a = x.abs();
    let mut e = exponent_of(a);
    let mut m = a / 10f64.powi(e);
    let (mut i, mut f) = fixed_digits(m, max_decimals);
    if i.len() > 1 {
        e += 1;
        m = a / 10f64.powi(e);
        let r = fixed_digits(m, max_decimals);
        i = r.0;
        f = r.1;
    }
    let f = f.trim_end_matches('0');
    let mut out = String::new();
    if neg {
        out.push('-');
    }
    out.push_str(&i);
    if !f.is_empty() {
        out.push('.');
        out.push_str(f);
    }
    out.push('E');
    out.push(if e < 0 { '-' } else { '+' });
    out.push_str(&format!("{:02}", e.abs()));
    out
}

/// The text a number takes when a formula turns it into text. Fixed
/// notation with fifteen significant digits is used when it fits in
/// twenty characters; otherwise scientific notation with as many digits
/// as twenty characters allow. Whole numbers a double holds exactly are
/// always written out in full.
pub fn number_to_text(n: f64) -> String {
    let mut out = String::new();
    push_number(&mut out, n);
    out
}

/// Appends what [`number_to_text`] returns for `n` to `out`.
pub fn push_number(out: &mut String, n: f64) {
    if n == 0.0 {
        out.push('0');
        return;
    }
    if !n.is_finite() {
        out.push_str("#NUM!");
        return;
    }
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        push_whole(out, n as i64);
        return;
    }
    if push_short_decimal(out, n) {
        return;
    }
    let (m, e) = digits15(n.abs());
    if m != 0 && (-40..40).contains(&e) {
        let mut digits = [0u8; 15];
        let mut rest = m;
        for d in digits.iter_mut().rev() {
            *d = b'0' + (rest % 10) as u8;
            rest /= 10;
        }
        // The last digit that is not a trailing zero.
        let last = digits.iter().rposition(|d| *d != b'0').unwrap_or(0);
        let length = if e >= 0 {
            let whole = e as usize + 1;
            whole
                + if last >= whole {
                    1 + last + 1 - whole
                } else {
                    0
                }
        } else {
            2 + (-e - 1) as usize + last + 1
        };
        if length <= 20 {
            if n < 0.0 {
                out.push('-');
            }
            if e >= 0 {
                let whole = e as usize + 1;
                for d in digits.iter().take(whole) {
                    out.push(*d as char);
                }
                for _ in 15..whole {
                    out.push('0');
                }
                if last >= whole {
                    out.push('.');
                    for d in &digits[whole..=last] {
                        out.push(*d as char);
                    }
                }
            } else {
                out.push_str("0.");
                for _ in 0..(-e - 1) {
                    out.push('0');
                }
                for d in &digits[..=last] {
                    out.push(*d as char);
                }
            }
            return;
        }
    }
    out.push_str(&number_to_text_slow(n));
}

/// Appends `n` if it is a decimal with one to four places, such as 12.5,
/// 0.07 or -1234.5678: the commonest numbers there are after the whole
/// ones. Such a number is the double nearest to a short decimal, and that
/// decimal is its text.
fn push_short_decimal(out: &mut String, n: f64) -> bool {
    let a = n.abs();
    if !(1e-4..1e10).contains(&a) {
        return false;
    }
    for (places, scale) in POW10.iter().enumerate().take(5).skip(1) {
        // The number without its point, if it has just this many places.
        let scaled = a * scale;
        let whole = (scaled + 0.5) as u64;
        let w = whole as f64;
        // Nowhere near a whole number: more places than this. Otherwise
        // the division settles it (it is the slow part, so not for every
        // candidate).
        if (scaled - w).abs() > w * 1e-12 || w / scale != a {
            continue;
        }
        // Written from the right into one buffer and appended in one go.
        let mut text = [b'0'; 24];
        let mut at = text.len();
        let mut rest = whole;
        for _ in 0..places {
            at -= 1;
            text[at] = b'0' + (rest % 10) as u8;
            rest /= 10;
        }
        at -= 1;
        text[at] = b'.';
        loop {
            at -= 1;
            text[at] = b'0' + (rest % 10) as u8;
            rest /= 10;
            if rest == 0 {
                break;
            }
        }
        if n < 0.0 {
            at -= 1;
            text[at] = b'-';
        }
        // Only ASCII was written.
        out.push_str(std::str::from_utf8(&text[at..]).unwrap_or("0"));
        return true;
    }
    false
}

/// A whole number in decimal.
fn push_whole(out: &mut String, n: i64) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    let mut rest = n.unsigned_abs();
    loop {
        i -= 1;
        buf[i] = b'0' + (rest % 10) as u8;
        rest /= 10;
        if rest == 0 {
            break;
        }
    }
    if n < 0 {
        i -= 1;
        buf[i] = b'-';
    }
    // Only ASCII was written.
    out.push_str(std::str::from_utf8(&buf[i..]).unwrap_or("0"));
}

/// [`number_to_text`] the long way round, digit by digit. The quick path
/// above must agree with it everywhere, and falls back on it for numbers
/// that need scientific notation.
fn number_to_text_slow(n: f64) -> String {
    if n == 0.0 {
        return "0".to_string();
    }
    if !n.is_finite() {
        return "#NUM!".to_string();
    }
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        return format!("{}", n as i64);
    }
    let e = exponent_of(n);
    if (-40..40).contains(&e) {
        let decimals = (14 - e).max(0) as usize;
        let (i, f) = fixed_digits(n.abs(), decimals);
        let f = f.trim_end_matches('0');
        let body = if f.is_empty() { i } else { format!("{i}.{f}") };
        if body.len() <= 20 {
            return if n < 0.0 && body != "0" {
                format!("-{body}")
            } else {
                body
            };
        }
    }
    let exponent_len = if e.abs() >= 100 { 5 } else { 4 };
    sci(n, (20usize - exponent_len - 2).min(14))
}

/// The `General` format: at most eleven characters of digits, switching
/// to scientific notation when the number does not fit.
pub fn format_general(n: f64) -> String {
    if n == 0.0 {
        return "0".to_string();
    }
    if !n.is_finite() {
        return "#NUM!".to_string();
    }
    let e = exponent_of(n);
    if !(-9..11).contains(&e) {
        return sci(n, 5);
    }
    let decimals = if e >= 0 { (9 - e).max(0) as usize } else { 9 };
    let (i, f) = fixed_digits(n.abs(), decimals);
    let f = f.trim_end_matches('0');
    if i.len() > 11 {
        // Rounding carried into a twelfth digit: 99999999999.5 shows as 1E+11.
        return sci(n, 5);
    }
    if e < -4 {
        // Tiny numbers: use scientific notation when fixed notation drops digits.
        let shown: f64 = format!("{i}.{f}0").parse().unwrap_or(0.0);
        if (shown - n.abs()).abs() > n.abs() * 1e-12 {
            return sci(n, 5);
        }
    }
    let mut out = String::new();
    if n < 0.0 && (i != "0" || !f.is_empty()) {
        out.push('-');
    }
    out.push_str(&i);
    if !f.is_empty() {
        out.push('.');
        out.push_str(f);
    }
    out
}

fn render_number(sec: &Section, x: f64, minus: bool) -> String {
    let toks = &sec.toks;
    let mut x = x;
    for t in toks {
        if matches!(t, Tok::Percent) {
            x *= 100.0;
        }
    }
    let exp_at = toks.iter().position(|t| matches!(t, Tok::Exp(_)));
    let mant_end = exp_at.unwrap_or(toks.len());
    let point_at = toks[..mant_end]
        .iter()
        .position(|t| matches!(t, Tok::Point));
    let int_end = point_at.unwrap_or(mant_end);
    let slash_at = toks[..mant_end]
        .iter()
        .position(|t| matches!(t, Tok::Slash));

    let is_digit = |t: &Tok| matches!(t, Tok::Digit(_));
    let int_ph: Vec<usize> = (0..int_end).filter(|&k| is_digit(&toks[k])).collect();
    let frac_ph: Vec<usize> = match point_at {
        Some(p) => (p + 1..mant_end).filter(|&k| is_digit(&toks[k])).collect(),
        None => Vec::new(),
    };

    // Commas: between integer digits they group thousands; directly after
    // the last digit they scale the number down by a thousand each.
    let last_digit = (0..mant_end).rev().find(|&k| is_digit(&toks[k]));
    let first_digit = (0..mant_end).find(|&k| is_digit(&toks[k]));
    let mut grouping = false;
    let mut literal_commas: Vec<usize> = Vec::new();
    for k in 0..toks.len() {
        if !matches!(toks[k], Tok::Comma) {
            continue;
        }
        match (first_digit, last_digit) {
            (Some(f), Some(l)) if k > f && k < l && k < int_end => grouping = true,
            (Some(_), Some(l)) if k > l && k < mant_end => {
                // Only commas contiguous with the last digit scale.
                if (l + 1..k).all(|j| matches!(toks[j], Tok::Comma)) {
                    x /= 1000.0;
                } else {
                    literal_commas.push(k);
                }
            }
            _ => literal_commas.push(k),
        }
    }

    let mut out: Vec<String> = vec![String::new(); toks.len()];
    for (k, t) in toks.iter().enumerate() {
        match t {
            Tok::Lit(s) => out[k] = s.clone(),
            Tok::Percent => out[k] = "%".to_string(),
            Tok::Point => out[k] = ".".to_string(),
            Tok::Comma if literal_commas.contains(&k) => out[k] = ",".to_string(),
            Tok::At | Tok::General | Tok::Slash => {}
            _ => {}
        }
    }

    // Fractions such as `# ?/?`.
    if let Some(sl) = slash_at {
        if exp_at.is_none() && point_at.is_none() {
            if let Some(text) = render_fraction(toks, sl, x, &mut out) {
                return if minus { format!("-{text}") } else { text };
            }
        }
        out[sl] = "/".to_string();
    }

    let fill_int = |out: &mut Vec<String>, int_str: &str| {
        let digits: Vec<u8> = if int_str == "0" {
            Vec::new()
        } else {
            int_str.bytes().collect()
        };
        if int_ph.is_empty() {
            if !digits.is_empty() && !frac_ph.is_empty() {
                // No integer placeholder: the digits go just before the decimal point.
                let s = String::from_utf8_lossy(&digits).into_owned();
                let at = int_end.min(out.len().saturating_sub(1));
                if out.is_empty() {
                    out.push(s);
                } else if int_end < out.len() {
                    out[at] = format!("{s}{}", out[at]);
                } else {
                    out[at].push_str(&s);
                }
            }
            return;
        }
        let mut di = digits.len();
        let mut placed = 0usize;
        for (pos, &ti) in int_ph.iter().enumerate().rev() {
            let leftmost = pos == 0;
            let ph = match toks[ti] {
                Tok::Digit(d) => d,
                _ => b'0',
            };
            let mut rev = String::new();
            if di > 0 {
                loop {
                    di -= 1;
                    if grouping && placed > 0 && placed % 3 == 0 {
                        rev.push(',');
                    }
                    rev.push(digits[di] as char);
                    placed += 1;
                    if !(leftmost && di > 0) {
                        break;
                    }
                }
            } else {
                match ph {
                    b'0' => {
                        if grouping && placed > 0 && placed % 3 == 0 {
                            rev.push(',');
                        }
                        rev.push('0');
                        placed += 1;
                    }
                    b'?' => rev.push(' '),
                    _ => {}
                }
            }
            out[ti] = rev.chars().rev().collect();
        }
    };

    let fill_frac = |out: &mut Vec<String>, frac_str: &str| {
        let fb = frac_str.as_bytes();
        for (j, &ti) in frac_ph.iter().enumerate() {
            let d = fb.get(j).copied().unwrap_or(b'0');
            let rest_zero = fb[j.min(fb.len())..].iter().all(|&b| b == b'0');
            out[ti] = match toks[ti] {
                Tok::Digit(b'#') if rest_zero => String::new(),
                Tok::Digit(b'?') if rest_zero => " ".to_string(),
                _ => (d as char).to_string(),
            };
        }
    };

    let mut nonzero = x != 0.0;
    if let Some(ea) = exp_at {
        let plus = matches!(toks[ea], Tok::Exp(true));
        let k = int_ph.len().max(1) as i32;
        let mut e = 0;
        let mut int_s = "0".to_string();
        let mut frac_s = "0".repeat(frac_ph.len());
        if x != 0.0 {
            e = exponent_of(x).div_euclid(k) * k;
            let r = fixed_digits(x / 10f64.powi(e), frac_ph.len());
            int_s = r.0;
            frac_s = r.1;
            if int_s.len() as i32 > k {
                e += k;
                let r = fixed_digits(x / 10f64.powi(e), frac_ph.len());
                int_s = r.0;
                frac_s = r.1;
            }
        }
        fill_int(&mut out, &int_s);
        fill_frac(&mut out, &frac_s);
        let exp_ph: Vec<usize> = (ea + 1..toks.len())
            .filter(|&j| is_digit(&toks[j]))
            .collect();
        let sign = if e < 0 {
            "-"
        } else if plus {
            "+"
        } else {
            ""
        };
        out[ea] = format!("E{sign}");
        let digits = format!("{:0width$}", e.abs(), width = exp_ph.len().max(1));
        if let Some(&first) = exp_ph.first() {
            out[first] = digits;
        } else {
            out[ea].push_str(&digits);
        }
    } else {
        let (int_s, frac_s) = fixed_digits(x, frac_ph.len());
        // A value that rounds to zero is shown without a minus sign.
        nonzero = int_s.bytes().chain(frac_s.bytes()).any(|b| b != b'0');
        fill_int(&mut out, &int_s);
        fill_frac(&mut out, &frac_s);
    }

    let body: String = out.concat();
    if minus && nonzero {
        format!("-{body}")
    } else {
        body
    }
}

/// Renders a fraction format. Returns `None` when the tokens around the
/// slash do not form one. `?` placeholders keep their width with spaces,
/// so that fractions line up in a column: the numerator is right-aligned,
/// the denominator left-aligned, and a whole number leaves blanks where
/// the fraction would be.
fn render_fraction(toks: &[Tok], sl: usize, x: f64, out: &mut [String]) -> Option<String> {
    let is_digit = |t: &Tok| matches!(t, Tok::Digit(_));
    let kind = |k: usize| match toks.get(k) {
        Some(Tok::Digit(d)) => *d,
        _ => b'#',
    };
    // Numerator: the run of placeholders just before the slash.
    let mut ns = sl;
    while ns > 0 && is_digit(&toks[ns - 1]) {
        ns -= 1;
    }
    if ns == sl {
        return None;
    }
    // Denominator: placeholders after the slash, or a fixed number.
    let mut de = sl + 1;
    while de < toks.len() && is_digit(&toks[de]) {
        de += 1;
    }
    let mut fixed_den: Option<u64> = None;
    let mut fixed_len = 0usize;
    let mut lit_rest = String::new();
    if de == sl + 1 {
        if let Some(Tok::Lit(l)) = toks.get(sl + 1) {
            let n: String = l.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !n.is_empty() {
                fixed_den = n.parse().ok();
                fixed_len = n.len();
                lit_rest = l[n.len()..].to_string();
            }
        }
        fixed_den?;
    }
    let int_ph: Vec<usize> = (0..ns).filter(|&k| is_digit(&toks[k])).collect();
    let has_int = !int_ph.is_empty();
    let mut whole = if has_int { x.floor() } else { 0.0 };
    let part = x - whole;
    let (mut num, den) = match fixed_den {
        Some(d) if d > 0 => (((part * d as f64).round()) as u64, d),
        _ => {
            let max_den = 10u64.pow((de - sl - 1).min(6) as u32) - 1;
            best_fraction(part, max_den.max(1))
        }
    };
    if has_int && num == den {
        whole += 1.0;
        num = 0;
    }
    let num_width = sl - ns;
    let den_width = if fixed_den.is_some() {
        fixed_len
    } else {
        de - sl - 1
    };
    for slot in out.iter_mut().take(de.max(sl + 2).min(toks.len())).skip(ns) {
        slot.clear();
    }
    let spaced = kind(ns) == b'?';
    if num == 0 && has_int {
        // A whole number: blanks stand in for the fraction.
        if spaced {
            out[ns] = " ".repeat(num_width);
            out[sl] = " ".to_string();
            if sl + 1 < out.len() {
                out[sl + 1] = " ".repeat(den_width);
            }
        }
    } else {
        let n = num.to_string();
        let d = den.to_string();
        let left = num_width.saturating_sub(n.len());
        out[ns] = match kind(ns) {
            b'?' => format!("{}{n}", " ".repeat(left)),
            b'0' => format!("{}{n}", "0".repeat(left)),
            _ => n,
        };
        out[sl] = "/".to_string();
        let right = den_width.saturating_sub(d.len());
        let d = if fixed_den.is_none() && kind(sl + 1) == b'?' {
            format!("{d}{}", " ".repeat(right))
        } else {
            d
        };
        if sl + 1 < out.len() {
            out[sl + 1] = d;
        } else {
            out[sl].push_str(&d);
        }
    }
    if fixed_den.is_some() && sl + 1 < out.len() {
        out[sl + 1].push_str(&lit_rest);
    }
    if has_int {
        for &k in &int_ph {
            out[k].clear();
        }
        let w = whole as u64;
        if w != 0 || num == 0 || kind(int_ph[0]) == b'0' {
            out[int_ph[0]] = w.to_string();
        }
    }
    Some(out.concat())
}

/// The closest fraction to `x` (0 ≤ x < 1) with a denominator up to `max_den`.
fn best_fraction(x: f64, max_den: u64) -> (u64, u64) {
    let mut best = (0u64, 1u64);
    let mut best_err = x.abs();
    let (mut a, mut b, mut c, mut d) = (0u64, 1u64, 1u64, 1u64);
    if (1.0 - x).abs() < best_err {
        best = (1, 1);
        best_err = (1.0 - x).abs();
    }
    // Walk the Stern–Brocot tree between 0/1 and 1/1.
    loop {
        let (m, n) = (a + c, b + d);
        if n > max_den {
            break;
        }
        let v = m as f64 / n as f64;
        let err = (v - x).abs();
        if err < best_err {
            best = (m, n);
            best_err = err;
        }
        if err < 1e-12 {
            break;
        }
        if v < x {
            a = m;
            b = n;
        } else {
            c = m;
            d = n;
        }
    }
    best
}

fn render_date(sec: &Section, serial: f64) -> String {
    if !(0.0..date::MAX_SERIAL + 1.0).contains(&serial) {
        return "########".to_string();
    }
    let frac_digits = sec
        .toks
        .iter()
        .filter_map(|t| {
            if let Tok::FracSec(n) = t {
                Some(*n)
            } else {
                None
            }
        })
        .max();
    let scale = 10f64.powi(frac_digits.unwrap_or(0) as i32);
    // Round to the precision on show so that 23:59:59.7 carries into the next day.
    let total = (serial * 86_400.0 * scale).round() / scale;
    let day = (total / 86_400.0).floor();
    let secs_of_day = total - day * 86_400.0;
    let whole_secs = secs_of_day.floor();
    let frac = secs_of_day - whole_secs;
    let (h, mi, s) = (
        (whole_secs as u32) / 3600,
        ((whole_secs as u32) / 60) % 60,
        (whole_secs as u32) % 60,
    );
    let (y, mo, d) = date::serial_to_ymd(day).unwrap_or((1900, 1, 0));
    let twelve = sec.toks.iter().any(|t| matches!(t, Tok::AmPm(_)));
    let mut out = String::new();
    for t in &sec.toks {
        match t {
            Tok::Lit(l) => out.push_str(l),
            Tok::Year(n) => {
                if *n <= 2 {
                    out.push_str(&format!("{:02}", y % 100));
                } else {
                    out.push_str(&format!("{y:04}"));
                }
            }
            Tok::Month(n) => {
                let name = date::MONTH_NAMES[(mo.clamp(1, 12) - 1) as usize];
                match n {
                    1 => out.push_str(&mo.to_string()),
                    2 => out.push_str(&format!("{mo:02}")),
                    3 => out.push_str(&name[..3]),
                    4 => out.push_str(name),
                    _ => out.push_str(&name[..1]),
                }
            }
            Tok::Day(n) => {
                let name = date::DAY_NAMES[(date::weekday(day) - 1) as usize];
                match n {
                    1 => out.push_str(&d.to_string()),
                    2 => out.push_str(&format!("{d:02}")),
                    3 => out.push_str(&name[..3]),
                    _ => out.push_str(name),
                }
            }
            Tok::Hour(n) => {
                let hh = if twelve {
                    if h % 12 == 0 {
                        12
                    } else {
                        h % 12
                    }
                } else {
                    h
                };
                if *n >= 2 {
                    out.push_str(&format!("{hh:02}"));
                } else {
                    out.push_str(&hh.to_string());
                }
            }
            Tok::Minute(n) => {
                if *n >= 2 {
                    out.push_str(&format!("{mi:02}"));
                } else {
                    out.push_str(&mi.to_string());
                }
            }
            Tok::Second(n) => {
                if *n >= 2 {
                    out.push_str(&format!("{s:02}"));
                } else {
                    out.push_str(&s.to_string());
                }
            }
            Tok::FracSec(n) => {
                let digits = format!("{:.*}", *n as usize, frac);
                out.push_str(digits.trim_start_matches('0'));
            }
            Tok::AmPm(full) => {
                let pm = h >= 12;
                out.push_str(match (full, pm) {
                    (true, false) => "AM",
                    (true, true) => "PM",
                    (false, false) => "A",
                    (false, true) => "P",
                });
            }
            Tok::Elapsed(unit, width) => {
                let v = match unit {
                    b'h' => (total / 3600.0).floor(),
                    b'm' => (total / 60.0).floor(),
                    _ => total.floor(),
                };
                out.push_str(&format!("{:0width$}", v as u64, width = *width as usize));
            }
            _ => {}
        }
    }
    out
}

/// Classifies a format code.
pub fn format_kind(code: &str) -> FormatKind {
    if is_general(code) {
        return FormatKind::General;
    }
    let secs = sections(code);
    let sec = &secs[0];
    match sec.kind {
        Kind::General => FormatKind::General,
        Kind::Text => FormatKind::Text,
        Kind::Date => {
            let has_date = sec
                .toks
                .iter()
                .any(|t| matches!(t, Tok::Year(_) | Tok::Month(_) | Tok::Day(_)));
            let has_time = sec.toks.iter().any(|t| {
                matches!(
                    t,
                    Tok::Hour(_)
                        | Tok::Minute(_)
                        | Tok::Second(_)
                        | Tok::AmPm(_)
                        | Tok::Elapsed(..)
                )
            });
            match (has_date, has_time) {
                (true, true) => FormatKind::DateTime,
                (false, true) => FormatKind::Time,
                _ => FormatKind::Date,
            }
        }
        Kind::Number => {
            if sec.toks.iter().any(|t| matches!(t, Tok::Percent)) {
                FormatKind::Percent
            } else if sec.toks.iter().any(|t| matches!(t, Tok::Exp(_))) {
                FormatKind::Scientific
            } else if sec.toks.iter().any(|t| matches!(t, Tok::Slash)) {
                FormatKind::Fraction
            } else {
                FormatKind::Number
            }
        }
    }
}

/// True for formats that show a date, a time or both.
pub fn is_date_format(code: &str) -> bool {
    matches!(
        format_kind(code),
        FormatKind::Date | FormatKind::Time | FormatKind::DateTime
    )
}

/// Adds (`delta > 0`) or removes (`delta < 0`) one decimal place in a format code.
pub fn adjust_decimals(code: &str, delta: i32) -> String {
    if is_general(code) {
        return if delta > 0 {
            "0.0".to_string()
        } else {
            "0".to_string()
        };
    }
    if is_date_format(code) || format_kind(code) == FormatKind::Text {
        return code.to_string();
    }
    // Work section by section, leaving quoted text and brackets alone.
    let mut sections_out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    let mut in_bracket = false;
    for c in code.chars() {
        match c {
            '"' => in_quote = !in_quote,
            '[' if !in_quote => in_bracket = true,
            ']' if !in_quote => in_bracket = false,
            ';' if !in_quote && !in_bracket => {
                sections_out.push(adjust_section(&cur, delta));
                cur.clear();
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    sections_out.push(adjust_section(&cur, delta));
    sections_out.join(";")
}

fn adjust_section(sec: &str, delta: i32) -> String {
    let chars: Vec<char> = sec.chars().collect();
    // Mark which characters are format syntax (outside quotes and brackets).
    let mut live = vec![true; chars.len()];
    let mut in_quote = false;
    let mut in_bracket = false;
    let mut k = 0;
    while k < chars.len() {
        let c = chars[k];
        if in_quote {
            live[k] = false;
            if c == '"' {
                in_quote = false;
            }
        } else if in_bracket {
            live[k] = false;
            if c == ']' {
                in_bracket = false;
            }
        } else if c == '"' {
            live[k] = false;
            in_quote = true;
        } else if c == '[' {
            live[k] = false;
            in_bracket = true;
        } else if c == '\\' || c == '_' || c == '*' {
            live[k] = false;
            if k + 1 < chars.len() {
                live[k + 1] = false;
                k += 1;
            }
        }
        k += 1;
    }
    let is_ph = |i: usize| live[i] && matches!(chars[i], '0' | '#' | '?');
    let stop = (0..chars.len())
        .find(|&i| live[i] && matches!(chars[i], 'E' | 'e'))
        .unwrap_or(chars.len());
    let point = (0..stop).find(|&i| live[i] && chars[i] == '.');
    let mut out = chars.clone();
    match point {
        Some(p) => {
            let mut end = p + 1;
            while end < stop && is_ph(end) {
                end += 1;
            }
            if delta > 0 {
                out.insert(end, '0');
            } else if end > p + 1 {
                out.remove(end - 1);
                if end - 1 == p + 1 {
                    out.remove(p);
                }
            }
        }
        None => {
            if delta > 0 {
                if let Some(last) = (0..stop).rev().find(|&i| is_ph(i)) {
                    out.insert(last + 1, '0');
                    out.insert(last + 1, '.');
                }
            }
        }
    }
    out.into_iter().collect()
}

/// The format code behind a built-in format id in an .xlsx style sheet.
pub fn builtin_format(id: u32) -> Option<&'static str> {
    Some(match id {
        0 => "General",
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        5 => "$#,##0_);($#,##0)",
        6 => "$#,##0_);[Red]($#,##0)",
        7 => "$#,##0.00_);($#,##0.00)",
        8 => "$#,##0.00_);[Red]($#,##0.00)",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 => "# ?/?",
        13 => "# ??/??",
        14 => "m/d/yyyy",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        22 => "m/d/yyyy h:mm",
        37 => "#,##0_);(#,##0)",
        38 => "#,##0_);[Red](#,##0)",
        39 => "#,##0.00_);(#,##0.00)",
        40 => "#,##0.00_);[Red](#,##0.00)",
        41 => "_(* #,##0_);_(* (#,##0);_(* \"-\"_);_(@_)",
        42 => "_($* #,##0_);_($* (#,##0);_($* \"-\"_);_(@_)",
        43 => "_(* #,##0.00_);_(* (#,##0.00);_(* \"-\"??_);_(@_)",
        44 => "_($* #,##0.00_);_($* (#,##0.00);_($* \"-\"??_);_(@_)",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mm:ss.0",
        48 => "##0.0E+0",
        49 => "@",
        _ => return None,
    })
}

/// The built-in format id for a format code, if it has one.
pub fn builtin_id(code: &str) -> Option<u32> {
    if is_general(code) {
        return Some(0);
    }
    (1..50).find(|&id| builtin_format(id) == Some(code))
}

#[cfg(test)]
mod tests {
    /// `round_half_away` the long way round, as the quick path must agree with it.
    fn round_half_away_slow(x: f64, digits: i32) -> f64 {
        if !x.is_finite() || x == 0.0 {
            return x;
        }
        let sign = if x < 0.0 { -1.0 } else { 1.0 };
        let a = x.abs();
        if digits >= 0 {
            if digits > 15 {
                return x;
            }
            let (i, f) = fixed_digits(a, digits as usize);
            let s = if f.is_empty() { i } else { format!("{i}.{f}") };
            sign * s.parse::<f64>().unwrap_or(a)
        } else {
            let scale = 10f64.powi(-digits);
            let (i, _) = fixed_digits(a / scale, 0);
            sign * i.parse::<f64>().unwrap_or(0.0) * scale
        }
    }

    /// Numbers of every size and shape: tidy decimals, the noise arithmetic
    /// leaves behind, powers of ten and their neighbours, and random bits.
    fn samples() -> Vec<f64> {
        let mut out = vec![
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.5,
            0.1,
            0.2,
            0.3,
            0.1 + 0.2,
            1.005,
            2.675,
            1.15,
            1e15,
            1e16,
            9.999999999999999e14,
            123456789012345.6,
            1234567890123456.7,
            0.000001,
            1e-7,
            1.7976931348623157e308,
            5e-324,
            2.2250738585072014e-308,
            9007199254740992.0,
            9007199254740993.0,
            4503599627370496.5,
            0.999999999999999,
            0.9999999999999999,
            99999.999999999,
            0.045,
            0.055,
            1e21,
            1e22,
            1e23,
            123456.7890125,
            1e-40,
            1e-41,
            1.5e39,
            1.5e40,
            1.5e41,
            99999999999999990000.0,
            1.234_567_890_123_45e-4,
        ];
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for i in 0..10_000u32 {
            let r = next();
            // A tidy decimal with up to six places.
            out.push(
                (r % 2_000_000_000) as f64
                    / [1.0, 10.0, 100.0, 1e3, 1e4, 1e5, 1e6][(i % 7) as usize],
            );
            // The same kind of number after a little arithmetic.
            out.push(((r % 100_000) as f64 * 0.1 + 0.2) * 0.9 / 3.0);
            // Random bits: every size a double can take.
            let bits = f64::from_bits(next());
            if bits.is_finite() {
                out.push(bits);
            }
            // Around a power of ten.
            let p = 10f64.powi((r % 60) as i32 - 30);
            out.push(p * (1.0 + (i as f64 - 5_000.0) * 1e-16));
        }
        let negated: Vec<f64> = out.iter().map(|x| -x).collect();
        out.extend(negated);
        out
    }

    #[test]
    fn the_quick_number_text_agrees_with_the_long_way() {
        for x in samples() {
            assert_eq!(number_to_text(x), number_to_text_slow(x), "{x:e}");
        }
    }

    #[test]
    fn the_quick_rounding_agrees_with_the_long_way() {
        for x in samples() {
            for digits in [-3, -1, 0, 1, 2, 3, 6, 9, 14, 15, 16] {
                let (quick, slow) = (round_half_away(x, digits), round_half_away_slow(x, digits));
                assert!(
                    quick.to_bits() == slow.to_bits() || (quick == 0.0 && slow == 0.0),
                    "{x:e} at {digits}: {quick:e} against {slow:e}"
                );
            }
        }
    }

    #[test]
    fn fifteen_digits_match_the_formatter() {
        for x in samples() {
            let a = x.abs();
            if a == 0.0 {
                continue;
            }
            let (m, e) = digits15(a);
            let text = format!("{a:.14e}");
            let (mant, exp) = text.split_once('e').unwrap();
            let digits: String = mant.chars().filter(char::is_ascii_digit).collect();
            assert_eq!(m.to_string(), digits, "{a:e}");
            assert_eq!(e, exp.parse::<i32>().unwrap(), "{a:e}");
        }
    }

    use super::*;

    fn f(n: f64, code: &str) -> String {
        format_number(n, code).text
    }

    #[test]
    fn general_format() {
        assert_eq!(format_general(0.0), "0");
        assert_eq!(format_general(1.0), "1");
        assert_eq!(format_general(-1.5), "-1.5");
        assert_eq!(format_general(0.1 + 0.2), "0.3");
        assert_eq!(format_general(1234567.891234), "1234567.891");
        assert_eq!(format_general(0.123456789012), "0.123456789");
        assert_eq!(format_general(12345678901.0), "12345678901");
        assert_eq!(format_general(123456789012.0), "1.23457E+11");
        assert_eq!(format_general(1e20), "1E+20");
        assert_eq!(format_general(99_999_999_999.5), "1E+11");
        assert_eq!(format_general(1.5e-12), "1.5E-12");
        assert_eq!(format_general(100.0), "100");
        assert_eq!(format_general(1.0 / 3.0), "0.333333333");
        assert_eq!(format_general(2.0 / 3.0), "0.666666667");
    }

    #[test]
    fn number_to_text_uses_fifteen_digits() {
        assert_eq!(number_to_text(0.1 + 0.2), "0.3");
        assert_eq!(number_to_text(1.0 / 3.0), "0.333333333333333");
        assert_eq!(number_to_text(123456789012345.0), "123456789012345");
        assert_eq!(number_to_text(1e15), "1000000000000000");
        assert_eq!(number_to_text(1234567890123456.0), "1234567890123456");
        assert_eq!(number_to_text(1e20), "1E+20");
        assert_eq!(number_to_text(1.23456789012345e300), "1.2345678901235E+300");
        assert_eq!(number_to_text(-2.5), "-2.5");
        assert_eq!(number_to_text(1e-10), "0.0000000001");
        assert_eq!(number_to_text(0.000001), "0.000001");
        assert_eq!(number_to_text(42.0), "42");
    }

    #[test]
    fn fixed_and_grouped() {
        assert_eq!(f(1234.567, "0.00"), "1234.57");
        assert_eq!(f(1234.567, "#,##0.00"), "1,234.57");
        assert_eq!(f(1234567.0, "#,##0"), "1,234,567");
        assert_eq!(f(0.5, "0.00"), "0.50");
        assert_eq!(f(0.5, "#.00"), ".50");
        assert_eq!(f(5.0, "000"), "005");
        assert_eq!(f(-5.0, "0.0"), "-5.0");
        assert_eq!(f(1.005, "0.00"), "1.01");
        assert_eq!(f(2.5, "0"), "3");
        assert_eq!(f(0.0, "#,##0"), "0");
        assert_eq!(f(12.0, "#,##0"), "12");
        assert_eq!(f(1234.5, "#,##0.0#"), "1,234.5");
        assert_eq!(f(5.0, "0,000"), "0,005");
        assert_eq!(f(1500000.0, "0.0,,\"M\""), "1.5M");
        assert_eq!(f(12345.0, "0,"), "12");
    }

    #[test]
    fn percent_and_scientific() {
        assert_eq!(f(0.256, "0%"), "26%");
        assert_eq!(f(0.256, "0.0%"), "25.6%");
        assert_eq!(f(12345.678, "0.00E+00"), "1.23E+04");
        assert_eq!(f(0.00012, "0.0E+00"), "1.2E-04");
        assert_eq!(f(0.0, "0.00E+00"), "0.00E+00");
        assert_eq!(f(9.999, "0.0E+0"), "1.0E+1");
        assert_eq!(f(12345.0, "##0.0E+0"), "12.3E+3");
    }

    #[test]
    fn sections_and_literals() {
        assert_eq!(f(-5.0, "0.00;(0.00)"), "(5.00)");
        assert_eq!(f(5.0, "0.00;(0.00)"), "5.00");
        assert_eq!(f(0.0, "0.00;(0.00);\"zero\""), "zero");
        assert_eq!(f(5.0, "$#,##0.00"), "$5.00");
        assert_eq!(f(-5.0, "$#,##0.00"), "-$5.00");
        assert_eq!(f(1234.5, "#,##0.00 \"kg\""), "1,234.50 kg");
        assert_eq!(f(1234.5, "[$€-407]#,##0.00"), "€1,234.50");
        assert_eq!(f(-3.0, "[Red]0").as_str(), "-3");
        assert_eq!(
            format_number(-3.0, "0;[Red]0").color,
            Some(Rgb(220, 38, 38))
        );
        assert_eq!(f(150.0, "[>100]\"big\";\"small\""), "big");
        assert_eq!(f(50.0, "[>100]\"big\";\"small\""), "small");
        assert_eq!(f(5.0, "#,##0_);(#,##0)"), "5 ");
        assert_eq!(f(-5.0, "#,##0_);(#,##0)"), "(5)");
    }

    #[test]
    fn dates_and_times() {
        let d = 45_351.0; // 2024-02-29
        assert_eq!(f(d, "yyyy-mm-dd"), "2024-02-29");
        assert_eq!(f(d, "m/d/yyyy"), "2/29/2024");
        assert_eq!(f(d, "d-mmm-yy"), "29-Feb-24");
        assert_eq!(f(d, "dddd, mmmm d, yyyy"), "Thursday, February 29, 2024");
        assert_eq!(f(d + 0.75, "yyyy-mm-dd hh:mm"), "2024-02-29 18:00");
        assert_eq!(f(0.5, "h:mm AM/PM"), "12:00 PM");
        assert_eq!(f(0.25, "hh:mm:ss"), "06:00:00");
        assert_eq!(f(0.0, "h:mm AM/PM"), "12:00 AM");
        assert_eq!(f(1.5, "[h]:mm"), "36:00");
        assert_eq!(f(0.5 + 0.5 / 86_400.0, "hh:mm:ss.0"), "12:00:00.5");
        assert_eq!(
            f(d + 0.999_999, "yyyy-mm-dd hh:mm:ss"),
            "2024-03-01 00:00:00"
        );
        assert_eq!(f(-1.0, "yyyy-mm-dd"), "########");
        assert_eq!(f(d, "mmm yyyy"), "Feb 2024");
    }

    #[test]
    fn fractions() {
        assert_eq!(f(0.5, "# ?/?"), " 1/2");
        assert_eq!(f(2.75, "# ?/?"), "2 3/4");
        assert_eq!(f(3.0, "# ?/?"), "3    ");
        assert_eq!(f(0.3125, "# ??/??"), "  5/16");
        assert_eq!(f(0.333, "?/?"), "1/3");
        assert_eq!(f(-0.004, "0.00"), "0.00");
        assert_eq!(f(1.25, "# ?/8"), "1 2/8");
    }

    #[test]
    fn text_and_kinds() {
        assert_eq!(format_value(&Value::text("abc"), "0.00").text, "abc");
        assert_eq!(
            format_value(&Value::text("abc"), "\"<\"@\">\"").text,
            "<abc>"
        );
        assert_eq!(format_value(&Value::Bool(true), "0.00").text, "TRUE");
        assert_eq!(format_kind("0.00"), FormatKind::Number);
        assert_eq!(format_kind("0%"), FormatKind::Percent);
        assert_eq!(format_kind("yyyy-mm-dd"), FormatKind::Date);
        assert_eq!(format_kind("h:mm"), FormatKind::Time);
        assert_eq!(format_kind("m/d/yyyy h:mm"), FormatKind::DateTime);
        assert_eq!(format_kind("General"), FormatKind::General);
        assert_eq!(format_kind("@"), FormatKind::Text);
        assert_eq!(format_kind("0.00E+00"), FormatKind::Scientific);
    }

    #[test]
    fn decimals_adjust() {
        assert_eq!(adjust_decimals("General", 1), "0.0");
        assert_eq!(adjust_decimals("0.00", 1), "0.000");
        assert_eq!(adjust_decimals("0.00", -1), "0.0");
        assert_eq!(adjust_decimals("0.0", -1), "0");
        assert_eq!(adjust_decimals("0", 1), "0.0");
        assert_eq!(adjust_decimals("#,##0", 1), "#,##0.0");
        assert_eq!(adjust_decimals("0%", 1), "0.0%");
        assert_eq!(
            adjust_decimals("$#,##0.00;($#,##0.00)", -1),
            "$#,##0.0;($#,##0.0)"
        );
        assert_eq!(adjust_decimals("yyyy-mm-dd", 1), "yyyy-mm-dd");
    }

    #[test]
    fn rounding() {
        assert_eq!(round_half_away(1.005, 2), 1.01);
        assert_eq!(round_half_away(2.5, 0), 3.0);
        assert_eq!(round_half_away(-2.5, 0), -3.0);
        assert_eq!(round_half_away(1234.5678, -2), 1200.0);
        assert_eq!(round_half_away(1250.0, -2), 1300.0);
        assert_eq!(round_half_away(0.1 + 0.2, 10), 0.3);
        assert_eq!(round_half_away(-0.004, 2), 0.0);
    }
}
