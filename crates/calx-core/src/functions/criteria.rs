//! Criteria matching for `SUMIF`, `COUNTIF`, `AVERAGEIFS` and friends,
//! and the wildcard matching the lookup functions share.

use std::cmp::Ordering;

use super::grid::Grid;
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
    Text(String),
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
                    Target::Text(rest.to_string())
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
            (Target::Text(p), Value::Text(t)) => wildcard_match(p, t),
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
                    (Target::Text(p), Value::Text(t)) => cmp_text(t, p),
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
}

/// True when the text holds a wildcard character.
pub(crate) fn has_wildcards(s: &str) -> bool {
    s.contains(['*', '?', '~'])
}

/// Case-insensitive match where `*` stands for any run of characters,
/// `?` for exactly one, and `~` makes the next character literal.
pub(crate) fn wildcard_match(pattern: &str, text: &str) -> bool {
    #[derive(Clone, Copy, PartialEq)]
    enum P {
        Any,
        One,
        Lit(char),
    }
    let mut pat: Vec<P> = Vec::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        match c {
            '*' => {
                if pat.last() != Some(&P::Any) {
                    pat.push(P::Any);
                }
            }
            '?' => pat.push(P::One),
            '~' => match chars.next() {
                Some(n) => pat.extend(n.to_lowercase().map(P::Lit)),
                None => pat.push(P::Lit('~')),
            },
            other => pat.extend(other.to_lowercase().map(P::Lit)),
        }
    }
    let txt: Vec<char> = text.chars().flat_map(char::to_lowercase).collect();
    let (mut p, mut t) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while t < txt.len() {
        if p < pat.len() && (pat[p] == P::One || pat[p] == P::Lit(txt[t])) {
            p += 1;
            t += 1;
        } else if p < pat.len() && pat[p] == P::Any {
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
    while p < pat.len() && pat[p] == P::Any {
        p += 1;
    }
    p == pat.len()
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
