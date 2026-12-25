//! Formula evaluation.
//!
//! Evaluation never mutates the workbook. While it runs it notes any cell
//! it read whose own value is still out of date; the recalculation loop in
//! `workbook.rs` uses that list to evaluate those cells first and retry.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::sync::Arc;

use crate::addr::{Area, SheetId};
use crate::ast::{BinOp, Expr, SheetRef, UnOp};
use crate::column::{self, Column};
use crate::deps::CellKey;
use crate::functions::{EagerFn, FuncSpec, Impl};
use crate::input::text_to_number;
use crate::numfmt::number_to_text;
use crate::sheet::{Sheet, DIRTY, GHOST};
use crate::util::cmp_text;
use crate::value::{Array, ErrorKind, Value};
use crate::workbook::Workbook;

/// What a function returns: a value or reference, or an error.
pub type FnResult = Result<Operand, ErrorKind>;

/// An evaluated expression. References stay references until something
/// needs their contents, so `SUM(A:A)` never copies a column.
#[derive(Clone, Debug)]
pub enum Operand {
    Val(Value),
    Ref(Area),
    /// An argument that was left out, as in `IF(A1,,2)`.
    Missing,
}

impl From<Value> for Operand {
    fn from(v: Value) -> Self {
        Operand::Val(v)
    }
}
impl From<f64> for Operand {
    fn from(n: f64) -> Self {
        Operand::Val(Value::num(n))
    }
}
impl From<bool> for Operand {
    fn from(b: bool) -> Self {
        Operand::Val(Value::Bool(b))
    }
}
impl From<&str> for Operand {
    fn from(s: &str) -> Self {
        Operand::Val(Value::text(s))
    }
}
impl From<String> for Operand {
    fn from(s: String) -> Self {
        Operand::Val(Value::from(s))
    }
}
impl From<Array> for Operand {
    fn from(a: Array) -> Self {
        Operand::Val(Value::Array(Arc::new(a)))
    }
}
impl From<Area> for Operand {
    fn from(a: Area) -> Self {
        Operand::Ref(a)
    }
}

/// Converts a scalar to a number: blanks are 0, TRUE is 1, text is parsed.
pub fn to_number(v: &Value) -> Result<f64, ErrorKind> {
    match v {
        Value::Number(n) => Ok(*n),
        Value::Empty => Ok(0.0),
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Text(s) => text_to_number(s).map(|r| r.0).ok_or(ErrorKind::Value),
        Value::Error(e) => Err(*e),
        Value::Array(a) => to_number(a.get(0, 0)),
    }
}

/// Converts a scalar to text.
pub fn to_text(v: &Value) -> Result<Arc<str>, ErrorKind> {
    match v {
        Value::Text(s) => Ok(s.clone()),
        Value::Number(n) => Ok(Arc::from(number_to_text(*n))),
        Value::Empty => Ok(Arc::from("")),
        Value::Bool(b) => Ok(Arc::from(if *b { "TRUE" } else { "FALSE" })),
        Value::Error(e) => Err(*e),
        Value::Array(a) => to_text(a.get(0, 0)),
    }
}

/// Converts a scalar to a truth value.
pub fn to_bool(v: &Value) -> Result<bool, ErrorKind> {
    match v {
        Value::Bool(b) => Ok(*b),
        Value::Number(n) => Ok(*n != 0.0),
        Value::Empty => Ok(false),
        Value::Text(s) => {
            if s.eq_ignore_ascii_case("true") {
                Ok(true)
            } else if s.eq_ignore_ascii_case("false") {
                Ok(false)
            } else {
                Err(ErrorKind::Value)
            }
        }
        Value::Error(e) => Err(*e),
        Value::Array(a) => to_bool(a.get(0, 0)),
    }
}

/// True when two numbers agree to the fifteen significant digits a
/// spreadsheet works with, so that `0.1+0.2=0.3` holds.
#[inline]
pub fn nearly_equal(a: f64, b: f64) -> bool {
    a == b || (a - b).abs() <= a.abs().max(b.abs()) * 1e-15
}

fn cmp_num(a: f64, b: f64) -> Ordering {
    if nearly_equal(a, b) {
        Ordering::Equal
    } else if a < b {
        Ordering::Less
    } else {
        Ordering::Greater
    }
}

