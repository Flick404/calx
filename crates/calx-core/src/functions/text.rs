//! Text functions.

use std::sync::Arc;

use super::criteria::{has_wildcards, wildcard_match};
use super::{
    boolean, func, num, text, val, EvalCtx, FnResult, FuncSpec, Operand, ALL, NONE, VAR, XLFN,
};
use crate::eval::to_text;
use crate::input::text_to_number;
use crate::numfmt::{format_number, format_value, round_half_away};
use crate::value::{Array, ErrorKind, Value};

/// The longest text a cell can hold.
const MAX_TEXT: usize = 32_767;

fn count_arg(c: &EvalCtx, a: &[Operand], i: usize, default: f64) -> Result<usize, ErrorKind> {
    let n = c.num_or(a, i, default)?.trunc();
    if n < 0.0 {
        return Err(ErrorKind::Value);
    }
    Ok(n.min(1e9) as usize)
}

fn concatenate(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let mut out = String::new();
    for op in a {
        out.push_str(&c.text(op)?);
    }
    text(out)
}

/// Every value in the arguments, row by row, as text.
fn flat_texts(c: &EvalCtx, a: &[Operand], skip_empty: bool) -> Result<Vec<Arc<str>>, ErrorKind> {
    let mut out = Vec::new();
    for op in a {
        match op {
            Operand::Ref(_) | Operand::Val(Value::Array(_)) => {
                let arr = c.array(op);
                for v in arr.values() {
                    let s = to_text(v)?;
                    if !(skip_empty && s.is_empty()) {
                        out.push(s);
                    }
                }
            }
            other => {
                let s = c.text(other)?;
                if !(skip_empty && s.is_empty()) {
                    out.push(s);
                }
            }
        }
    }
    Ok(out)
}

fn concat(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let out = flat_texts(c, a, false)?.concat();
    if out.chars().count() > MAX_TEXT {
        return Err(ErrorKind::Value);
    }
    text(out)
}

fn textjoin(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let delimiter = c.text(&a[0])?;
    let skip_empty = c.truth(&a[1])?;
    let parts = flat_texts(c, &a[2..], skip_empty)?;
    let parts: Vec<&str> = parts.iter().map(|s| &**s).collect();
    let out = parts.join(&delimiter);
    if out.chars().count() > MAX_TEXT {
        return Err(ErrorKind::Value);
    }
    text(out)
}

fn left(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    let n = count_arg(c, a, 1, 1.0)?;
    text(s.chars().take(n).collect::<String>())
}

fn right(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    let n = count_arg(c, a, 1, 1.0)?;
    let len = s.chars().count();
    text(s.chars().skip(len.saturating_sub(n)).collect::<String>())
}

fn mid(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    let start = c.num(&a[1])?.trunc();
    let n = count_arg(c, a, 2, 0.0)?;
    if start < 1.0 {
        return Err(ErrorKind::Value);
    }
    text(
        s.chars()
            .skip(start as usize - 1)
            .take(n)
            .collect::<String>(),
    )
}

fn len(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(c.text(&a[0])?.chars().count() as f64)
}

fn lower(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    text(c.text(&a[0])?.to_lowercase())
}

fn upper(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    text(c.text(&a[0])?.to_uppercase())
}

fn proper(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    let mut out = String::with_capacity(s.len());
    let mut start_of_word = true;
    for ch in s.chars() {
        if ch.is_alphabetic() {
            if start_of_word {
                out.extend(ch.to_uppercase());
            } else {
                out.extend(ch.to_lowercase());
            }
            start_of_word = false;
        } else {
            out.push(ch);
            start_of_word = true;
        }
    }
    text(out)
}

fn trim(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    let words: Vec<&str> = s.split(' ').filter(|w| !w.is_empty()).collect();
    text(words.join(" "))
}

fn clean(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    text(
        s.chars()
            .filter(|ch| (*ch as u32) >= 32)
            .collect::<String>(),
    )
}

