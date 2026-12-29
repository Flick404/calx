//! The formula syntax tree, printing it back to text, and rewriting
//! references when cells move.

use std::sync::Arc;

use crate::addr::{col_name, SheetId, MAX_COLS, MAX_ROWS};
use crate::functions::FuncSpec;
use crate::value::{Array, ErrorKind, Value};

/// A reference to one cell. `abs_*` records the `$` markers, which only
/// matter when a formula is copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CellRef {
    pub row: u32,
    pub col: u32,
    pub abs_row: bool,
    pub abs_col: bool,
}

impl CellRef {
    pub fn relative(row: u32, col: u32) -> CellRef {
        CellRef {
            row,
            col,
            abs_row: false,
            abs_col: false,
        }
    }

    fn shifted(&self, dr: i64, dc: i64, rows: bool, cols: bool) -> Option<CellRef> {
        let mut out = *self;
        if rows && !self.abs_row {
            let r = self.row as i64 + dr;
            if r < 0 || r >= MAX_ROWS as i64 {
                return None;
            }
            out.row = r as u32;
        }
        if cols && !self.abs_col {
            let c = self.col as i64 + dc;
            if c < 0 || c >= MAX_COLS as i64 {
                return None;
            }
            out.col = c as u32;
        }
        Some(out)
    }
}

/// The sheet part of a reference such as `Sheet2!A1`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SheetRef {
    Id(SheetId),
    /// A sheet name that did not resolve when the formula was parsed.
    Missing(Arc<str>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RangeKind {
    /// `A1:B2`
    Cells,
    /// `A:B`
    Cols,
    /// `1:2`
    Rows,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Plus,
    Percent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Concat,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    /// The `:` operator between two reference expressions.
    Range,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Pow => "^",
            BinOp::Concat => "&",
            BinOp::Eq => "=",
            BinOp::Ne => "<>",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::Range => ":",
        }
    }
}

/// A parsed formula.
#[derive(Clone, Debug)]
pub enum Expr {
    Number(f64),
    Text(Arc<str>),
    Bool(bool),
    Error(ErrorKind),
    /// An array constant such as `{1,2;3,4}`.
    Array(Arc<Array>),
    Cell {
        sheet: Option<SheetRef>,
        at: CellRef,
    },
    Range {
        sheet: Option<SheetRef>,
        a: CellRef,
        b: CellRef,
        kind: RangeKind,
    },
    Name(Arc<str>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Func(&'static FuncSpec, Vec<Expr>),
    /// A call to a function Calx does not know. Evaluates to `#NAME?`.
    UnknownFunc(Arc<str>, Vec<Expr>),
    Paren(Box<Expr>),
    /// The spill operator, `A1#`.
    Spill(Box<Expr>),
    /// An omitted argument, as in `IF(A1,,2)`.
    Missing,
    /// Formula text that could not be parsed, kept so that it survives a
    /// round trip through a file. Evaluates to `#NAME?`.
    Raw(Arc<str>),
}

/// An insertion or deletion of whole rows or columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StructuralEdit {
    pub sheet: SheetId,
    /// `true` for rows, `false` for columns.
    pub rows: bool,
    pub at: u32,
    pub count: u32,
    pub insert: bool,
}

impl StructuralEdit {
    /// Where index `i` ends up, or `None` if it is deleted or pushed off the sheet.
    pub fn map(&self, i: u32) -> Option<u32> {
        let max = if self.rows { MAX_ROWS } else { MAX_COLS };
        if self.insert {
            if i >= self.at {
                let n = i as u64 + self.count as u64;
                if n >= max as u64 {
                    None
                } else {
                    Some(n as u32)
                }
            } else {
                Some(i)
            }
        } else if i >= self.at.saturating_add(self.count) {
            Some(i - self.count)
        } else if i >= self.at {
            None
        } else {
            Some(i)
        }
    }

    /// Where the span `lo..=hi` ends up; deleting part of a span shrinks it.
    pub fn map_span(&self, lo: u32, hi: u32) -> Option<(u32, u32)> {
        if self.insert {
            Some((self.map(lo)?, self.map(hi)?))
        } else {
            let end = self.at.saturating_add(self.count);
            if lo >= self.at && hi < end {
                return None;
            }
            let new_lo = if lo >= end {
                lo - self.count
            } else if lo >= self.at {
                self.at
            } else {
                lo
            };
            let new_hi = if hi >= end {
                hi - self.count
            } else if hi >= self.at {
                self.at - 1
            } else {
                hi
            };
            Some((new_lo, new_hi))
        }
    }
}

impl Expr {
    /// Calls `f` on this node and every node below it.
    pub fn walk(&self, f: &mut dyn FnMut(&Expr)) {
        f(self);
        match self {
            Expr::Unary(_, x) | Expr::Paren(x) | Expr::Spill(x) => x.walk(f),
            Expr::Binary(_, a, b) => {
                a.walk(f);
                b.walk(f);
            }
            Expr::Func(_, args) | Expr::UnknownFunc(_, args) => {
                for a in args {
                    a.walk(f);
                }
            }
            _ => {}
        }
    }

