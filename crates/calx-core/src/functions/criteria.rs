//! Criteria matching for `SUMIF`, `COUNTIF`, `AVERAGEIFS` and friends,
//! and the wildcard matching the lookup functions share.

use std::cmp::Ordering;

use super::grid::Grid;
use crate::column::{self, Column};
use crate::eval::{nearly_equal, EvalCtx, Operand};
use crate::input::text_to_number;
use crate::util::cmp_text;
use crate::value::{ErrorKind, Value};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug)]
enum Target {
    Number(f64),
    Bool(bool),
    /// A text pattern, which may hold `*` and `?` wildcards.
    Text(Pattern),
    Blank,
    Error(ErrorKind),
}

/// A condition such as `">10"`, `"apple*"` or `42`.
#[derive(Clone, Debug)]
pub(crate) struct Criteria {
    op: Op,
    target: Target,
}

impl Criteria {
    pub fn new(v: &Value) -> Criteria {
        match v {
            Value::Number(n) => Criteria {
                op: Op::Eq,
                target: Target::Number(*n),
            },
            Value::Bool(b) => Criteria {
                op: Op::Eq,
                target: Target::Bool(*b),
            },
            Value::Error(e) => Criteria {
                op: Op::Eq,
                target: Target::Error(*e),
            },
            Value::Empty => Criteria {
                op: Op::Eq,
                target: Target::Number(0.0),
            },
            Value::Array(a) => Criteria::new(a.get(0, 0)),
            Value::Text(s) => {
                let (op, rest) = if let Some(r) = s.strip_prefix(">=") {
                    (Op::Ge, r)
                } else if let Some(r) = s.strip_prefix("<=") {
                    (Op::Le, r)
                } else if let Some(r) = s.strip_prefix("<>") {
                    (Op::Ne, r)
                } else if let Some(r) = s.strip_prefix('>') {
                    (Op::Gt, r)
                } else if let Some(r) = s.strip_prefix('<') {
                    (Op::Lt, r)
                } else if let Some(r) = s.strip_prefix('=') {
                    (Op::Eq, r)
                } else {
                    (Op::Eq, &s[..])
                };
                let target = if rest.is_empty() {
                    Target::Blank
                } else if let Some((n, _)) = text_to_number(rest) {
                    Target::Number(n)
                } else if rest.eq_ignore_ascii_case("true") {
                    Target::Bool(true)
                } else if rest.eq_ignore_ascii_case("false") {
                    Target::Bool(false)
                } else if let Some(e) = ErrorKind::parse(rest) {
                    Target::Error(e)
                } else {
                    Target::Text(Pattern::new(rest))
                };
                Criteria { op, target }
            }
        }
    }

    pub fn matches(&self, v: &Value) -> bool {
        let eq = match (&self.target, v) {
            (Target::Number(n), Value::Number(x)) => nearly_equal(*x, *n),
            (Target::Number(n), Value::Text(t)) => {
                text_to_number(t).is_some_and(|(x, _)| nearly_equal(x, *n))
            }
            (Target::Bool(b), Value::Bool(x)) => b == x,
            (Target::Text(p), Value::Text(t)) => p.matches(t),
            (Target::Blank, Value::Empty) => true,
            (Target::Blank, Value::Text(t)) => t.is_empty() && self.op == Op::Eq,
            (Target::Error(e), Value::Error(x)) => e == x,
            _ => false,
        };
        match self.op {
            Op::Eq => eq,
            Op::Ne => !eq,
            Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                let ord = match (&self.target, v) {
                    (Target::Number(n), Value::Number(x)) => {
                        if nearly_equal(*x, *n) {
                            Ordering::Equal
                        } else if x < n {
                            Ordering::Less
                        } else {
                            Ordering::Greater
                        }
                    }
                    (Target::Text(p), Value::Text(t)) => cmp_text(t, &p.source),
                    (Target::Bool(b), Value::Bool(x)) => x.cmp(b),
                    _ => return false,
                };
                match self.op {
                    Op::Lt => ord == Ordering::Less,
                    Op::Le => ord != Ordering::Greater,
                    Op::Gt => ord == Ordering::Greater,
                    _ => ord != Ordering::Less,
                }
            }
        }
    }

    /// The text this criterion asks for (in lower case), when all it says
    /// is "equals this text".
    fn wanted_text(&self) -> Option<&str> {
        match (&self.op, &self.target) {
            (Op::Eq, Target::Text(p)) => p.literal.as_deref(),
            _ => None,
        }
    }
}