/// Orders two scalars the way the comparison operators do: numbers sort
/// before text, text before TRUE/FALSE, and text ignores case. A blank
/// compares as zero, empty text or FALSE, whichever matches the other side.
pub fn compare(a: &Value, b: &Value) -> Ordering {
    fn rank(v: &Value) -> u8 {
        match v {
            Value::Number(_) => 0,
            Value::Text(_) => 1,
            Value::Bool(_) => 2,
            _ => 3,
        }
    }
    match (a, b) {
        (Value::Empty, Value::Empty) => Ordering::Equal,
        (Value::Empty, Value::Number(n)) => cmp_num(0.0, *n),
        (Value::Number(n), Value::Empty) => cmp_num(*n, 0.0),
        (Value::Empty, Value::Text(s)) => {
            if s.is_empty() {
                Ordering::Equal
            } else {
                Ordering::Less
            }
        }
        (Value::Text(s), Value::Empty) => {
            if s.is_empty() {
                Ordering::Equal
            } else {
                Ordering::Greater
            }
        }
        (Value::Empty, Value::Bool(b)) => false.cmp(b),
        (Value::Bool(b), Value::Empty) => b.cmp(&false),
        (Value::Number(x), Value::Number(y)) => cmp_num(*x, *y),
        (Value::Text(x), Value::Text(y)) => cmp_text(x, y),
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        _ => rank(a).cmp(&rank(b)),
    }
}

/// The order used when sorting: numbers, then text, then TRUE/FALSE, then
/// errors, with blanks always last.
pub fn sort_order(a: &Value, b: &Value) -> Ordering {
    fn rank(v: &Value) -> u8 {
        match v {
            Value::Number(_) => 0,
            Value::Text(_) => 1,
            Value::Bool(_) => 2,
            Value::Error(_) => 3,
            Value::Array(_) => 4,
            Value::Empty => 5,
        }
    }
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.partial_cmp(y).unwrap_or(Ordering::Equal),
        (Value::Text(x), Value::Text(y)) => cmp_text(x, y),
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        _ => rank(a).cmp(&rank(b)),
    }
}

/// How aggregate functions treat the cells of a range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agg {
    /// Only numbers count; text and TRUE/FALSE in ranges are skipped.
    Numbers,
    /// The `…A` functions: TRUE counts as 1, FALSE and text as 0.
    All,
}

/// Arrays larger than this are not materialised cell by cell.
const BIG_AREA: u64 = 65_536;
const MAX_EVAL_DEPTH: u32 = 128;
const MAX_LIFT: usize = 4_000_000;

static EMPTY: Value = Value::Empty;

/// Everything a formula needs while it is being evaluated.
pub struct EvalCtx<'a> {
    pub wb: &'a Workbook,
    /// The sheet the formula lives on.
    pub sheet: SheetId,
    pub row: u32,
    pub col: u32,
    pub(crate) blocked: RefCell<Vec<CellKey>>,
    /// The column mirrors this evaluation has looked up already.
    mirrors: RefCell<Vec<(SheetId, u32, *const Column)>>,
    /// Set when the formula worked on a range or array element by element.
    pub(crate) array_used: std::cell::Cell<bool>,
    locals: Vec<(Arc<str>, Operand)>,
    depth: u32,
}

impl<'a> EvalCtx<'a> {
    pub fn new(wb: &'a Workbook, sheet: SheetId, row: u32, col: u32) -> EvalCtx<'a> {
        EvalCtx {
            wb,
            sheet,
            row,
            col,
            blocked: RefCell::new(Vec::new()),
            mirrors: RefCell::new(Vec::new()),
            array_used: std::cell::Cell::new(false),
            locals: Vec::new(),
            depth: 0,
        }
    }

    /// Records that the formula treated a range or array element by
    /// element. File writers use this to mark the formula as an array
    /// formula, so that other programs evaluate it the same way.
    pub fn note_array(&self) {
        self.array_used.set(true);
    }

    // ---- reading cells -------------------------------------------------

    #[cold]
    fn note(&self, s: &Sheet, sheet: SheetId, row: u32, col: u32, flags: u8) {
        if flags & DIRTY != 0 {
            self.blocked.borrow_mut().push((sheet, row, col));
        }
        if flags & GHOST != 0 {
            if let Some(&(ar, ac)) = s.ghosts.get(&(row, col)) {
                if s.cell(ar, ac).is_some_and(|a| a.flags & DIRTY != 0) {
                    self.blocked.borrow_mut().push((sheet, ar, ac));
                }
            }
        }
    }

    /// The current value of one cell.
    #[inline]
    pub fn get(&self, sheet: SheetId, row: u32, col: u32) -> &'a Value {
        let wb: &'a Workbook = self.wb;
        let Some(s) = wb.sheet_by_id(sheet) else {
            return &EMPTY;
        };
        match s.cell(row, col) {
            Some(c) => {
                if c.flags & (DIRTY | GHOST) != 0 {
                    self.note(s, sheet, row, col, c.flags);
                }
                if !s.groups.waiting.is_empty() {
                    self.note_group(s, sheet, row, col);
                }
                c.value
            }
            None => &EMPTY,
        }
    }