fn substitute(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    let old = c.text(&a[1])?;
    let new = c.text(&a[2])?;
    if old.is_empty() {
        return text(s.to_string());
    }
    match c.opt(a, 3) {
        None => text(s.replace(&*old, &new)),
        Some(op) => {
            let which = c.num(op)?.trunc();
            if which < 1.0 {
                return Err(ErrorKind::Value);
            }
            let mut seen = 0usize;
            let mut from = 0usize;
            while let Some(p) = s[from..].find(&*old) {
                seen += 1;
                let at = from + p;
                if seen == which as usize {
                    let mut out = String::with_capacity(s.len());
                    out.push_str(&s[..at]);
                    out.push_str(&new);
                    out.push_str(&s[at + old.len()..]);
                    return text(out);
                }
                from = at + old.len();
            }
            text(s.to_string())
        }
    }
}

fn replace(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    let start = c.num(&a[1])?.trunc();
    let n = c.num(&a[2])?.trunc();
    let new = c.text(&a[3])?;
    if start < 1.0 || n < 0.0 {
        return Err(ErrorKind::Value);
    }
    let chars: Vec<char> = s.chars().collect();
    let from = (start as usize - 1).min(chars.len());
    let to = (from + n as usize).min(chars.len());
    let mut out: String = chars[..from].iter().collect();
    out.push_str(&new);
    out.extend(chars[to..].iter());
    text(out)
}

/// Shared by FIND and SEARCH. Positions are counted in characters, from 1.
fn find_impl(c: &EvalCtx, a: &[Operand], search: bool) -> FnResult {
    let needle = c.text(&a[0])?;
    let hay = c.text(&a[1])?;
    let start = c.num_or(a, 2, 1.0)?.trunc();
    let hay_chars: Vec<char> = hay.chars().collect();
    if start < 1.0 || start as usize > hay_chars.len() + 1 {
        return Err(ErrorKind::Value);
    }
    let from = start as usize - 1;
    if needle.is_empty() {
        return num(start);
    }
    if search {
        let pattern = format!("{}*", &*needle);
        for i in from..hay_chars.len() {
            let rest: String = hay_chars[i..].iter().collect();
            let hit = if has_wildcards(&needle) {
                wildcard_match(&pattern, &rest)
            } else {
                rest.to_lowercase().starts_with(&needle.to_lowercase())
            };
            if hit {
                return num(i as f64 + 1.0);
            }
        }
        Err(ErrorKind::Value)
    } else {
        let needle_chars: Vec<char> = needle.chars().collect();
        if needle_chars.len() > hay_chars.len() {
            return Err(ErrorKind::Value);
        }
        for i in from..=hay_chars.len() - needle_chars.len() {
            if hay_chars[i..i + needle_chars.len()] == needle_chars[..] {
                return num(i as f64 + 1.0);
            }
        }
        Err(ErrorKind::Value)
    }
}

fn find(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    find_impl(c, a, false)
}

fn search(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    find_impl(c, a, true)
}

fn rept(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    let n = count_arg(c, a, 1, 0.0)?;
    if s.chars().count().saturating_mul(n) > MAX_TEXT {
        return Err(ErrorKind::Value);
    }
    text(s.repeat(n))
}

fn text_fn(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let v = c.scalar(&a[0]);
    let code = c.text(&a[1])?;
    let v = match &v {
        Value::Error(e) => return Err(*e),
        Value::Text(s) => match text_to_number(s) {
            Some((n, _)) => Value::Number(n),
            None => v,
        },
        Value::Empty => Value::Number(0.0),
        _ => v,
    };
    text(format_value(&v, &code).text)
}

fn value(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    match c.scalar(&a[0]) {
        Value::Number(n) => num(n),
        Value::Empty => num(0.0),
        Value::Text(s) => match text_to_number(&s) {
            Some((n, _)) => num(n),
            None => Err(ErrorKind::Value),
        },
        Value::Error(e) => Err(e),
        _ => Err(ErrorKind::Value),
    }
}

