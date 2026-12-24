//! Comma, semicolon and tab separated text.

use calx_core::numfmt::{is_date_format, number_to_text};
use calx_core::{Value, Workbook, MAX_COLS, MAX_ROWS};

/// How to read or write delimited text.
#[derive(Clone, Debug, Default)]
pub struct CsvOptions {
    /// The separator. `None` detects comma, semicolon or tab when reading
    /// and means a comma when writing.
    pub delimiter: Option<u8>,
    /// Reading: treat fields that start with `=` as formulas instead of text.
    /// Writing: write formulas instead of their results.
    pub formulas: bool,
}

/// Splits text into records. Lazy, so that detection can stop early.
struct Records<'a> {
    text: &'a str,
    pos: usize,
    delimiter: u8,
}

impl Iterator for Records<'_> {
    type Item = Vec<String>;

    fn next(&mut self) -> Option<Vec<String>> {
        let bytes = self.text.as_bytes();
        if self.pos >= bytes.len() {
            return None;
        }
        let mut record = Vec::new();
        loop {
            let mut field = String::new();
            if bytes.get(self.pos) == Some(&b'"') {
                self.pos += 1;
                loop {
                    let rest = &self.text[self.pos..];
                    let Some(q) = rest.find('"') else {
                        // The closing quote is missing: the rest of the file is the field.
                        field.push_str(rest);
                        self.pos = bytes.len();
                        break;
                    };
                    field.push_str(&rest[..q]);
                    self.pos += q + 1;
                    if bytes.get(self.pos) != Some(&b'"') {
                        break;
                    }
                    field.push('"');
                    self.pos += 1;
                }
            }
            // The unquoted field, or whatever follows a closing quote. All the
            // bytes looked for are ASCII, so the slices fall on characters.
            let start = self.pos;
            while let Some(&b) = bytes.get(self.pos) {
                if b == self.delimiter || b == b'\n' || b == b'\r' {
                    break;
                }
                self.pos += 1;
            }
            field.push_str(&self.text[start..self.pos]);
            record.push(field);
            match bytes.get(self.pos) {
                Some(&b) if b == self.delimiter => self.pos += 1,
                Some(b'\r') => {
                    self.pos += if bytes.get(self.pos + 1) == Some(&b'\n') {
                        2
                    } else {
                        1
                    };
                    return Some(record);
                }
                Some(_) => {
                    self.pos += 1;
                    return Some(record);
                }
                None => return Some(record),
            }
        }
    }
}

/// Picks the separator that splits the first lines most evenly. Between
/// equals, tabs beat semicolons beat commas: commas also turn up inside
/// numbers, and tabs hardly ever inside text.
fn detect(text: &str) -> u8 {
    let mut best = (0usize, b',');
    for delimiter in *b"\t;," {
        let counts: Vec<usize> = Records {
            text,
            pos: 0,
            delimiter,
        }
        .take(20)
        .filter(|r| r.len() > 1 || !r[0].is_empty())
        .map(|r| r.len())
        .collect();
        let most_common = counts
            .iter()
            .filter(|&&n| n > 1)
            .map(|n| counts.iter().filter(|m| *m == n).count())
            .max();
        if let Some(score) = most_common {
            if score > best.0 {
                best = (score, delimiter);
            }
        }
    }
    best.1
}

/// Reads delimited text. Also reports whether all of it fitted on the sheet.
pub(crate) fn parse(text: &str, opts: &CsvOptions) -> (Workbook, bool) {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    // Only an ASCII separator can be searched for byte by byte.
    let delimiter = opts
        .delimiter
        .filter(u8::is_ascii)
        .unwrap_or_else(|| detect(text));
    let mut wb = Workbook::new();
    wb.set_recording(false);
    let mut complete = true;
    for (r, record) in (Records {
        text,
        pos: 0,
        delimiter,
    })
    .enumerate()
    {
        if r >= MAX_ROWS as usize {
            complete = false;
            break;
        }
        complete &= record.len() <= MAX_COLS as usize;
        for (c, field) in record.iter().take(MAX_COLS as usize).enumerate() {
            let (r, c) = (r as u32, c as u32);
            // A formula that does not parse is kept as text, like any other `=`.
            let as_text = field.starts_with('=') && !opts.formulas;
            if as_text || wb.set_input(0, r, c, field).is_err() {
                wb.set_value(0, r, c, Value::text(field));
            }
        }
    }
    wb.recalc_all();
    wb.set_recording(true);
    wb.clear_history();
    (wb, complete)
}

/// Reads delimited text into a workbook with one sheet called `Sheet1`.
/// Fields are interpreted the way typing them into a cell would be.
pub fn read_csv(text: &str, opts: &CsvOptions) -> Workbook {
    parse(text, opts).0
}

/// Writes one sheet as delimited text with CRLF line ends. A sheet that does
/// not exist gives an empty string.
pub fn write_csv(wb: &Workbook, sheet: usize, opts: &CsvOptions) -> String {
    let mut out = String::new();
    let Some(s) = wb.sheets().get(sheet) else {
        return out;
    };
    let delimiter = opts.delimiter.filter(u8::is_ascii).unwrap_or(b',') as char;
    let (rows, cols) = s.used_size();
    for r in 0..rows {
        for c in 0..cols {
            if c > 0 {
                out.push(delimiter);
            }
            let Some(cell) = s.cell(r, c) else {
                continue;
            };
            let formula = if opts.formulas {
                wb.formula_text(sheet, r, c)
            } else {
                None
            };
            let field = match (&formula, &cell.value) {
                (Some(f), _) => f.clone(),
                // The array formula next to it will fill this cell again.
                (None, _) if opts.formulas && cell.is_spilled() => String::new(),
                (None, Value::Number(n)) => {
                    if is_date_format(&wb.styles().get(cell.style).num_fmt) {
                        wb.display_text(sheet, r, c)
                    } else {
                        number_to_text(*n)
                    }
                }
                (None, Value::Text(t)) => t.to_string(),
                (None, Value::Bool(b)) => if *b { "TRUE" } else { "FALSE" }.to_string(),
                (None, Value::Error(e)) => e.as_str().to_string(),
                (None, Value::Empty | Value::Array(_)) => String::new(),
            };
            if field.contains([delimiter, '"', '\n', '\r']) {
                out.push('"');
                out.push_str(&field.replace('"', "\"\""));
                out.push('"');
            } else {
                out.push_str(&field);
            }
        }
        out.push_str("\r\n");
    }
    out
}

/// Bytes 0x80 to 0x9F in the Windows-1252 code page.
#[cfg(not(target_arch = "wasm32"))]
const CP1252: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž', '\u{8F}',
    '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}', 'ž', 'Ÿ',
];

/// The bytes of a text file as text, with warnings.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn decode(bytes: &[u8]) -> (String, Vec<String>) {
    if !bytes.starts_with(&[0xFF, 0xFE])
        && !bytes.starts_with(&[0xFE, 0xFF])
        && std::str::from_utf8(bytes).is_err()
    {
        let text = bytes
            .iter()
            .map(|&b| match b {
                0x80..=0x9F => CP1252[(b - 0x80) as usize],
                _ => b as char,
            })
            .collect();
        return (
            text,
            vec![
                "The file is not UTF-8; it was read as Windows-1252 (Western European) text."
                    .into(),
            ],
        );
    }
    (crate::xml::decode(bytes), Vec::new())
}
