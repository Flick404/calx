//! Compact mirrors of sheet columns.
//!
//! Cells are stored row by row, which suits editing and drawing but makes a
//! pass down one column jump from row to row. A `Column` holds the same
//! values packed together: the numbers in one array, the kind of each value
//! in another, and each distinct piece of text once. Functions that read a
//! whole column (`SUM`, `SUMIFS`, `VLOOKUP`, …) and the bulk evaluation of
//! filled-down formulas work on these mirrors instead of on the cells.
//!
//! A mirror never disagrees with the cells: every write to a cell's value
//! goes through `Sheet::write`, which updates the mirror as well, and
//! anything that moves cells around throws the mirrors away.

use std::sync::{Arc, OnceLock};

use crate::util::FxHashMap;
use crate::value::{ErrorKind, Value};

/// What a row holds.
pub(crate) const NUM: u8 = 0;
pub(crate) const EMPTY: u8 = 1;
pub(crate) const TEXT: u8 = 2;
pub(crate) const BOOL: u8 = 3;
pub(crate) const ERR: u8 = 4;

/// Rows per block. Bulk work goes block by block, and for each block the
/// mirror knows whether it holds nothing but numbers.
pub(crate) const BLOCK: usize = 1024;

/// The values of one column, row 0 first. Rows past the end are empty.
#[derive(Default)]
pub(crate) struct Column {
    pub kinds: Vec<u8>,
    /// The number in a `NUM` row, 0 or 1 in a `BOOL` row, the error's
    /// position in `ErrorKind::ALL` in an `ERR` row, and 0 elsewhere.
    pub nums: Vec<f64>,
    /// For `TEXT` rows, where the text sits in `dict`. Stays empty until
    /// the column holds some text.
    text: Vec<u32>,
    /// Every distinct text in the column (exact, case included).
    pub dict: Vec<Arc<str>>,
    index: FxHashMap<Arc<str>, u32>,
    /// For each block, how many of its rows are not numbers.
    odd: Vec<u32>,
    by_text: OnceLock<TextRows>,
    by_number: OnceLock<Vec<u32>>,
}

/// The text rows grouped by what they hold.
pub(crate) struct TextRows {
    /// The rows holding `dict[i]` are `rows[starts[i]..starts[i + 1]]`, in ascending order.
    starts: Vec<u32>,
    rows: Vec<u32>,
    /// Lower-cased text -> the entries of `dict` that read the same when case is ignored.
    folded: FxHashMap<Box<str>, Vec<u32>>,
}

impl TextRows {
    pub fn rows_of(&self, id: u32) -> &[u32] {
        let i = id as usize;
        &self.rows[self.starts[i] as usize..self.starts[i + 1] as usize]
    }

    /// The dictionary entries equal to `text` when case is ignored.
    pub fn ids_of(&self, text: &str) -> &[u32] {
        match self.folded.get(fold(text).as_str()) {
            Some(ids) => ids,
            None => &[],
        }
    }
}

/// The form in which two texts are equal exactly when `util::eq_text` says so.
pub(crate) fn fold(s: &str) -> String {
    if s.is_ascii() {
        s.to_ascii_lowercase()
    } else {
        s.chars().flat_map(char::to_lowercase).collect()
    }
}

pub(crate) fn error_code(e: ErrorKind) -> f64 {
    e as u8 as f64
}

pub(crate) fn error_of(code: f64) -> ErrorKind {
    ErrorKind::ALL[(code as usize).min(ErrorKind::ALL.len() - 1)]
}

/// How many of these rows hold something other than a number.
fn odd_in(kinds: &[u8]) -> u32 {
    let (eights, rest) = kinds.as_chunks::<8>();
    let mut odd = 0;
    for eight in eights {
        // Mostly there is nothing to count.
        if *eight != [NUM; 8] {
            odd += eight.iter().filter(|k| **k != NUM).count() as u32;
        }
    }
    odd + rest.iter().filter(|k| **k != NUM).count() as u32
}

impl Column {
    /// Mirrors the values of a column.
    pub fn of(values: &[Value]) -> Column {
        let n = values.len();
        let mut c = Column {
            kinds: vec![EMPTY; n],
            nums: vec![0.0; n],
            ..Column::default()
        };
        let mut last: Option<(*const u8, u32)> = None;
        for (r, value) in values.iter().enumerate() {
            match value.scalar() {
                Value::Number(x) => {
                    c.kinds[r] = NUM;
                    c.nums[r] = *x;
                }
                Value::Text(s) => {
                    // Neighbouring cells often share one piece of text.
                    let ptr = s.as_ptr();
                    let id = match last {
                        Some((p, id)) if p == ptr => id,
                        _ => c.intern(s),
                    };
                    last = Some((ptr, id));
                    if c.text.is_empty() {
                        c.text = vec![0; n];
                    }
                    c.kinds[r] = TEXT;
                    c.text[r] = id;
                }
                Value::Bool(b) => {
                    c.kinds[r] = BOOL;
                    c.nums[r] = if *b { 1.0 } else { 0.0 };
                }
                Value::Error(e) => {
                    c.kinds[r] = ERR;
                    c.nums[r] = error_code(*e);
                }
                Value::Empty | Value::Array(_) => {}
            }
        }
        c.odd = c
            .kinds
            .chunks(BLOCK)
            .map(|block| block.iter().filter(|k| **k != NUM).count() as u32)
            .collect();
        c
    }