/// True when the text holds a wildcard character.
pub(crate) fn has_wildcards(s: &str) -> bool {
    s.contains(['*', '?', '~'])
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Piece {
    Any,
    One,
    Lit(char),
}

/// A text pattern made ready for matching many times over: `*` stands for
/// any run of characters, `?` for exactly one, `~` makes the next character
/// literal, and case is ignored.
#[derive(Clone, Debug)]
pub(crate) struct Pattern {
    source: String,
    /// The whole pattern in lower case, when it holds no wildcards.
    literal: Option<String>,
    pieces: Vec<Piece>,
}

impl Pattern {
    pub fn new(pattern: &str) -> Pattern {
        if !has_wildcards(pattern) {
            return Pattern {
                source: pattern.to_string(),
                literal: Some(column::fold(pattern)),
                pieces: Vec::new(),
            };
        }
        let mut pieces: Vec<Piece> = Vec::with_capacity(pattern.len());
        let mut chars = pattern.chars();
        while let Some(c) = chars.next() {
            match c {
                '*' => {
                    if pieces.last() != Some(&Piece::Any) {
                        pieces.push(Piece::Any);
                    }
                }
                '?' => pieces.push(Piece::One),
                '~' => match chars.next() {
                    Some(n) => pieces.extend(n.to_lowercase().map(Piece::Lit)),
                    None => pieces.push(Piece::Lit('~')),
                },
                other => pieces.extend(other.to_lowercase().map(Piece::Lit)),
            }
        }
        Pattern {
            source: pattern.to_string(),
            literal: None,
            pieces,
        }
    }

    pub fn matches(&self, text: &str) -> bool {
        if let Some(literal) = &self.literal {
            return if text.is_ascii() {
                text.len() == literal.len()
                    && text
                        .bytes()
                        .zip(literal.bytes())
                        .all(|(a, b)| a.to_ascii_lowercase() == b)
            } else {
                text.chars()
                    .flat_map(char::to_lowercase)
                    .eq(literal.chars())
            };
        }
        // Short texts are lower-cased on the stack.
        let mut short = ['\0'; 64];
        let mut long: Vec<char> = Vec::new();
        let mut n = 0usize;
        for ch in text.chars().flat_map(char::to_lowercase) {
            if n < short.len() && long.is_empty() {
                short[n] = ch;
            } else {
                if long.is_empty() {
                    long.extend_from_slice(&short[..n]);
                }
                long.push(ch);
            }
            n += 1;
        }
        let txt: &[char] = if long.is_empty() { &short[..n] } else { &long };
        let pat = &self.pieces;
        let (mut p, mut t) = (0usize, 0usize);
        let mut star: Option<(usize, usize)> = None;
        while t < txt.len() {
            if p < pat.len() && (pat[p] == Piece::One || pat[p] == Piece::Lit(txt[t])) {
                p += 1;
                t += 1;
            } else if p < pat.len() && pat[p] == Piece::Any {
                star = Some((p, t));
                p += 1;
            } else if let Some((sp, st)) = star {
                p = sp + 1;
                t = st + 1;
                star = Some((sp, st + 1));
            } else {
                return false;
            }
        }
        while p < pat.len() && pat[p] == Piece::Any {
            p += 1;
        }
        p == pat.len()
    }
}

/// Matches `text` against a wildcard pattern once. Use [`Pattern`] to match
/// the same pattern many times.
pub(crate) fn wildcard_match(pattern: &str, text: &str) -> bool {
    Pattern::new(pattern).matches(text)
}

/// Whether the value in `row` of a column mirror satisfies a criterion.
/// `known` remembers the answer for each distinct text (0 not asked yet,
/// 1 no, 2 yes), so a text that fills many rows is only examined once.
fn row_matches(k: &Criteria, col: &Column, row: usize, known: &mut Vec<u8>, blank: bool) -> bool {
    match col.kind(row) {
        column::NUM => k.matches(&Value::Number(col.nums[row])),
        column::EMPTY => blank,
        column::TEXT => {
            let id = col.text_id(row) as usize;
            if known.len() <= id {
                known.resize(col.dict.len(), 0);
            }
            if known[id] == 0 {
                known[id] = if k.matches(&Value::Text(col.dict[id].clone())) {
                    2
                } else {
                    1
                };
            }
            known[id] == 2
        }
        _ => k.matches(&col.value(row)),
    }
}

/// The range whose numbers a conditional aggregate adds up. A tall column
/// is read through its mirror.
pub(crate) struct Numbers<'a> {
    grid: Grid,
    mirror: Option<(&'a Column, usize)>,
}

impl<'a> Numbers<'a> {
    pub fn new(c: &EvalCtx<'a>, op: &Operand) -> Numbers<'a> {
        let grid = Grid::new(op);
        let mirror = grid
            .area()
            .and_then(|a| c.column(&a, 1024))
            .map(|(col, start, _)| (col, start));
        Numbers { grid, mirror }
    }

    /// The number at a position: `Ok(None)` for anything that is not a
    /// number, `Err` for an error value.
    pub fn number(&self, c: &EvalCtx, r: usize, col: usize) -> Result<Option<f64>, ErrorKind> {
        if let Some((mirror, start)) = self.mirror {
            let row = start + r;
            return match mirror.kind(row) {
                column::NUM => Ok(Some(mirror.nums[row])),
                column::ERR => Err(column::error_of(mirror.nums[row])),
                _ => Ok(None),
            };
        }
        match self.grid.get(c, r, col) {
            Value::Number(x) => Ok(Some(*x)),
            Value::Error(e) => Err(*e),
            _ => Ok(None),
        }
    }
}

/// One or more `(range, criteria)` pairs that must all hold at a position.
pub(crate) struct CriteriaSet {
    grids: Vec<Grid>,
    crits: Vec<Criteria>,
    rows: usize,
    cols: usize,
    /// Number of positions in the ranges, counting those past the stored cells.
    pub full_cells: u64,
}

impl CriteriaSet {
    /// SUMIF and AVERAGEIF use the target's top left cell as an anchor.
    pub fn single<'a>(
        c: &EvalCtx<'a>,
        args: &[Operand],
    ) -> Result<(CriteriaSet, Numbers<'a>), ErrorKind> {
        let mut set = Self::new(c, &args[..2])?;
        let target = c.opt(args, 2).unwrap_or(&args[0]);
        let numbers = match (&args[0], target) {
            (Operand::Ref(range), Operand::Ref(start)) => {
                Numbers::new(c, &Operand::Ref(start.sized_like(*range)))
            }
            _ => Numbers::new(c, target),
        };
        set.include_target(c, &numbers.grid);
        Ok((set, numbers))
    }

    /// SUMIFS, AVERAGEIFS, MINIFS and MAXIFS also require the target to
    /// match the full shape of the criteria ranges, including blank cells.
    pub fn with_target<'a>(
        c: &EvalCtx<'a>,
        args: &[Operand],
    ) -> Result<(CriteriaSet, Numbers<'a>), ErrorKind> {
        let mut set = Self::new(c, &args[1..])?;
        let target = Numbers::new(c, &args[0]);
        let first = &set.grids[0];
        if target.grid.rows() != first.rows() || target.grid.cols() != first.cols() {
            return Err(ErrorKind::Value);
        }
        set.include_target(c, &target.grid);
        Ok((set, target))
    }

    // A blank condition can select a number past the last used row of
    // the criteria sheet. Visit those positions without scanning empty tails.
    fn include_target(&mut self, c: &EvalCtx, target: &Grid) {
        if self.unvisited_blank_matches() != 0 {
            let first = &self.grids[0];
            self.rows = self.rows.max(target.data_rows(c).min(first.rows()));
            self.cols = self.cols.max(target.data_cols(c).min(first.cols()));
        }
    }

    /// `pairs` is `[range1, criteria1, range2, criteria2, …]`.
    pub fn new(c: &EvalCtx, pairs: &[Operand]) -> Result<CriteriaSet, ErrorKind> {
        if pairs.is_empty() || pairs.len() % 2 != 0 {
            return Err(ErrorKind::Value);
        }
        let mut grids = Vec::new();
        let mut crits = Vec::new();
        for pair in pairs.chunks(2) {
            grids.push(Grid::new(&pair[0]));
            let v = c.scalar(&pair[1]);
            crits.push(Criteria::new(&v));
        }
        let shape = (grids[0].rows(), grids[0].cols());
        if grids.iter().any(|g| (g.rows(), g.cols()) != shape) {
            return Err(ErrorKind::Value);
        }
        let rows = grids.iter().map(|g| g.data_rows(c)).max().unwrap_or(0);
        let cols = grids.iter().map(|g| g.data_cols(c)).max().unwrap_or(0);
        Ok(CriteriaSet {
            grids,
            crits,
            rows,
            cols,
            full_cells: shape.0 as u64 * shape.1 as u64,
        })
    }

    /// Calls `f(row, col)` for every position where all criteria hold.
    /// Only positions that can hold data are visited.
    pub fn for_each_match(&self, c: &EvalCtx, f: &mut dyn FnMut(usize, usize)) {
        if self.cols == 1 && self.through_mirrors(c, f) {
            return;
        }
        for r in 0..self.rows {
            for col in 0..self.cols {
                if self
                    .grids
                    .iter()
                    .zip(&self.crits)
                    .all(|(g, k)| k.matches(g.get(c, r, col)))
                {
                    f(r, col);
                }
            }
        }
    }

    /// The same matching, done on the packed mirrors of the columns when
    /// every range is one tall column. Returns false if that is not so.
    fn through_mirrors(&self, c: &EvalCtx, f: &mut dyn FnMut(usize, usize)) -> bool {
        let mut cols: Vec<(&Column, usize)> = Vec::with_capacity(self.grids.len());
        for g in &self.grids {
            let Some(a) = g.area() else { return false };
            match c.column(&a, 1024) {
                Some((col, start, _)) => cols.push((col, start)),
                None => return false,
            }
        }
        let blank: Vec<bool> = self
            .crits
            .iter()
            .map(|k| k.matches(&Value::Empty))
            .collect();
        let mut known: Vec<Vec<u8>> = vec![Vec::new(); self.crits.len()];

        // A criterion that asks for one particular text knows its rows
        // already; the rarest such text leads, and the other criteria are
        // only checked on its rows.
        let mut lead: Option<(usize, Vec<u32>)> = None;
        for (i, k) in self.crits.iter().enumerate() {
            let Some(text) = k.wanted_text() else {
                continue;
            };
            let (col, start) = cols[i];
            if !col.has_text() {
                // No text in the column at all: nothing can match.
                return true;
            }
            let by = col.text_rows();
            let (first, past) = (start as u32, (start + self.rows) as u32);
            let mut rows: Vec<u32> = Vec::new();
            let ids = by.ids_of(text);
            for &id in ids {
                let all = by.rows_of(id);
                let lo = all.partition_point(|r| *r < first);
                let hi = all.partition_point(|r| *r < past);
                rows.extend_from_slice(&all[lo..hi]);
            }
            if ids.len() > 1 {
                rows.sort_unstable();
            }
            if lead
                .as_ref()
                .is_none_or(|(_, best)| rows.len() < best.len())
            {
                lead = Some((i, rows));
            }
        }
        match lead {
            Some((li, rows)) => {
                let lead_start = cols[li].1;
                for row in rows {
                    let at = row as usize - lead_start;
                    let ok = self.crits.iter().enumerate().all(|(i, k)| {
                        i == li
                            || row_matches(k, cols[i].0, cols[i].1 + at, &mut known[i], blank[i])
                    });
                    if ok {
                        f(at, 0);
                    }
                }
            }
            None => {
                for at in 0..self.rows {
                    let ok = self.crits.iter().enumerate().all(|(i, k)| {
                        row_matches(k, cols[i].0, cols[i].1 + at, &mut known[i], blank[i])
                    });
                    if ok {
                        f(at, 0);
                    }
                }
            }
        }
        true
    }

    /// Positions past the stored cells are blank in every range. This is
    /// how many of them there are, when blanks satisfy every criterion.
    pub fn unvisited_blank_matches(&self) -> u64 {
        if self.crits.iter().all(|k| k.matches(&Value::Empty)) {
            self.full_cells - (self.rows as u64 * self.cols as u64)
        } else {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crit(s: &str) -> Criteria {
        Criteria::new(&Value::text(s))
    }

    #[test]
    fn wildcards() {
        assert!(wildcard_match("a*", "Apple"));
        assert!(wildcard_match("*le", "apple"));
        assert!(wildcard_match("a?p*", "apple"));
        assert!(wildcard_match("*", ""));
        assert!(!wildcard_match("a?", "a"));
        assert!(wildcard_match("~*", "*"));
        assert!(!wildcard_match("~*", "x"));
        assert!(wildcard_match("a*b*c", "aXXbYYc"));
        assert!(!wildcard_match("a*b*c", "aXXbYY"));
        assert!(wildcard_match("exact", "EXACT"));
    }

    #[test]
    fn numeric_criteria() {
        assert!(crit(">10").matches(&Value::Number(11.0)));
        assert!(!crit(">10").matches(&Value::Number(10.0)));
        assert!(crit(">=10").matches(&Value::Number(10.0)));
        assert!(crit("<>5").matches(&Value::Number(4.0)));
        assert!(crit("<>5").matches(&Value::Empty));
        assert!(!crit("<5").matches(&Value::Empty));
        assert!(crit("5").matches(&Value::Number(5.0)));
        assert!(crit("5").matches(&Value::text("5")));
        assert!(!crit(">3").matches(&Value::text("abc")));
        assert!(Criteria::new(&Value::Number(2.0)).matches(&Value::Number(2.0)));
    }

    #[test]
    fn text_and_blank_criteria() {
        assert!(crit("apple").matches(&Value::text("APPLE")));
        assert!(crit("app*").matches(&Value::text("apple")));
        assert!(!crit("app*").matches(&Value::Number(1.0)));
        assert!(crit("<>apple").matches(&Value::text("pear")));
        assert!(crit("<>apple").matches(&Value::Number(1.0)));
        assert!(crit("").matches(&Value::Empty));
        assert!(crit("").matches(&Value::text("")));
        assert!(crit("<>").matches(&Value::Number(1.0)));
        assert!(!crit("<>").matches(&Value::Empty));
        assert!(crit(">m").matches(&Value::text("pear")));
        assert!(!crit(">m").matches(&Value::text("apple")));
    }
}
