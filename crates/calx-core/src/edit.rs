//! Copying, pasting, filling and sorting.

use std::cmp::Ordering;

use crate::addr::{SheetId, MAX_COLS, MAX_ROWS};
use crate::date::{DAY_NAMES, MONTH_NAMES};
use crate::eval::sort_order;
use crate::numfmt;
use crate::style::StyleId;
use crate::util::snap15;
use crate::value::Value;
use crate::workbook::{Content, Workbook};

/// One copied cell.
#[derive(Clone, Debug)]
pub struct ClipCell {
    pub content: Content,
    pub style: StyleId,
    /// The value the cell showed when it was copied.
    pub value: Value,
}

/// A copied block of cells, remembered with where it came from so that
/// relative references can be adjusted when it is pasted.
#[derive(Clone, Debug)]
pub struct Clip {
    pub rows: u32,
    pub cols: u32,
    /// Row by row.
    pub cells: Vec<ClipCell>,
    pub sheet: SheetId,
    pub row: u32,
    pub col: u32,
}

/// What a paste brings along.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paste {
    /// Contents and formatting.
    All,
    /// The values as they were shown, without formulas or formatting.
    Values,
    /// Contents only.
    Formulas,
    /// Formatting only.
    Formats,
}

type Block = (u32, u32, u32, u32);

/// A run of values a fill can continue.
enum Series {
    /// `a + b * index`
    Linear(f64, f64),
    /// Text ending in a number: prefix, first number, step, digit width.
    Numbered(String, f64, f64, usize),
    /// A cycle through a list of names, starting at an index with a step.
    Named(&'static [&'static str], usize, i64, Case, bool),
    /// Nothing to continue: repeat the source cells.
    Repeat,
}

#[derive(Clone, Copy)]
enum Case {
    Title,
    Upper,
    Lower,
}

fn apply_case(s: &str, case: Case) -> String {
    match case {
        Case::Title => s.to_string(),
        Case::Upper => s.to_uppercase(),
        Case::Lower => s.to_lowercase(),
    }
}

/// Recognises `Mon`, `monday`, `JAN`, `January`…: the list, the position,
/// the capitalisation, and whether the short three-letter form was used.
fn named_item(s: &str) -> Option<(&'static [&'static str], usize, Case, bool)> {
    let case = if s.len() > 1 && s == s.to_uppercase() {
        Case::Upper
    } else if s == s.to_lowercase() {
        Case::Lower
    } else {
        Case::Title
    };
    let lists: [&'static [&'static str]; 2] = [&MONTH_NAMES, &DAY_NAMES];
    for list in lists {
        for (i, name) in list.iter().enumerate() {
            if s.eq_ignore_ascii_case(name) && s.len() > 3 {
                return Some((list, i, case, false));
            }
            if s.len() == 3 && name[..3].eq_ignore_ascii_case(s) {
                return Some((list, i, case, name.len() == 3));
            }
        }
    }
    None
}

/// Splits `Item 12` into `("Item ", 12, 2)`.
fn numbered_text(s: &str) -> Option<(&str, f64, usize)> {
    let digits = s.chars().rev().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 || digits == s.len() || digits > 15 {
        return None;
    }
    let (prefix, tail) = s.split_at(s.len() - digits);
    Some((prefix, tail.parse().ok()?, digits))
}