    /// A cell of a group that waits to be recalculated in bulk.
    #[cold]
    fn note_group(&self, s: &Sheet, sheet: SheetId, row: u32, col: u32) {
        if s.groups.is_waiting(row, col) {
            self.blocked.borrow_mut().push((sheet, row, col));
        }
    }

    /// The packed mirror of the column an area covers, with the first row
    /// to read and the row to stop before. It is only handed out when
    /// reading it is as good as reading the cells: the area is one column
    /// wide and at least `worth` rows tall, and no formula in that column
    /// is waiting to be recalculated, so there is nothing to wait for.
    pub(crate) fn column(&self, a: &Area, worth: u32) -> Option<(&'a Column, usize, usize)> {
        if a.c1 != a.c2 {
            return None;
        }
        let rows = a.r2 - a.r1 + 1;
        if rows < 32 {
            return None;
        }
        let s = self.wb.sheet_by_id(a.sheet)?;
        if s.dirty_total != 0 && (s.dirty_in(a.c1) != 0 || !s.ghosts.is_empty()) {
            return None;
        }
        if !s.groups.waiting.is_empty() {
            let mut waiting = false;
            s.groups
                .waiting_in(a.r1, a.c1, a.r2, a.c2, &mut |_, _| waiting = true);
            if waiting {
                return None;
            }
        }
        let known = self
            .mirrors
            .borrow()
            .iter()
            .find(|(sheet, col, _)| *sheet == a.sheet && *col == a.c1)
            .map(|(_, _, p)| *p);
        let pointer = match known {
            Some(p) => p,
            None => {
                let shared = match s.column_if_built(a.c1) {
                    Some(col) => col,
                    None => {
                        // A mirror covers the whole column, so it has to be worth building.
                        if rows < worth || (rows as u64) * 16 < s.stored_rows() as u64 {
                            return None;
                        }
                        s.column(a.c1)
                    }
                };
                let p = Arc::as_ptr(&shared);
                self.mirrors.borrow_mut().push((a.sheet, a.c1, p));
                p
            }
        };
        // SAFETY: the sheet keeps its own handle on the mirror. A mirror is
        // only ever dropped or replaced through `&mut Sheet`, which cannot
        // exist while this evaluation borrows the workbook for `'a`.
        let col: &'a Column = unsafe { &*pointer };
        let start = a.r1 as usize;
        let end = (a.r2 as usize + 1).min(col.len()).max(start);
        Some((col, start, end))
    }