    /// Rewrites every reference node with `f`. `f` returns `true` when it
    /// changed the node. Returns whether anything changed.
    fn rewrite_refs(&mut self, f: &mut dyn FnMut(&mut Expr) -> bool) -> bool {
        match self {
            Expr::Cell { .. } | Expr::Range { .. } => f(self),
            Expr::Unary(_, x) | Expr::Paren(x) | Expr::Spill(x) => x.rewrite_refs(f),
            Expr::Binary(_, a, b) => {
                let ca = a.rewrite_refs(f);
                let cb = b.rewrite_refs(f);
                ca || cb
            }
            Expr::Func(_, args) | Expr::UnknownFunc(_, args) => {
                let mut changed = false;
                for a in args {
                    changed |= a.rewrite_refs(f);
                }
                changed
            }
            _ => false,
        }
    }

    /// The formula as it reads after being copied `dr` rows down and `dc`
    /// columns right: relative references move, `$` references stay.
    pub fn shifted(&self, dr: i64, dc: i64) -> Expr {
        let mut out = self.clone();
        if dr == 0 && dc == 0 {
            return out;
        }
        out.rewrite_refs(&mut |e| {
            match e {
                Expr::Cell { at, .. } => match at.shifted(dr, dc, true, true) {
                    Some(n) => *at = n,
                    None => *e = Expr::Error(ErrorKind::Ref),
                },
                Expr::Range { a, b, kind, .. } => {
                    let (rows, cols) = match kind {
                        RangeKind::Cells => (true, true),
                        RangeKind::Cols => (false, true),
                        RangeKind::Rows => (true, false),
                    };
                    match (a.shifted(dr, dc, rows, cols), b.shifted(dr, dc, rows, cols)) {
                        (Some(na), Some(nb)) => {
                            *a = na;
                            *b = nb;
                        }
                        _ => *e = Expr::Error(ErrorKind::Ref),
                    }
                }
                _ => {}
            }
            true
        });
        out
    }

    /// Updates references after rows or columns were inserted or deleted
    /// on `edit.sheet`. `own_sheet` is the sheet the formula lives on.
    /// Returns whether the formula changed.
    pub fn adjust(&mut self, own_sheet: SheetId, edit: &StructuralEdit) -> bool {
        self.rewrite_refs(&mut |e| {
            let target = |sheet: &Option<SheetRef>| match sheet {
                None => Some(own_sheet),
                Some(SheetRef::Id(id)) => Some(*id),
                Some(SheetRef::Missing(_)) => None,
            };
            match e {
                Expr::Cell { sheet, at } => {
                    if target(sheet) != Some(edit.sheet) {
                        return false;
                    }
                    let cur = if edit.rows { at.row } else { at.col };
                    match edit.map(cur) {
                        Some(n) if n == cur => false,
                        Some(n) => {
                            if edit.rows {
                                at.row = n;
                            } else {
                                at.col = n;
                            }
                            true
                        }
                        None => {
                            *e = Expr::Error(ErrorKind::Ref);
                            true
                        }
                    }
                }
                Expr::Range { sheet, a, b, kind } => {
                    if target(sheet) != Some(edit.sheet) {
                        return false;
                    }
                    // Whole-column ranges ignore row edits and vice versa.
                    if (edit.rows && *kind == RangeKind::Cols)
                        || (!edit.rows && *kind == RangeKind::Rows)
                    {
                        return false;
                    }
                    let (x, y) = if edit.rows {
                        (a.row, b.row)
                    } else {
                        (a.col, b.col)
                    };
                    let (lo, hi) = (x.min(y), x.max(y));
                    match edit.map_span(lo, hi) {
                        Some((nlo, nhi)) if nlo == lo && nhi == hi => false,
                        Some((nlo, nhi)) => {
                            // Keep each end's `$` marker with the end it belonged to.
                            let (first, second) = if x <= y { (nlo, nhi) } else { (nhi, nlo) };
                            if edit.rows {
                                a.row = first;
                                b.row = second;
                            } else {
                                a.col = first;
                                b.col = second;
                            }
                            true
                        }
                        None => {
                            *e = Expr::Error(ErrorKind::Ref);
                            true
                        }
                    }
                }
                _ => false,
            }
        })
    }