fn detect_series(line: &[ClipCell], date_like: bool) -> Series {
    let n = line.len();
    if line
        .iter()
        .any(|c| matches!(c.content, Content::Formula(_)))
    {
        return Series::Repeat;
    }
    // Numbers: two or more continue their trend; a lone date counts up by days.
    let numbers: Option<Vec<f64>> = line
        .iter()
        .map(|c| match &c.content {
            Content::Value(Value::Number(x)) => Some(*x),
            _ => None,
        })
        .collect();
    if let Some(ys) = numbers {
        if n == 1 {
            return if date_like {
                Series::Linear(ys[0], 1.0)
            } else {
                Series::Repeat
            };
        }
        let mean_x = (n as f64 - 1.0) / 2.0;
        let mean_y = ys.iter().sum::<f64>() / n as f64;
        let (mut sxy, mut sxx) = (0.0, 0.0);
        for (i, y) in ys.iter().enumerate() {
            sxy += (i as f64 - mean_x) * (y - mean_y);
            sxx += (i as f64 - mean_x) * (i as f64 - mean_x);
        }
        let b = sxy / sxx;
        return Series::Linear(mean_y - b * mean_x, b);
    }
    let texts: Option<Vec<&str>> = line
        .iter()
        .map(|c| match &c.content {
            Content::Value(Value::Text(s)) => Some(&**s),
            _ => None,
        })
        .collect();
    let Some(texts) = texts else {
        return Series::Repeat;
    };
    // Month and day names.
    let named: Option<Vec<_>> = texts.iter().map(|s| named_item(s)).collect();
    if let Some(items) = named {
        let (list, first, case, short) = items[0];
        let same_list = items
            .iter()
            .all(|(l, _, _, s)| std::ptr::eq(*l, list) && *s == short);
        if same_list {
            let len = list.len() as i64;
            let step = if n == 1 {
                1
            } else {
                (items[1].1 as i64 - first as i64).rem_euclid(len)
            };
            let consistent = items
                .iter()
                .enumerate()
                .all(|(i, it)| it.1 as i64 == (first as i64 + step * i as i64).rem_euclid(len));
            if consistent && step != 0 {
                return Series::Named(list, first, step, case, short || texts[0].len() == 3);
            }
        }
    }
    // Text that ends in a number.
    let parts: Option<Vec<_>> = texts.iter().map(|s| numbered_text(s)).collect();
    if let Some(parts) = parts {
        let (prefix, first, width) = parts[0];
        if parts.iter().all(|p| p.0 == prefix) {
            let step = if n == 1 { 1.0 } else { parts[1].1 - first };
            let consistent = parts
                .iter()
                .enumerate()
                .all(|(i, p)| p.1 == first + step * i as f64);
            if consistent {
                let padded = texts[0][prefix.len()..].starts_with('0') && width > 1;
                return Series::Numbered(
                    prefix.to_string(),
                    first,
                    step,
                    if padded { width } else { 0 },
                );
            }
        }
    }
    Series::Repeat
}

impl Workbook {
    /// Cuts a selection down to the part of the sheet that holds anything,
    /// so that selecting a whole column does not mean a million rows.
    fn occupied(&self, sheet: usize, area: Block) -> Block {
        let (rows, cols) = self.sheet(sheet).extent();
        let (r1, c1, r2, c2) = area;
        (
            r1,
            c1,
            r2.min(rows.max(r1 + 1) - 1),
            c2.min(cols.max(c1 + 1) - 1),
        )
    }

    /// Copies a block of cells.
    pub fn copy(&self, sheet: usize, area: Block) -> Clip {
        let (r1, c1, r2, c2) = self.occupied(sheet, area);
        let mut cells = Vec::with_capacity(((r2 - r1 + 1) as usize) * ((c2 - c1 + 1) as usize));
        for r in r1..=r2 {
            for c in c1..=c2 {
                let snap = self.snap(sheet, r, c);
                cells.push(ClipCell {
                    content: snap.content,
                    style: snap.style,
                    value: self.value(sheet, r, c).clone(),
                });
            }
        }
        Clip {
            rows: r2 - r1 + 1,
            cols: c2 - c1 + 1,
            cells,
            sheet: self.sheet(sheet).id(),
            row: r1,
            col: c1,
        }
    }