    /// Calls `f` with every non-empty cell of an area, row by row. The row
    /// and column passed to `f` are offsets from the area's top-left corner.
    pub fn visit_area(&self, a: &Area, f: &mut dyn FnMut(u32, u32, &'a Value)) {
        let wb: &'a Workbook = self.wb;
        let Some(s) = wb.sheet_by_id(a.sheet) else {
            return;
        };
        let stored = s.stored_rows();
        if stored == 0 || a.r1 >= stored || s.cols.is_empty() || a.c1 as usize >= s.cols.len() {
            return;
        }
        if !s.groups.waiting.is_empty() {
            s.groups.waiting_in(a.r1, a.c1, a.r2, a.c2, &mut |r, c| {
                self.blocked.borrow_mut().push((a.sheet, r, c));
            });
        }
        let first = a.r1 as usize;
        let past = a.r2.min(stored - 1) as usize + 1;
        let last_col = (a.c2 as usize).min(s.cols.len() - 1);
        if a.c1 as usize == last_col {
            // One column: straight down its values.
            let col = &s.cols[last_col];
            let past = past.min(col.len());
            for r in first..past {
                let flags = col.flags[r];
                if flags & (DIRTY | GHOST) != 0 {
                    self.note(s, a.sheet, r as u32, a.c1, flags);
                }
                let value = &col.values[r];
                if !value.is_empty() {
                    f(r as u32 - a.r1, 0, value);
                }
            }
            return;
        }
        for r in first..past {
            for c in a.c1 as usize..=last_col {
                let col = &s.cols[c];
                if r >= col.len() {
                    continue;
                }
                let flags = col.flags[r];
                if flags & (DIRTY | GHOST) != 0 {
                    self.note(s, a.sheet, r as u32, c as u32, flags);
                }
                let value = &col.values[r];
                if !value.is_empty() {
                    f(r as u32 - a.r1, c as u32 - a.c1, value);
                }
            }
        }
    }

    /// The shape an area takes when it is turned into an array. Very large
    /// areas (whole columns, for instance) are cut down to the stored cells.
    pub fn array_dims(&self, a: &Area) -> (usize, usize) {
        if a.cell_count() <= BIG_AREA {
            return (a.rows() as usize, a.cols() as usize);
        }
        let (sr, sc) = match self.wb.sheet_by_id(a.sheet) {
            Some(s) => (s.stored_rows(), s.stored_cols()),
            None => (0, 0),
        };
        let rows = if a.r1 >= sr {
            1
        } else {
            a.r2.min(sr - 1) - a.r1 + 1
        };
        let cols = if a.c1 >= sc {
            1
        } else {
            a.c2.min(sc - 1) - a.c1 + 1
        };
        (rows.max(1) as usize, cols.max(1) as usize)
    }

    /// The contents of an area as an array.
    pub fn area_array(&self, a: &Area) -> Array {
        let (rows, cols) = self.array_dims(a);
        let mut arr = Array::filled(rows, cols, Value::Empty);
        let cut = Area {
            r2: a.r1 + rows as u32 - 1,
            c2: a.c1 + cols as u32 - 1,
            ..*a
        };
        self.visit_area(&cut, &mut |r, c, v| {
            arr.set(r as usize, c as usize, v.clone())
        });
        arr
    }

    // ---- operands ------------------------------------------------------

    /// Turns an operand into a value: a scalar, or an array for multi-cell
    /// references.
    pub fn to_value(&self, op: Operand) -> Value {
        match op {
            Operand::Val(v) => v,
            Operand::Missing => Value::Empty,
            Operand::Ref(a) => {
                if a.is_single() {
                    self.get(a.sheet, a.r1, a.c1).clone()
                } else {
                    Value::Array(Arc::new(self.area_array(&a)))
                }
            }
        }
    }

    /// The scalar an operand stands for: the top-left cell of a reference or array.
    pub fn scalar(&self, op: &Operand) -> Value {
        match op {
            Operand::Val(Value::Array(a)) => a.get(0, 0).clone(),
            Operand::Val(v) => v.clone(),
            Operand::Missing => Value::Empty,
            Operand::Ref(a) => self.get(a.sheet, a.r1, a.c1).clone(),
        }
    }

    pub fn num(&self, op: &Operand) -> Result<f64, ErrorKind> {
        match op {
            Operand::Val(Value::Number(n)) => Ok(*n),
            other => to_number(&self.scalar(other)),
        }
    }

    pub fn text(&self, op: &Operand) -> Result<Arc<str>, ErrorKind> {
        match op {
            Operand::Val(Value::Text(s)) => Ok(s.clone()),
            other => to_text(&self.scalar(other)),
        }
    }

    pub fn truth(&self, op: &Operand) -> Result<bool, ErrorKind> {
        to_bool(&self.scalar(op))
    }

    /// The argument at `i`, unless it was omitted.
    pub fn opt<'o>(&self, args: &'o [Operand], i: usize) -> Option<&'o Operand> {
        match args.get(i) {
            None | Some(Operand::Missing) => None,
            Some(op) => Some(op),
        }
    }

    pub fn num_or(&self, args: &[Operand], i: usize, default: f64) -> Result<f64, ErrorKind> {
        match self.opt(args, i) {
            Some(op) => self.num(op),
            None => Ok(default),
        }
    }

    pub fn truth_or(&self, args: &[Operand], i: usize, default: bool) -> Result<bool, ErrorKind> {
        match self.opt(args, i) {
            Some(op) => self.truth(op),
            None => Ok(default),
        }
    }

    /// The operand as an array. Scalars become a 1×1 array.
    pub fn array(&self, op: &Operand) -> Arc<Array> {
        match op {
            Operand::Val(Value::Array(a)) => a.clone(),
            Operand::Val(v) => Arc::new(Array::single(v.clone())),
            Operand::Missing => Arc::new(Array::single(Value::Empty)),
            Operand::Ref(a) => Arc::new(self.area_array(a)),
        }
    }

    /// Rows and columns of an operand. References report their full size.
    pub fn dims(&self, op: &Operand) -> (usize, usize) {
        match op {
            Operand::Val(Value::Array(a)) => (a.rows(), a.cols()),
            Operand::Ref(a) => (a.rows() as usize, a.cols() as usize),
            _ => (1, 1),
        }
    }

    /// Feeds every number in the arguments to `f`, following the rules
    /// aggregate functions share: inside ranges and arrays only numbers
    /// count; a value typed directly as an argument is converted.
    pub fn visit_numbers(
        &self,
        args: &[Operand],
        mode: Agg,
        f: &mut dyn FnMut(f64),
    ) -> Result<(), ErrorKind> {
        fn element(v: &Value, mode: Agg, f: &mut dyn FnMut(f64)) -> Result<(), ErrorKind> {
            match v {
                Value::Number(n) => f(*n),
                Value::Error(e) => return Err(*e),
                Value::Bool(b) if mode == Agg::All => f(if *b { 1.0 } else { 0.0 }),
                Value::Text(_) if mode == Agg::All => f(0.0),
                _ => {}
            }
            Ok(())
        }
        for op in args {
            match op {
                Operand::Missing => f(0.0),
                Operand::Val(Value::Array(a)) => {
                    for v in a.values() {
                        element(v, mode, f)?;
                    }
                }
                Operand::Val(v) => f(to_number(v)?),
                Operand::Ref(a) => {
                    if let Some((col, start, end)) = self.column(a, 1024) {
                        column_numbers(col, start, end, mode, f)?;
                        continue;
                    }
                    let mut err = None;
                    self.visit_area(a, &mut |_, _, v| {
                        if err.is_none() {
                            if let Err(e) = element(v, mode, f) {
                                err = Some(e);
                            }
                        }
                    });
                    if let Some(e) = err {
                        return Err(e);
                    }
                }
            }
        }
        Ok(())
    }

    /// The sum of the numbers in the arguments and how many there are,
    /// added up in the order `visit_numbers` hands them out. A tall column
    /// of plain numbers is added straight from its mirror.
    pub fn sum_count(&self, args: &[Operand], mode: Agg) -> Result<(f64, usize), ErrorKind> {
        let (mut sum, mut count) = (0.0f64, 0usize);
        for op in args {
            if let Operand::Ref(a) = op {
                if let Some((col, start, end)) = self.column(a, 1024) {
                    if start < end && col.all_numbers(start, end - 1) {
                        for x in &col.nums[start..end] {
                            sum += *x;
                        }
                        count += end - start;
                        continue;
                    }
                }
            }
            self.visit_numbers(std::slice::from_ref(op), mode, &mut |x| {
                sum += x;
                count += 1;
            })?;
        }
        Ok((sum, count))
    }

    /// All the numbers in the arguments, in order.
    pub fn numbers(&self, args: &[Operand], mode: Agg) -> Result<Vec<f64>, ErrorKind> {
        let mut out = Vec::new();
        self.visit_numbers(args, mode, &mut |x| out.push(x))?;
        Ok(out)
    }

    // ---- LET scopes ----------------------------------------------------

    pub fn locals_len(&self) -> usize {
        self.locals.len()
    }

    pub fn push_local(&mut self, name: Arc<str>, value: Operand) {
        self.locals.push((name, value));
    }

    pub fn truncate_locals(&mut self, len: usize) {
        self.locals.truncate(len);
    }

    // ---- evaluation ----------------------------------------------------

    /// Evaluates an expression. Errors come back as error values.
    pub fn eval(&mut self, e: &Expr) -> Operand {
        match self.eval_inner(e) {
            Ok(op) => op,
            Err(k) => Operand::Val(Value::Error(k)),
        }
    }

    /// Evaluates an expression down to a scalar or an array.
    pub fn eval_value(&mut self, e: &Expr) -> Value {
        let op = self.eval(e);
        self.to_value(op)
    }

    fn resolve(&self, sheet: &Option<SheetRef>) -> Result<SheetId, ErrorKind> {
        match sheet {
            None => Ok(self.sheet),
            Some(SheetRef::Id(id)) => {
                if self.wb.sheet_by_id(*id).is_some() {
                    Ok(*id)
                } else {
                    Err(ErrorKind::Ref)
                }
            }
            Some(SheetRef::Missing(_)) => Err(ErrorKind::Ref),
        }
    }

    fn eval_inner(&mut self, e: &Expr) -> FnResult {
        Ok(match e {
            Expr::Number(n) => Operand::Val(Value::Number(*n)),
            Expr::Text(s) => Operand::Val(Value::Text(s.clone())),
            Expr::Bool(b) => Operand::Val(Value::Bool(*b)),
            Expr::Error(k) => return Err(*k),
            Expr::Array(a) => Operand::Val(Value::Array(a.clone())),
            Expr::Cell { sheet, at } => {
                let sid = self.resolve(sheet)?;
                Operand::Ref(Area::cell(sid, at.row, at.col))
            }
            Expr::Range { sheet, a, b, .. } => {
                let sid = self.resolve(sheet)?;
                Operand::Ref(Area::new(sid, a.row, a.col, b.row, b.col))
            }
            Expr::Name(n) => return self.eval_name(n),
            Expr::Unary(op, x) => {
                let v = self.eval(x);
                match op {
                    UnOp::Plus => v,
                    UnOp::Neg => self.map_scalar(v, &|x| match to_number(x) {
                        Ok(n) => Value::Number(-n),
                        Err(e) => Value::Error(e),
                    }),
                    UnOp::Percent => self.map_scalar(v, &|x| match to_number(x) {
                        Ok(n) => Value::Number(n / 100.0),
                        Err(e) => Value::Error(e),
                    }),
                }
            }
            Expr::Binary(BinOp::Range, a, b) => {
                let (l, r) = (self.eval(a), self.eval(b));
                match (l, r) {
                    (Operand::Ref(x), Operand::Ref(y)) if x.sheet == y.sheet => {
                        Operand::Ref(Area {
                            sheet: x.sheet,
                            r1: x.r1.min(y.r1),
                            c1: x.c1.min(y.c1),
                            r2: x.r2.max(y.r2),
                            c2: x.c2.max(y.c2),
                        })
                    }
                    (Operand::Val(Value::Error(e)), _) | (_, Operand::Val(Value::Error(e))) => {
                        return Err(e)
                    }
                    _ => return Err(ErrorKind::Ref),
                }
            }
            Expr::Binary(op, a, b) => {
                let l = self.eval(a);
                let r = self.eval(b);
                self.binary(*op, l, r)
            }
            Expr::Func(spec, args) => return self.call(spec, args),
            Expr::UnknownFunc(..) | Expr::Raw(_) => return Err(ErrorKind::Name),
            Expr::Paren(x) => return self.eval_inner(x),
            Expr::Spill(x) => match self.eval_inner(x)? {
                Operand::Ref(a) if a.is_single() => {
                    let wb = self.wb;
                    let cell = wb.sheet_by_id(a.sheet).and_then(|s| s.cell(a.r1, a.c1));
                    match cell {
                        Some(c) => {
                            if c.flags & DIRTY != 0 {
                                self.blocked.borrow_mut().push((a.sheet, a.r1, a.c1));
                            }
                            match c.formula.as_ref().and_then(|f| f.spill) {
                                Some((rows, cols)) => Operand::Ref(Area {
                                    r2: a.r1 + rows - 1,
                                    c2: a.c1 + cols - 1,
                                    ..a
                                }),
                                None => Operand::Ref(a),
                            }
                        }
                        None => Operand::Ref(a),
                    }
                }
                _ => return Err(ErrorKind::Ref),
            },
            Expr::Missing => Operand::Missing,
        })
    }

    fn eval_name(&mut self, n: &str) -> FnResult {
        for (name, op) in self.locals.iter().rev() {
            if name.eq_ignore_ascii_case(n) {
                return Ok(op.clone());
            }
        }
        let wb = self.wb;
        match wb.defined_name(n) {
            Some(expr) => {
                self.depth += 1;
                if self.depth > MAX_EVAL_DEPTH {
                    self.depth -= 1;
                    return Err(ErrorKind::Circ);
                }
                let r = self.eval_inner(expr);
                self.depth -= 1;
                r
            }
            None => Err(ErrorKind::Name),
        }
    }

    /// Applies a scalar function to a value, or to every element of an array.
    pub fn map_scalar(&self, op: Operand, f: &dyn Fn(&Value) -> Value) -> Operand {
        match self.to_value(op) {
            Value::Array(a) => {
                self.note_array();
                let data = a.values().iter().map(f).collect();
                Operand::Val(Value::Array(Arc::new(Array::new(a.rows(), a.cols(), data))))
            }
            v => Operand::Val(f(&v)),
        }
    }

    /// Applies a binary operator, element by element when either side is an array.
    pub fn binary(&self, op: BinOp, l: Operand, r: Operand) -> Operand {
        let a = self.to_value(l);
        let b = self.to_value(r);
        match (&a, &b) {
            (Value::Array(_), _) | (_, Value::Array(_)) => {
                self.note_array();
                let (ra, ca) = shape(&a);
                let (rb, cb) = shape(&b);
                let rows = ra.max(rb);
                let cols = ca.max(cb);
                let mut data = Vec::with_capacity(rows * cols);
                for i in 0..rows {
                    for j in 0..cols {
                        let x = pick(&a, i, j);
                        let y = pick(&b, i, j);
                        data.push(scalar_binary(op, x, y));
                    }
                }
                Operand::Val(Value::Array(Arc::new(Array::new(rows, cols, data))))
            }
            _ => Operand::Val(scalar_binary(op, &a, &b)),
        }
    }

    fn call(&mut self, spec: &'static FuncSpec, args: &[Expr]) -> FnResult {
        self.depth += 1;
        if self.depth > MAX_EVAL_DEPTH {
            self.depth -= 1;
            return Err(ErrorKind::Calc);
        }
        let array_before = self.array_used.get();
        let result = match spec.imp {
            Impl::Lazy(f) => f(self, args),
            Impl::Eager(f) => {
                let mut ops: Vec<Operand> = Vec::with_capacity(args.len());
                for a in args {
                    ops.push(self.eval(a));
                }
                // Parameters that expect a single value: a one-cell reference
                // is read, anything larger makes the call run element by element.
                let mut lift = false;
                for (i, op) in ops.iter_mut().enumerate() {
                    if spec.accepts_array(i) {
                        continue;
                    }
                    match op {
                        Operand::Ref(a) if a.is_single() => {
                            let v = self.get(a.sheet, a.r1, a.c1).clone();
                            *op = Operand::Val(v);
                        }
                        Operand::Ref(_) => lift = true,
                        Operand::Val(Value::Array(arr)) => {
                            if arr.len() == 1 {
                                let v = arr.get(0, 0).clone();
                                *op = Operand::Val(v);
                            } else {
                                lift = true;
                            }
                        }
                        _ => {}
                    }
                }
                if lift {
                    self.lift(spec, f, ops)
                } else {
                    f(self, &ops)
                }
            }
        };
        self.depth -= 1;
        if spec.flags & crate::functions::ARRAY_NATIVE != 0 {
            self.array_used.set(array_before);
        }
        result
    }

    fn lift(&mut self, spec: &'static FuncSpec, f: EagerFn, ops: Vec<Operand>) -> FnResult {
        self.note_array();
        let mut arrays: Vec<Option<Arc<Array>>> = Vec::with_capacity(ops.len());
        let (mut rows, mut cols) = (1usize, 1usize);
        for (i, op) in ops.iter().enumerate() {
            let lifted = !spec.accepts_array(i)
                && matches!(op, Operand::Ref(_) | Operand::Val(Value::Array(_)));
            if lifted {
                let a = self.array(op);
                rows = rows.max(a.rows());
                cols = cols.max(a.cols());
                arrays.push(Some(a));
            } else {
                arrays.push(None);
            }
        }
        if rows.saturating_mul(cols) > MAX_LIFT {
            return Err(ErrorKind::Num);
        }
        let mut scalar_args = ops;
        let mut out = Vec::with_capacity(rows * cols);
        for r in 0..rows {
            for c in 0..cols {
                for (i, arr) in arrays.iter().enumerate() {
                    if let Some(a) = arr {
                        scalar_args[i] = Operand::Val(pick_array(a, r, c));
                    }
                }
                let v = match f(self, &scalar_args) {
                    Ok(op) => self.scalar(&op),
                    Err(e) => Value::Error(e),
                };
                out.push(v);
            }
        }
        Ok(Operand::Val(Value::Array(Arc::new(Array::new(
            rows, cols, out,
        )))))
    }

    /// Turns the result of a whole formula into what the cell will hold:
    /// a scalar, or an array to spill.
    pub(crate) fn finish(&self, op: Operand) -> Value {
        let v = match op {
            Operand::Missing => Value::Empty,
            Operand::Val(v) => v,
            Operand::Ref(a) => {
                if a.is_single() {
                    self.get(a.sheet, a.r1, a.c1).clone()
                } else {
                    Value::Array(Arc::new(self.area_array(&a)))
                }
            }
        };
        match v {
            Value::Array(a) if a.len() == 1 => a.get(0, 0).clone(),
            v => {
                if matches!(v, Value::Array(_)) {
                    self.note_array();
                }
                v
            }
        }
    }
}