fn numbervalue(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    let decimal = match c.opt(a, 1) {
        Some(op) => c.text(op)?.chars().next().ok_or(ErrorKind::Value)?,
        None => '.',
    };
    let group = match c.opt(a, 2) {
        Some(op) => c.text(op)?.chars().next().ok_or(ErrorKind::Value)?,
        None => ',',
    };
    if decimal == group {
        return Err(ErrorKind::Value);
    }
    let mut clean = String::new();
    let mut percents = 0;
    let mut seen_decimal = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if ch == group {
            if seen_decimal {
                return Err(ErrorKind::Value);
            }
            continue;
        }
        if ch == decimal {
            if seen_decimal {
                return Err(ErrorKind::Value);
            }
            seen_decimal = true;
            clean.push('.');
        } else if ch == '%' {
            percents += 1;
        } else {
            clean.push(ch);
        }
    }
    if clean.is_empty() {
        return num(0.0);
    }
    let (n, _) = text_to_number(&clean).ok_or(ErrorKind::Value)?;
    num(n / 100f64.powi(percents))
}

fn exact(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    boolean(c.text(&a[0])? == c.text(&a[1])?)
}

fn char_fn(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let n = c.num(&a[0])?.trunc();
    if !(1.0..=255.0).contains(&n) {
        return Err(ErrorKind::Value);
    }
    text(
        char::from_u32(n as u32)
            .map(String::from)
            .unwrap_or_default(),
    )
}

fn code(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    let ch = s.chars().next().ok_or(ErrorKind::Value)?;
    num(if (ch as u32) < 256 {
        ch as u32 as f64
    } else {
        63.0
    })
}

fn unichar(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let n = c.num(&a[0])?.trunc();
    if n < 1.0 {
        return Err(ErrorKind::Value);
    }
    match char::from_u32(n as u32) {
        Some(ch) => text(ch.to_string()),
        None => Err(ErrorKind::NA),
    }
}

fn unicode(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    num(s.chars().next().ok_or(ErrorKind::Value)? as u32 as f64)
}

fn t(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    match c.scalar(&a[0]) {
        Value::Text(s) => val(Value::Text(s)),
        Value::Error(e) => Err(e),
        _ => text(""),
    }
}