    pub fn len(&self) -> usize {
        self.kinds.len()
    }

    fn resize(&mut self, len: usize) {
        self.kinds.resize(len, EMPTY);
        self.nums.resize(len, 0.0);
        if !self.text.is_empty() {
            self.text.resize(len, 0);
        }
        let blocks = len.div_ceil(BLOCK);
        let old_blocks = self.odd.len();
        if blocks < old_blocks {
            self.odd.truncate(blocks);
        }
        if let Some(lastb) = self.odd.last_mut() {
            // The last old block may have gained rows, all of them empty.
            let b = old_blocks - 1;
            let end = ((b + 1) * BLOCK).min(len);
            *lastb = self.kinds[b * BLOCK..end]
                .iter()
                .filter(|k| **k != NUM)
                .count() as u32;
        }
        for b in old_blocks..blocks {
            let end = ((b + 1) * BLOCK).min(len);
            self.odd.push((end - b * BLOCK) as u32);
        }
    }

    fn intern(&mut self, s: &Arc<str>) -> u32 {
        if let Some(&id) = self.index.get(&**s) {
            return id;
        }
        let id = self.dict.len() as u32;
        self.dict.push(s.clone());
        self.index.insert(s.clone(), id);
        id
    }

    fn forget_search(&mut self) {
        self.by_text.take();
        self.by_number.take();
    }

    fn mark(&mut self, row: usize, kind: u8) {
        let old = self.kinds[row];
        if (old == NUM) != (kind == NUM) {
            let odd = &mut self.odd[row / BLOCK];
            if kind == NUM {
                *odd -= 1;
            } else {
                *odd += 1;
            }
        }
        self.kinds[row] = kind;
    }

    fn put_text(&mut self, row: usize, id: u32) {
        if self.text.is_empty() {
            self.text.resize(self.kinds.len(), 0);
        }
        self.mark(row, TEXT);
        self.nums[row] = 0.0;
        self.text[row] = id;
    }

    /// Records the value now in `row`.
    pub fn set(&mut self, row: usize, v: &Value) {
        if row >= self.kinds.len() {
            if v.is_empty() {
                return;
            }
            self.resize(row + 1);
        }
        self.forget_search();
        match v {
            Value::Number(x) => {
                self.mark(row, NUM);
                self.nums[row] = *x;
            }
            Value::Empty => {
                self.mark(row, EMPTY);
                self.nums[row] = 0.0;
            }
            Value::Text(s) => {
                let id = self.intern(s);
                self.put_text(row, id);
            }
            Value::Bool(b) => {
                self.mark(row, BOOL);
                self.nums[row] = if *b { 1.0 } else { 0.0 };
            }
            Value::Error(e) => {
                self.mark(row, ERR);
                self.nums[row] = error_code(*e);
            }
            Value::Array(a) => {
                let first = a.get(0, 0).clone();
                self.set(row, &first);
            }
        }
    }

    /// Records numbers for the rows from `first` on. The caller has made
    /// sure the column is long enough.
    pub fn set_numbers(&mut self, first: usize, values: &[f64]) {
        if values.is_empty() {
            return;
        }
        self.forget_search();
        let end = first + values.len();
        self.nums[first..end].copy_from_slice(values);
        for row in first..end {
            if self.kinds[row] != NUM {
                self.mark(row, NUM);
            }
        }
    }

    /// Brings the per-block counts up to date after the numbers and kinds
    /// of rows `first..=last` were written directly.
    pub fn recount(&mut self, first: usize, last: usize) {
        self.forget_search();
        for b in first / BLOCK..=last / BLOCK {
            let lo = b * BLOCK;
            let hi = ((b + 1) * BLOCK).min(self.kinds.len());
            if lo < hi {
                self.odd[b] = odd_in(&self.kinds[lo..hi]);
            }
        }
    }