    /// Turns every reference to a deleted sheet into `#REF!`.
    pub fn invalidate_sheet(&mut self, deleted: SheetId) -> bool {
        self.rewrite_refs(&mut |e| {
            let hit = match e {
                Expr::Cell {
                    sheet: Some(SheetRef::Id(id)),
                    ..
                }
                | Expr::Range {
                    sheet: Some(SheetRef::Id(id)),
                    ..
                } => *id == deleted,
                _ => false,
            };
            if hit {
                *e = Expr::Error(ErrorKind::Ref);
            }
            hit
        })
    }

    /// Re-resolves references to sheets that did not exist when the
    /// formula was parsed. Returns whether anything changed.
    pub fn resolve_sheets(&mut self, lookup: &dyn Fn(&str) -> Option<SheetId>) -> bool {
        self.rewrite_refs(&mut |e| match e {
            Expr::Cell { sheet, .. } | Expr::Range { sheet, .. } => {
                if let Some(SheetRef::Missing(name)) = sheet {
                    if let Some(id) = lookup(name) {
                        *sheet = Some(SheetRef::Id(id));
                        return true;
                    }
                }
                false
            }
            _ => false,
        })
    }

    /// True if the formula calls a function whose result can change without
    /// any of its inputs changing, or reads cells it does not name.
    pub fn is_volatile(&self) -> bool {
        let mut volatile = false;
        self.walk(&mut |e| match e {
            Expr::Func(spec, _) if spec.is_volatile() => volatile = true,
            // An anchor supplied by INDEX or a local name can extend beyond
            // the references available when the dependency index is built.
            Expr::Func(spec, args)
                if matches!(spec.name, "SUMIF" | "AVERAGEIF") && args.len() == 3 =>
            {
                volatile |= [&args[0], &args[2]].iter().any(|arg| {
                    !matches!(arg, Expr::Cell { .. } | Expr::Range { .. } | Expr::Missing)
                });
            }
            Expr::Spill(_) => volatile = true,
            _ => {}
        });
        volatile
    }
}

/// Options for printing a formula.
pub struct Printer<'a> {
    /// Looks up the current name of a sheet.
    pub sheet_name: &'a dyn Fn(SheetId) -> Option<String>,
    /// Write the prefixes .xlsx files require for newer functions.
    pub xlsx: bool,
}

/// True when a sheet name has to be wrapped in quotes inside a formula.
pub fn sheet_name_needs_quotes(name: &str) -> bool {
    if name.is_empty() {
        return true;
    }
    let mut chars = name.chars();
    let first = chars.next().unwrap_or(' ');
    if !(first.is_alphabetic() || first == '_') {
        return true;
    }
    if !name
        .chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
    {
        return true;
    }
    if name.eq_ignore_ascii_case("true") || name.eq_ignore_ascii_case("false") {
        return true;
    }
    // Names that read as cell references (`A1`, `XFD10`) need quoting too.
    crate::addr::parse_cell(name).is_some()
}

pub fn quote_sheet_name(name: &str) -> String {
    if sheet_name_needs_quotes(name) {
        format!("'{}'", name.replace('\'', "''"))
    } else {
        name.to_string()
    }
}

/// A number written so that it parses back to the same value.
pub fn number_literal(n: f64) -> String {
    let a = n.abs();
    if a != 0.0 && !(1e-7..1e21).contains(&a) {
        // Scientific notation with an explicit sign on the exponent: 1.5E+300.
        let s = format!("{n:E}");
        match s.split_once('E') {
            Some((mantissa, exp)) if !exp.starts_with('-') => format!("{mantissa}E+{exp}"),
            _ => s,
        }
    } else {
        format!("{n}")
    }
}

fn write_value(v: &Value, out: &mut String) {
    match v {
        Value::Empty => {}
        Value::Number(n) => out.push_str(&number_literal(*n)),
        Value::Text(s) => {
            out.push('"');
            out.push_str(&s.replace('"', "\"\""));
            out.push('"');
        }
        Value::Bool(b) => out.push_str(if *b { "TRUE" } else { "FALSE" }),
        Value::Error(e) => out.push_str(e.as_str()),
        Value::Array(a) => write_value(a.get(0, 0), out),
    }
}

fn write_cell(at: &CellRef, out: &mut String) {
    if at.abs_col {
        out.push('$');
    }
    out.push_str(&col_name(at.col));
    if at.abs_row {
        out.push('$');
    }
    out.push_str(&(at.row + 1).to_string());
}