    /// Pastes a copied block with its top-left corner at the top-left of
    /// `target`. If `target` is a whole multiple of the block, the block is
    /// repeated to fill it. With `shift`, relative references in formulas
    /// move with the cells (a copy); without it they stay as they are (a cut).
    /// Returns the block that was written.
    pub fn paste(
        &mut self,
        sheet: usize,
        target: Block,
        clip: &Clip,
        what: Paste,
        shift: bool,
    ) -> Block {
        let (tr1, tc1, tr2, tc2) = target;
        if clip.rows == 0 || clip.cols == 0 {
            return target;
        }
        let (th, tw) = (tr2 - tr1 + 1, tc2 - tc1 + 1);
        let mut reps_r = if th % clip.rows == 0 {
            th / clip.rows
        } else {
            1
        };
        let mut reps_c = if tw % clip.cols == 0 {
            tw / clip.cols
        } else {
            1
        };
        if (clip.rows as u64 * reps_r as u64) * (clip.cols as u64 * reps_c as u64) > 4_000_000 {
            reps_r = 1;
            reps_c = 1;
        }
        let (rows, cols) = (clip.rows * reps_r, clip.cols * reps_c);
        self.begin_group();
        for i in 0..rows {
            for j in 0..cols {
                let (r, c) = (tr1 as u64 + i as u64, tc1 as u64 + j as u64);
                if r >= MAX_ROWS as u64 || c >= MAX_COLS as u64 {
                    continue;
                }
                let (si, sj) = (i % clip.rows, j % clip.cols);
                let src = &clip.cells[(si * clip.cols + sj) as usize];
                let dr = r as i64 - (clip.row + si) as i64;
                let dc = c as i64 - (clip.col + sj) as i64;
                let content = match what {
                    Paste::Formats => None,
                    Paste::Values => Some(match &src.value {
                        Value::Empty => Content::Empty,
                        v => Content::Value(v.clone()),
                    }),
                    Paste::All | Paste::Formulas => Some(match &src.content {
                        Content::Formula(e) if shift => Content::Formula(e.shifted(dr, dc)),
                        other => other.clone(),
                    }),
                };
                let style = match what {
                    Paste::All | Paste::Formats => Some(src.style),
                    _ => None,
                };
                self.put(sheet, r as u32, c as u32, content, style);
            }
        }
        self.end_group();
        (
            tr1,
            tc1,
            (tr1 + rows - 1).min(MAX_ROWS - 1),
            (tc1 + cols - 1).min(MAX_COLS - 1),
        )
    }

    /// The block as tab-separated text, the way other programs expect it
    /// on the clipboard.
    pub fn to_tsv(&self, sheet: usize, area: Block) -> String {
        let (r1, c1, r2, c2) = self.occupied(sheet, area);
        let mut out = String::new();
        for r in r1..=r2 {
            for c in c1..=c2 {
                if c > c1 {
                    out.push('\t');
                }
                let text = self.display_text(sheet, r, c);
                if text.contains(['\t', '\n', '"']) {
                    out.push('"');
                    out.push_str(&text.replace('"', "\"\""));
                    out.push('"');
                } else {
                    out.push_str(&text);
                }
            }
            out.push('\n');
        }
        out
    }