    /// The same when every one of the rows `first..=last` was written as a
    /// number: only the blocks they share with other rows need counting.
    pub fn recount_numbers(&mut self, first: usize, last: usize) {
        self.forget_search();
        for b in first / BLOCK..=last / BLOCK {
            let lo = b * BLOCK;
            let hi = ((b + 1) * BLOCK).min(self.kinds.len());
            if first <= lo && hi <= last + 1 {
                self.odd[b] = 0;
            } else if lo < hi {
                self.odd[b] = odd_in(&self.kinds[lo..hi]);
            }
        }
    }

    /// Makes the column at least `len` rows long.
    pub fn reserve_rows(&mut self, len: usize) {
        if len > self.kinds.len() {
            self.resize(len);
        }
    }

    pub fn kind(&self, row: usize) -> u8 {
        self.kinds.get(row).copied().unwrap_or(EMPTY)
    }

    /// The text in a `TEXT` row.
    pub fn text_at(&self, row: usize) -> &Arc<str> {
        &self.dict[self.text[row] as usize]
    }

    /// The dictionary entry of a `TEXT` row.
    pub fn text_id(&self, row: usize) -> u32 {
        self.text[row]
    }

    /// The value in `row`.
    pub fn value(&self, row: usize) -> Value {
        match self.kind(row) {
            NUM => Value::Number(self.nums[row]),
            EMPTY => Value::Empty,
            TEXT => Value::Text(self.text_at(row).clone()),
            BOOL => Value::Bool(self.nums[row] != 0.0),
            _ => Value::Error(error_of(self.nums[row])),
        }
    }

    /// True when every row from `first` to `last` holds a number.
    pub fn all_numbers(&self, first: usize, last: usize) -> bool {
        if last >= self.kinds.len() {
            return false;
        }
        let (b0, b1) = (first / BLOCK, last / BLOCK);
        for b in b0..=b1 {
            let (lo, hi) = (b * BLOCK, ((b + 1) * BLOCK).min(self.kinds.len()) - 1);
            if first <= lo && hi <= last {
                if self.odd[b] != 0 {
                    return false;
                }
            } else {
                let (lo, hi) = (lo.max(first), hi.min(last));
                if self.kinds[lo..=hi].iter().any(|k| *k != NUM) {
                    return false;
                }
            }
        }
        true
    }

    /// True when the column holds text somewhere.
    pub fn has_text(&self) -> bool {
        !self.text.is_empty()
    }

    /// The text rows, grouped by what they hold. Built on first use.
    pub fn text_rows(&self) -> &TextRows {
        self.by_text.get_or_init(|| {
            let n = self.dict.len();
            let mut starts = vec![0u32; n + 1];
            if self.has_text() {
                for (row, kind) in self.kinds.iter().enumerate() {
                    if *kind == TEXT {
                        starts[self.text[row] as usize + 1] += 1;
                    }
                }
            }
            for i in 0..n {
                starts[i + 1] += starts[i];
            }
            let mut fill: Vec<u32> = starts[..n].to_vec();
            let mut rows = vec![0u32; starts[n] as usize];
            if self.has_text() {
                for (row, kind) in self.kinds.iter().enumerate() {
                    if *kind == TEXT {
                        let id = self.text[row] as usize;
                        rows[fill[id] as usize] = row as u32;
                        fill[id] += 1;
                    }
                }
            }
            let mut folded: FxHashMap<Box<str>, Vec<u32>> = FxHashMap::default();
            for (id, s) in self.dict.iter().enumerate() {
                folded
                    .entry(fold(s).into_boxed_str())
                    .or_default()
                    .push(id as u32);
            }
            TextRows {
                starts,
                rows,
                folded,
            }
        })
    }

    /// The rows holding numbers, ordered by number and then by row.
    fn number_rows(&self) -> &[u32] {
        self.by_number.get_or_init(|| {
            let mut rows: Vec<u32> = (0..self.kinds.len() as u32)
                .filter(|r| self.kinds[*r as usize] == NUM)
                .collect();
            rows.sort_unstable_by(|a, b| {
                self.nums[*a as usize]
                    .total_cmp(&self.nums[*b as usize])
                    .then(a.cmp(b))
            });
            rows
        })
    }

    /// The first row (the last when `reverse`) between `r1` and `r2` whose
    /// text equals `needle`, ignoring case.
    pub fn find_text(&self, needle: &str, r1: usize, r2: usize, reverse: bool) -> Option<usize> {
        if !self.has_text() {
            return None;
        }
        let by = self.text_rows();
        let mut best: Option<usize> = None;
        for &id in by.ids_of(needle) {
            if let Some(row) = pick(by.rows_of(id), r1, r2, reverse) {
                best = Some(match best {
                    Some(b) if reverse => b.max(row),
                    Some(b) => b.min(row),
                    None => row,
                });
            }
        }
        best
    }