impl Printer<'_> {
    /// The formula text, without the leading `=`.
    pub fn print(&self, e: &Expr) -> String {
        let mut out = String::new();
        let mut scope: Vec<Arc<str>> = Vec::new();
        self.write(e, &mut out, &mut scope);
        out
    }

    fn write_sheet(&self, sheet: &Option<SheetRef>, out: &mut String) {
        match sheet {
            None => {}
            Some(SheetRef::Id(id)) => match (self.sheet_name)(*id) {
                Some(name) => {
                    out.push_str(&quote_sheet_name(&name));
                    out.push('!');
                }
                None => out.push_str("#REF!"),
            },
            Some(SheetRef::Missing(name)) => {
                out.push_str(&quote_sheet_name(name));
                out.push('!');
            }
        }
    }

    fn write_args(&self, args: &[Expr], out: &mut String, scope: &mut Vec<Arc<str>>) {
        out.push('(');
        for (i, a) in args.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            self.write(a, out, scope);
        }
        out.push(')');
    }

    fn write(&self, e: &Expr, out: &mut String, scope: &mut Vec<Arc<str>>) {
        match e {
            Expr::Number(n) => out.push_str(&number_literal(*n)),
            Expr::Text(s) => write_value(&Value::Text(s.clone()), out),
            Expr::Bool(b) => out.push_str(if *b { "TRUE" } else { "FALSE" }),
            Expr::Error(err) => out.push_str(err.as_str()),
            Expr::Array(a) => {
                out.push('{');
                for r in 0..a.rows() {
                    if r > 0 {
                        out.push(';');
                    }
                    for c in 0..a.cols() {
                        if c > 0 {
                            out.push(',');
                        }
                        write_value(a.get(r, c), out);
                    }
                }
                out.push('}');
            }
            Expr::Cell { sheet, at } => {
                // A reference to a deleted sheet prints as a bare #REF!.
                if let Some(SheetRef::Id(id)) = sheet {
                    if (self.sheet_name)(*id).is_none() {
                        out.push_str("#REF!");
                        return;
                    }
                }
                self.write_sheet(sheet, out);
                write_cell(at, out);
            }
            Expr::Range { sheet, a, b, kind } => {
                if let Some(SheetRef::Id(id)) = sheet {
                    if (self.sheet_name)(*id).is_none() {
                        out.push_str("#REF!");
                        return;
                    }
                }
                self.write_sheet(sheet, out);
                match kind {
                    RangeKind::Cells => {
                        write_cell(a, out);
                        out.push(':');
                        write_cell(b, out);
                    }
                    RangeKind::Cols => {
                        for (i, r) in [a, b].into_iter().enumerate() {
                            if i > 0 {
                                out.push(':');
                            }
                            if r.abs_col {
                                out.push('$');
                            }
                            out.push_str(&col_name(r.col));
                        }
                    }
                    RangeKind::Rows => {
                        for (i, r) in [a, b].into_iter().enumerate() {
                            if i > 0 {
                                out.push(':');
                            }
                            if r.abs_row {
                                out.push('$');
                            }
                            out.push_str(&(r.row + 1).to_string());
                        }
                    }
                }
            }
            Expr::Name(n) => {
                if self.xlsx && scope.iter().any(|s| s.eq_ignore_ascii_case(n)) {
                    out.push_str("_xlpm.");
                }
                out.push_str(n);
            }
            Expr::Unary(op, x) => match op {
                UnOp::Neg => {
                    out.push('-');
                    self.write(x, out, scope);
                }
                UnOp::Plus => {
                    out.push('+');
                    self.write(x, out, scope);
                }
                UnOp::Percent => {
                    self.write(x, out, scope);
                    out.push('%');
                }
            },
            Expr::Binary(op, a, b) => {
                self.write(a, out, scope);
                out.push_str(op.symbol());
                self.write(b, out, scope);
            }
            Expr::Func(spec, args) => {
                if self.xlsx {
                    out.push_str(spec.xlsx_prefix());
                }
                out.push_str(spec.name);
                if spec.name == "LET" {
                    // Names bound by LET carry a prefix in .xlsx files.
                    let depth = scope.len();
                    out.push('(');
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            out.push(',');
                        }
                        let is_binding = i % 2 == 0 && i + 1 < args.len();
                        if let (true, Expr::Name(n)) = (is_binding, a) {
                            scope.push(n.clone());
                        }
                        self.write(a, out, scope);
                    }
                    out.push(')');
                    scope.truncate(depth);
                } else {
                    self.write_args(args, out, scope);
                }
            }
            Expr::UnknownFunc(name, args) => {
                out.push_str(name);
                self.write_args(args, out, scope);
            }
            Expr::Paren(x) => {
                out.push('(');
                self.write(x, out, scope);
                out.push(')');
            }
            Expr::Spill(x) => {
                self.write(x, out, scope);
                out.push('#');
            }
            Expr::Missing => {}
            Expr::Raw(text) => out.push_str(text),
        }
    }
}