/// Feeds the numbers in rows `start..end` of a column mirror to `f`, the
/// way `visit_numbers` treats the cells of a range.
fn column_numbers(
    col: &Column,
    start: usize,
    end: usize,
    mode: Agg,
    f: &mut dyn FnMut(f64),
) -> Result<(), ErrorKind> {
    if start >= end {
        return Ok(());
    }
    if col.all_numbers(start, end - 1) {
        for x in &col.nums[start..end] {
            f(*x);
        }
        return Ok(());
    }
    for row in start..end {
        match col.kinds[row] {
            column::NUM => f(col.nums[row]),
            column::ERR => return Err(column::error_of(col.nums[row])),
            column::BOOL if mode == Agg::All => f(col.nums[row]),
            column::TEXT if mode == Agg::All => f(0.0),
            _ => {}
        }
    }
    Ok(())
}

fn shape(v: &Value) -> (usize, usize) {
    match v {
        Value::Array(a) => (a.rows(), a.cols()),
        _ => (1, 1),
    }
}

static NA: Value = Value::Error(ErrorKind::NA);

/// Element `(r, c)` of a value under broadcasting rules.
fn pick(v: &Value, r: usize, c: usize) -> &Value {
    match v {
        Value::Array(a) => {
            let rr = if a.rows() == 1 { 0 } else { r };
            let cc = if a.cols() == 1 { 0 } else { c };
            if rr < a.rows() && cc < a.cols() {
                a.get(rr, cc)
            } else {
                &NA
            }
        }
        other => other,
    }
}