    /// The first row (the last when `reverse`) between `r1` and `r2` whose
    /// number equals `needle` the way comparisons see it: to fifteen
    /// significant digits.
    pub fn find_number(&self, needle: f64, r1: usize, r2: usize, reverse: bool) -> Option<usize> {
        let rows = self.number_rows();
        let slack = needle.abs() * 4e-15;
        let (lo, hi) = (needle - slack, needle + slack);
        let mut i = rows.partition_point(|r| self.nums[*r as usize] < lo);
        let mut best: Option<usize> = None;
        while i < rows.len() {
            let v = self.nums[rows[i] as usize];
            if v > hi {
                break;
            }
            let run = rows[i..].partition_point(|r| self.nums[*r as usize].total_cmp(&v).is_eq());
            if crate::eval::nearly_equal(v, needle) {
                if let Some(row) = pick(&rows[i..i + run], r1, r2, reverse) {
                    best = Some(match best {
                        Some(b) if reverse => b.max(row),
                        Some(b) => b.min(row),
                        None => row,
                    });
                }
            }
            i += run;
        }
        best
    }
}

/// From ascending `rows`, the first one (the last when `reverse`) between `r1` and `r2`.
fn pick(rows: &[u32], r1: usize, r2: usize, reverse: bool) -> Option<usize> {
    if reverse {
        let i = rows.partition_point(|r| *r as usize <= r2);
        (i > 0 && rows[i - 1] as usize >= r1).then(|| rows[i - 1] as usize)
    } else {
        let i = rows.partition_point(|r| (*r as usize) < r1);
        (i < rows.len() && rows[i] as usize <= r2).then(|| rows[i] as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(values: &[Value]) -> Column {
        Column::of(values)
    }

    #[test]
    fn mirrors_every_kind_of_value() {
        let values = vec![
            Value::Number(1.5),
            Value::Empty,
            Value::text("north"),
            Value::Bool(true),
            Value::Error(ErrorKind::NA),
            Value::text("North"),
            Value::text("north"),
        ];
        let mut c = column(&values);
        for (i, v) in values.iter().enumerate() {
            assert_eq!(&c.value(i), v);
        }
        assert_eq!(c.value(99), Value::Empty);
        assert_eq!(c.dict.len(), 2);
        assert!(c.all_numbers(0, 0));
        assert!(!c.all_numbers(0, 1));
        c.set(1, &Value::Number(2.0));
        assert!(c.all_numbers(0, 1));
        c.set(2000, &Value::Number(7.0));
        assert_eq!(c.len(), 2001);
        assert_eq!(c.value(2000), Value::Number(7.0));
        assert_eq!(c.value(1500), Value::Empty);
        assert!(!c.all_numbers(1024, 2000));
        assert!(c.all_numbers(2000, 2000));
    }

    #[test]
    fn finds_text_ignoring_case() {
        let c = column(&[
            Value::text("a"),
            Value::text("B"),
            Value::text("b"),
            Value::Number(3.0),
            Value::text("A"),
            Value::text("Ünï"),
        ]);
        assert_eq!(c.find_text("b", 0, 5, false), Some(1));
        assert_eq!(c.find_text("B", 0, 5, true), Some(2));
        assert_eq!(c.find_text("a", 1, 5, false), Some(4));
        assert_eq!(c.find_text("a", 1, 3, false), None);
        assert_eq!(c.find_text("ünÏ", 0, 5, false), Some(5));
        assert_eq!(c.find_text("zzz", 0, 5, false), None);
    }

    #[test]
    fn finds_numbers_to_fifteen_digits() {
        let c = column(&[
            Value::Number(0.3),
            Value::Number(0.1 + 0.2),
            Value::Number(-0.0),
            Value::Number(5.0),
            Value::Number(0.3),
            Value::text("0.3"),
        ]);
        assert_eq!(c.find_number(0.3, 0, 5, false), Some(0));
        assert_eq!(c.find_number(0.1 + 0.2, 1, 5, false), Some(1));
        assert_eq!(c.find_number(0.3, 2, 5, false), Some(4));
        assert_eq!(c.find_number(0.3, 0, 5, true), Some(4));
        assert_eq!(c.find_number(0.0, 0, 5, false), Some(2));
        assert_eq!(c.find_number(5.000001, 0, 5, false), None);
    }

    #[test]
    fn edits_keep_the_search_fresh() {
        let mut c = column(&[Value::text("x"), Value::text("y"), Value::Number(1.0)]);
        assert_eq!(c.find_text("y", 0, 2, false), Some(1));
        c.set(1, &Value::text("z"));
        c.set(0, &Value::text("y"));
        assert_eq!(c.find_text("y", 0, 2, false), Some(0));
        assert_eq!(c.find_number(1.0, 0, 2, false), Some(2));
        c.set(2, &Value::Empty);
        assert_eq!(c.find_number(1.0, 0, 2, false), None);
    }
}