fn group_thousands(digits: &str) -> String {
    let mut out = String::new();
    let n = digits.len();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (n - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// A number with a fixed count of decimals (negative counts round to tens, hundreds…).
fn fixed_text(x: f64, decimals: i32, commas: bool) -> String {
    let rounded = round_half_away(x, decimals);
    let body = format_number(
        rounded.abs(),
        &format!("0.{}", "0".repeat(decimals.max(0) as usize)),
    )
    .text;
    let body = if decimals <= 0 {
        body.trim_end_matches('.').to_string()
    } else {
        body
    };
    let (int, frac) = match body.split_once('.') {
        Some((i, f)) => (i.to_string(), Some(f.to_string())),
        None => (body, None),
    };
    let int = if commas { group_thousands(&int) } else { int };
    let mut out = String::new();
    if rounded < 0.0 {
        out.push('-');
    }
    out.push_str(&int);
    if let Some(f) = frac {
        out.push('.');
        out.push_str(&f);
    }
    out
}

fn fixed(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    let decimals = c.num_or(a, 1, 2.0)?.trunc();
    let no_commas = c.truth_or(a, 2, false)?;
    if decimals > 127.0 {
        return Err(ErrorKind::Value);
    }
    text(fixed_text(x, decimals as i32, !no_commas))
}

fn dollar(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    let decimals = c.num_or(a, 1, 2.0)?.trunc();
    if decimals > 127.0 {
        return Err(ErrorKind::Value);
    }
    let body = fixed_text(x.abs(), decimals as i32, true);
    let negative = round_half_away(x, decimals as i32) < 0.0;
    text(if negative {
        format!("(${body})")
    } else {
        format!("${body}")
    })
}

/// Character offsets of every occurrence of `needle` in `hay`.
fn occurrences(hay: &str, needle: &str, ignore_case: bool) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    if needle.is_empty() {
        return out;
    }
    let (h, n) = if ignore_case {
        (hay.to_lowercase(), needle.to_lowercase())
    } else {
        (hay.to_string(), needle.to_string())
    };
    // Lower-casing can change byte lengths; fall back to the original text if it did.
    let (h, n) = if h.len() == hay.len() {
        (h, n)
    } else {
        (hay.to_string(), needle.to_string())
    };
    let mut from = 0;
    while let Some(p) = h[from..].find(&n) {
        out.push((from + p, from + p + n.len()));
        from += p + n.len();
    }
    out
}

fn text_around(c: &EvalCtx, a: &[Operand], before: bool) -> FnResult {
    let s = c.text(&a[0])?;
    let delimiter = c.text(&a[1])?;
    let instance = c.num_or(a, 2, 1.0)?.trunc();
    let ignore_case = c.num_or(a, 3, 0.0)? != 0.0;
    let match_end = c.num_or(a, 4, 0.0)? != 0.0;
    if instance == 0.0 {
        return Err(ErrorKind::Value);
    }
    let fallback = |c: &EvalCtx| match c.opt(a, 5) {
        Some(op) => Ok(Operand::Val(c.scalar(op))),
        None => Err(ErrorKind::NA),
    };
    if delimiter.is_empty() {
        return text(if before == (instance > 0.0) {
            String::new()
        } else {
            s.to_string()
        });
    }
    let mut hits = occurrences(&s, &delimiter, ignore_case);
    if match_end {
        // The end of the text counts as one more delimiter.
        if instance > 0.0 {
            hits.push((s.len(), s.len()));
        } else {
            hits.insert(0, (0, 0));
        }
    }
    let k = instance.abs() as usize;
    if k > hits.len() {
        return fallback(c);
    }
    let (start, end) = if instance > 0.0 {
        hits[k - 1]
    } else {
        hits[hits.len() - k]
    };
    text(if before {
        s[..start].to_string()
    } else {
        s[end..].to_string()
    })
}

fn textbefore(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    text_around(c, a, true)
}

fn textafter(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    text_around(c, a, false)
}

fn split_on(s: &str, delimiter: &str, ignore_case: bool) -> Vec<String> {
    if delimiter.is_empty() {
        return vec![s.to_string()];
    }
    let mut out = Vec::new();
    let mut from = 0;
    for (start, end) in occurrences(s, delimiter, ignore_case) {
        out.push(s[from..start].to_string());
        from = end;
    }
    out.push(s[from..].to_string());
    out
}

fn textsplit(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    let col_delim = match c.opt(a, 1) {
        Some(op) => c.text(op)?.to_string(),
        None => String::new(),
    };
    let row_delim = match c.opt(a, 2) {
        Some(op) => c.text(op)?.to_string(),
        None => String::new(),
    };
    let ignore_empty = c.truth_or(a, 3, false)?;
    let ignore_case = c.num_or(a, 4, 0.0)? != 0.0;
    let pad = match c.opt(a, 5) {
        Some(op) => c.scalar(op),
        None => Value::Error(ErrorKind::NA),
    };
    if col_delim.is_empty() && row_delim.is_empty() {
        return Err(ErrorKind::Value);
    }
    let mut rows: Vec<Vec<Value>> = Vec::new();
    for line in split_on(&s, &row_delim, ignore_case) {
        if ignore_empty && line.is_empty() && !row_delim.is_empty() {
            continue;
        }
        let cells: Vec<Value> = split_on(&line, &col_delim, ignore_case)
            .into_iter()
            .filter(|p| !(ignore_empty && p.is_empty()))
            .map(Value::from)
            .collect();
        rows.push(cells);
    }
    let width = rows.iter().map(|r| r.len()).max().unwrap_or(0).max(1);
    for r in &mut rows {
        r.resize(width, pad.clone());
    }
    if rows.is_empty() {
        rows.push(vec![Value::text("")]);
    }
    Ok(Operand::Val(Value::from(Array::from_rows(rows))))
}

fn encodeurl(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    text(out)
}

fn valuetotext(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let v = c.scalar(&a[0]);
    let strict = c.num_or(a, 1, 0.0)? != 0.0;
    match v {
        Value::Text(s) if strict => text(format!("\"{}\"", s.replace('"', "\"\""))),
        Value::Error(e) => text(e.as_str()),
        other => text(to_text(&other)?.to_string()),
    }
}

fn arraytotext(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let arr = c.array(&a[0]);
    let strict = c.num_or(a, 1, 0.0)? != 0.0;
    let show = |v: &Value| match v {
        Value::Text(s) if strict => format!("\"{}\"", s.replace('"', "\"\"")),
        Value::Error(e) => e.as_str().to_string(),
        other => to_text(other).map(|s| s.to_string()).unwrap_or_default(),
    };
    if !strict {
        let parts: Vec<String> = arr.values().iter().map(show).collect();
        return text(parts.join(", "));
    }
    let mut out = String::from("{");
    for r in 0..arr.rows() {
        if r > 0 {
            out.push(';');
        }
        let cells: Vec<String> = arr.row(r).iter().map(show).collect();
        out.push_str(&cells.join(","));
    }
    out.push('}');
    text(out)
}

pub(crate) static FUNCS: &[FuncSpec] = &[
    func!(
        "CONCATENATE",
        1,
        VAR,
        NONE,
        0,
        Text,
        concatenate,
        "CONCATENATE(text1, [text2], ...)",
        "Joins pieces of text into one."
    ),
    func!(
        "CONCAT",
        1,
        VAR,
        ALL,
        XLFN,
        Text,
        concat,
        "CONCAT(text1, [text2], ...)",
        "Joins text from values and whole ranges into one."
    ),
    func!(
        "TEXTJOIN",
        3,
        VAR,
        !0b11,
        XLFN,
        Text,
        textjoin,
        "TEXTJOIN(delimiter, ignore_empty, text1, [text2], ...)",
        "Joins text with a delimiter between the pieces."
    ),
    func!(
        "LEFT",
        1,
        2,
        NONE,
        0,
        Text,
        left,
        "LEFT(text, [count])",
        "Gives the first characters of a text."
    ),
    func!(
        "RIGHT",
        1,
        2,
        NONE,
        0,
        Text,
        right,
        "RIGHT(text, [count])",
        "Gives the last characters of a text."
    ),
    func!(
        "MID",
        3,
        3,
        NONE,
        0,
        Text,
        mid,
        "MID(text, start, count)",
        "Gives characters from the middle of a text."
    ),
    func!(
        "LEN",
        1,
        1,
        NONE,
        0,
        Text,
        len,
        "LEN(text)",
        "Counts the characters in a text."
    ),
    func!(
        "LOWER",
        1,
        1,
        NONE,
        0,
        Text,
        lower,
        "LOWER(text)",
        "Converts text to lower case."
    ),
    func!(
        "UPPER",
        1,
        1,
        NONE,
        0,
        Text,
        upper,
        "UPPER(text)",
        "Converts text to upper case."
    ),
    func!(
        "PROPER",
        1,
        1,
        NONE,
        0,
        Text,
        proper,
        "PROPER(text)",
        "Capitalises the first letter of every word."
    ),
    func!(
        "TRIM",
        1,
        1,
        NONE,
        0,
        Text,
        trim,
        "TRIM(text)",
        "Removes extra spaces, leaving single spaces between words."
    ),
    func!(
        "CLEAN",
        1,
        1,
        NONE,
        0,
        Text,
        clean,
        "CLEAN(text)",
        "Removes characters that cannot be printed."
    ),
    func!(
        "SUBSTITUTE",
        3,
        4,
        NONE,
        0,
        Text,
        substitute,
        "SUBSTITUTE(text, old_text, new_text, [instance])",
        "Replaces one piece of text with another."
    ),
    func!(
        "REPLACE",
        4,
        4,
        NONE,
        0,
        Text,
        replace,
        "REPLACE(old_text, start, count, new_text)",
        "Replaces characters at a position with new text."
    ),
    func!(
        "FIND",
        2,
        3,
        NONE,
        0,
        Text,
        find,
        "FIND(find_text, within_text, [start])",
        "Gives the position of one text inside another, matching case."
    ),
    func!(
        "SEARCH",
        2,
        3,
        NONE,
        0,
        Text,
        search,
        "SEARCH(find_text, within_text, [start])",
        "Gives the position of one text inside another, ignoring case and allowing wildcards."
    ),
    func!(
        "REPT",
        2,
        2,
        NONE,
        0,
        Text,
        rept,
        "REPT(text, times)",
        "Repeats text a number of times."
    ),
    func!(
        "TEXT",
        2,
        2,
        NONE,
        0,
        Text,
        text_fn,
        "TEXT(value, format)",
        "Formats a value as text using a number format code."
    ),
    func!(
        "VALUE",
        1,
        1,
        NONE,
        0,
        Text,
        value,
        "VALUE(text)",
        "Converts text that looks like a number into a number."
    ),
    func!(
        "NUMBERVALUE",
        1,
        3,
        NONE,
        XLFN,
        Text,
        numbervalue,
        "NUMBERVALUE(text, [decimal_separator], [group_separator])",
        "Converts text to a number using the separators you name."
    ),
    func!(
        "EXACT",
        2,
        2,
        NONE,
        0,
        Text,
        exact,
        "EXACT(text1, text2)",
        "Checks whether two texts are identical, including case."
    ),
    func!(
        "CHAR",
        1,
        1,
        NONE,
        0,
        Text,
        char_fn,
        "CHAR(number)",
        "Gives the character with a code from 1 to 255."
    ),
    func!(
        "CODE",
        1,
        1,
        NONE,
        0,
        Text,
        code,
        "CODE(text)",
        "Gives the code of the first character of a text."
    ),
    func!(
        "UNICHAR",
        1,
        1,
        NONE,
        XLFN,
        Text,
        unichar,
        "UNICHAR(number)",
        "Gives the character for a Unicode code point."
    ),
    func!(
        "UNICODE",
        1,
        1,
        NONE,
        XLFN,
        Text,
        unicode,
        "UNICODE(text)",
        "Gives the Unicode code point of the first character."
    ),
    func!(
        "T",
        1,
        1,
        NONE,
        0,
        Text,
        t,
        "T(value)",
        "Returns the value if it is text, and empty text otherwise."
    ),
    func!(
        "FIXED",
        1,
        3,
        NONE,
        0,
        Text,
        fixed,
        "FIXED(number, [decimals], [no_commas])",
        "Formats a number as text with a fixed number of decimals."
    ),
    func!(
        "DOLLAR",
        1,
        2,
        NONE,
        0,
        Text,
        dollar,
        "DOLLAR(number, [decimals])",
        "Formats a number as text in dollars."
    ),
    func!(
        "TEXTBEFORE",
        2,
        6,
        NONE,
        XLFN,
        Text,
        textbefore,
        "TEXTBEFORE(text, delimiter, [instance], [match_mode], [match_end], [if_not_found])",
        "Gives the text that comes before a delimiter."
    ),
    func!(
        "TEXTAFTER",
        2,
        6,
        NONE,
        XLFN,
        Text,
        textafter,
        "TEXTAFTER(text, delimiter, [instance], [match_mode], [match_end], [if_not_found])",
        "Gives the text that comes after a delimiter."
    ),
    func!(
        "TEXTSPLIT",
        2,
        6,
        NONE,
        XLFN,
        Text,
        textsplit,
        "TEXTSPLIT(text, col_delimiter, [row_delimiter], [ignore_empty], [match_mode], [pad_with])",
        "Splits text into columns and rows at delimiters."
    ),
    func!(
        "ENCODEURL",
        1,
        1,
        NONE,
        XLFN,
        Text,
        encodeurl,
        "ENCODEURL(text)",
        "Escapes text so it can be used inside a web address."
    ),
    func!(
        "VALUETOTEXT",
        1,
        2,
        NONE,
        XLFN,
        Text,
        valuetotext,
        "VALUETOTEXT(value, [format])",
        "Gives any value as text."
    ),
    func!(
        "ARRAYTOTEXT",
        1,
        2,
        1,
        XLFN,
        Text,
        arraytotext,
        "ARRAYTOTEXT(array, [format])",
        "Lists the values of an array as one text."
    ),
];