    /// Pastes tab-separated text (from another program) starting at a
    /// cell. Each field is interpreted as if it had been typed.
    pub fn paste_text(&mut self, sheet: usize, row: u32, col: u32, text: &str) -> Block {
        let mut rows: Vec<Vec<String>> = vec![Vec::new()];
        let mut field = String::new();
        let mut quoted = false;
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if quoted {
                if ch == '"' {
                    if chars.peek() == Some(&'"') {
                        field.push('"');
                        chars.next();
                    } else {
                        quoted = false;
                    }
                } else {
                    field.push(ch);
                }
                continue;
            }
            match ch {
                '"' if field.is_empty() => quoted = true,
                '\t' => rows.last_mut().unwrap().push(std::mem::take(&mut field)),
                '\r' => {}
                '\n' => {
                    rows.last_mut().unwrap().push(std::mem::take(&mut field));
                    rows.push(Vec::new());
                }
                other => field.push(other),
            }
        }
        if !field.is_empty() || !rows.last().is_some_and(Vec::is_empty) {
            rows.last_mut().unwrap().push(field);
        }
        if rows.last().is_some_and(Vec::is_empty) {
            rows.pop();
        }
        let width = rows.iter().map(Vec::len).max().unwrap_or(0) as u32;
        let height = rows.len() as u32;
        if width == 0 || height == 0 {
            return (row, col, row, col);
        }
        self.begin_group();
        for (i, line) in rows.iter().enumerate() {
            for (j, value) in line.iter().enumerate() {
                let (r, c) = (row + i as u32, col + j as u32);
                if self.set_input(sheet, r, c, value).is_err() {
                    // Not a valid formula: keep it as the text it is.
                    self.set_value(sheet, r, c, Value::text(value));
                }
            }
        }
        self.end_group();
        (row, col, row + height - 1, col + width - 1)
    }

    /// Extends `src` to cover `dst` by dragging its fill handle: formulas
    /// are copied with their references adjusted, number sequences and
    /// names of months and days continue, anything else repeats.
    /// `dst` must contain `src` and differ from it along one axis.
    pub fn fill(&mut self, sheet: usize, src: Block, dst: Block) {
        let (sr1, sc1, sr2, sc2) = src;
        let (dr1, dc1, dr2, dc2) = dst;
        let vertical = dr1 != sr1 || dr2 != sr2;
        self.begin_group();
        let lines: Vec<u32> = if vertical {
            (sc1..=sc2).collect()
        } else {
            (sr1..=sr2).collect()
        };
        for line_at in lines {
            let (first, last) = if vertical { (sr1, sr2) } else { (sc1, sc2) };
            let line: Vec<ClipCell> = (first..=last)
                .map(|p| {
                    let (r, c) = if vertical { (p, line_at) } else { (line_at, p) };
                    let snap = self.snap(sheet, r, c);
                    ClipCell {
                        content: snap.content,
                        style: snap.style,
                        value: self.value(sheet, r, c).clone(),
                    }
                })
                .collect();
            let n = line.len() as i64;
            let date_like = numfmt::is_date_format(&self.styles().get(line[0].style).num_fmt);
            let series = detect_series(&line, date_like);
            let (from, to) = if vertical { (dr1, dr2) } else { (dc1, dc2) };
            for p in from..=to {
                if p >= first && p <= last {
                    continue;
                }
                let k = p as i64 - first as i64;
                let si = k.rem_euclid(n) as usize;
                let source = &line[si];
                let content = match (&source.content, &series) {
                    (Content::Formula(e), _) => {
                        let delta = k - si as i64;
                        Content::Formula(if vertical {
                            e.shifted(delta, 0)
                        } else {
                            e.shifted(0, delta)
                        })
                    }
                    (_, Series::Linear(a, b)) => {
                        Content::Value(Value::Number(snap15(a + b * k as f64)))
                    }
                    (_, Series::Numbered(prefix, start, step, width)) => {
                        let v = (start + step * k as f64).max(0.0);
                        Content::Value(Value::from(format!(
                            "{prefix}{:0width$}",
                            v as u64,
                            width = *width
                        )))
                    }
                    (_, Series::Named(list, start, step, case, short)) => {
                        let len = list.len() as i64;
                        let name = list[(*start as i64 + step * k).rem_euclid(len) as usize];
                        let shown = if *short { &name[..3] } else { name };
                        Content::Value(Value::from(apply_case(shown, *case)))
                    }
                    (other, Series::Repeat) => other.clone(),
                };
                let (r, c) = if vertical { (p, line_at) } else { (line_at, p) };
                self.put(sheet, r, c, Some(content), Some(source.style));
            }
        }
        self.end_group();
    }

    /// Sorts the rows of a block by the values in one of its columns.
    /// Blank cells go last whichever way the sort runs.
    pub fn sort_rows(&mut self, sheet: usize, area: Block, key_col: u32, ascending: bool) {
        let (r1, c1, r2, c2) = self.occupied(sheet, area);
        if r2 <= r1 || key_col < c1 || key_col > c2 {
            return;
        }
        let mut rows: Vec<(u32, Value, Vec<ClipCell>)> = (r1..=r2)
            .map(|r| {
                let cells = (c1..=c2)
                    .map(|c| {
                        let snap = self.snap(sheet, r, c);
                        ClipCell {
                            content: snap.content,
                            style: snap.style,
                            value: self.value(sheet, r, c).clone(),
                        }
                    })
                    .collect();
                (r, self.value(sheet, r, key_col).clone(), cells)
            })
            .collect();
        rows.sort_by(|a, b| match (a.1.is_empty(), b.1.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            _ => {
                let o = sort_order(&a.1, &b.1);
                if ascending {
                    o
                } else {
                    o.reverse()
                }
            }
        });
        self.begin_group();
        for (i, (from, _, cells)) in rows.into_iter().enumerate() {
            let r = r1 + i as u32;
            let delta = r as i64 - from as i64;
            for (j, cell) in cells.into_iter().enumerate() {
                let content = match cell.content {
                    Content::Formula(e) if delta != 0 => Content::Formula(e.shifted(delta, 0)),
                    other => other,
                };
                self.put(sheet, r, c1 + j as u32, Some(content), Some(cell.style));
            }
        }
        self.end_group();
    }
}