fn pick_array(a: &Array, r: usize, c: usize) -> Value {
    let rr = if a.rows() == 1 { 0 } else { r };
    let cc = if a.cols() == 1 { 0 } else { c };
    if rr < a.rows() && cc < a.cols() {
        a.get(rr, cc).clone()
    } else {
        Value::Error(ErrorKind::NA)
    }
}

/// Applies a binary operator to two scalars.
pub fn scalar_binary(op: BinOp, a: &Value, b: &Value) -> Value {
    if let Value::Error(e) = a {
        return Value::Error(*e);
    }
    if let Value::Error(e) = b {
        return Value::Error(*e);
    }
    match op {
        BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Pow => {
            let x = match to_number(a) {
                Ok(n) => n,
                Err(e) => return Value::Error(e),
            };
            let y = match to_number(b) {
                Ok(n) => n,
                Err(e) => return Value::Error(e),
            };
            let r = match op {
                BinOp::Add => snap(x + y, x, y),
                BinOp::Sub => snap(x - y, x, y),
                BinOp::Mul => x * y,
                BinOp::Div => {
                    if y == 0.0 {
                        return Value::Error(ErrorKind::Div0);
                    }
                    x / y
                }
                _ => match power(x, y) {
                    Ok(r) => r,
                    Err(e) => return Value::Error(e),
                },
            };
            Value::num(r)
        }
        BinOp::Concat => match (to_text(a), to_text(b)) {
            (Ok(x), Ok(y)) => {
                let mut s = String::with_capacity(x.len() + y.len());
                s.push_str(&x);
                s.push_str(&y);
                Value::from(s)
            }
            (Err(e), _) | (_, Err(e)) => Value::Error(e),
        },
        BinOp::Eq => Value::Bool(compare(a, b) == Ordering::Equal),
        BinOp::Ne => Value::Bool(compare(a, b) != Ordering::Equal),
        BinOp::Lt => Value::Bool(compare(a, b) == Ordering::Less),
        BinOp::Le => Value::Bool(compare(a, b) != Ordering::Greater),
        BinOp::Gt => Value::Bool(compare(a, b) == Ordering::Greater),
        BinOp::Ge => Value::Bool(compare(a, b) != Ordering::Less),
        BinOp::Range => Value::Error(ErrorKind::Value),
    }
}

/// A sum or difference that is zero to fifteen digits is zero, so that
/// `0.1+0.2-0.3` comes out as exactly 0.
#[inline]
pub(crate) fn snap(result: f64, x: f64, y: f64) -> f64 {
    if result != 0.0 && result.abs() < x.abs().max(y.abs()) * 1e-15 {
        0.0
    } else {
        result
    }
}

/// `x` raised to `y`. A negative base with a fractional exponent has a
/// real answer only for odd roots: `(-8)^(1/3)` is -2.
pub fn power(x: f64, y: f64) -> Result<f64, ErrorKind> {
    if x == 0.0 && y == 0.0 {
        return Err(ErrorKind::Num);
    }
    if x == 0.0 && y < 0.0 {
        return Err(ErrorKind::Div0);
    }
    let r = if x < 0.0 && y.fract() != 0.0 {
        let root = (1.0 / y).round();
        let is_odd_root =
            (1.0 / y - root).abs() < 1e-9 * root.abs().max(1.0) && (root % 2.0).abs() == 1.0;
        if !is_odd_root {
            return Err(ErrorKind::Num);
        }
        -(-x).powf(y)
    } else {
        x.powf(y)
    };
    if r.is_finite() {
        Ok(r)
    } else {
        Err(ErrorKind::Num)
    }
}
