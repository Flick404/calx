//! Bulk evaluation of filled-down formulas.
//!
//! A column of formulas that were filled down (`=A2*B2`, `=A3*B3`, …) is
//! one formula as far as its shape goes: every reference is the same number
//! of rows away from the cell it sits in. Such a run of cells is a *group*.
//! Its formula is compiled once into a short program that works on whole
//! blocks of rows: where a block holds nothing but numbers the arithmetic
//! runs over plain arrays, and everything else falls back, element by
//! element, on the very functions the ordinary evaluator uses, so a group
//! gives the answers its cells would give one at a time. Blocks do not
//! depend on one another (except in a column that reads its own earlier
//! rows, such as a running total), so they are worked out on all cores.
//!
//! What a program cannot express (ranges that grow with the row, names,
//! array results, volatile functions, …) is simply not compiled, and those
//! cells are evaluated one by one as before.

use std::sync::Arc;

use crate::addr::{Area, SheetId};
use crate::ast::{BinOp, Expr, RangeKind, SheetRef, UnOp};
use crate::column::{self, Column, BLOCK};
use crate::eval::{
    compare, nearly_equal, power, scalar_binary, snap, to_bool, to_number, EvalCtx, Operand,
};
use crate::functions::{FuncSpec, Impl, NONE, VOLATILE};
use crate::numfmt::{push_number, round_half_away};
use crate::value::{ErrorKind, Value};
use crate::workbook::Workbook;

/// A column that the formulas of a group read, a fixed number of rows away
/// from each formula's own row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Source {
    pub sheet: SheetId,
    pub col: u32,
    pub drow: i32,
}

/// An argument handed to a function.
#[derive(Debug)]
pub(crate) enum Arg {
    /// A value worked out earlier in the program.
    Reg(usize),
    /// A reference to one cell, for a parameter that takes references.
    Cell(Source),
    /// A reference to a block of cells that moves with the row.
    Block {
        sheet: SheetId,
        c1: u32,
        c2: u32,
        d1: i32,
        d2: i32,
    },
    /// A reference that is the same for every row.
    Fixed(Area),
    Missing,
}

#[derive(Debug)]
pub(crate) enum Op {
    /// The value of a source, row by row.
    Source(usize),
    /// A part of the formula that does not depend on the row.
    Fixed(usize),
    Const(Value),
    Unary(UnOp, usize),
    Binary(BinOp, usize, usize),
    If {
        cond: usize,
        then: usize,
        other: Option<usize>,
    },
    IfError {
        value: usize,
        other: usize,
        na_only: bool,
    },
    /// `a & b & c …`, joined in one go.
    Concat(Vec<usize>),
    /// What a cell holding this result shows: an empty result shows as zero.
    Settle(usize),
    Call {
        spec: &'static FuncSpec,
        args: Vec<Arg>,
    },
}

/// A formula compiled for a whole group. Op `i` produces register `i`.
#[derive(Debug)]
pub(crate) struct Program {
    pub ops: Vec<Op>,
    pub result: usize,
    /// The columns the ops read through their mirrors.
    pub sources: Vec<Source>,
    /// Every column the formula reads relative to its row, references included.
    pub reads: Vec<Source>,
    /// The row-independent parts, evaluated once per run.
    pub fixed: Vec<Expr>,
    /// Every area the formula reads that stays put.
    pub fixed_areas: Vec<Area>,
    /// For each op, whether it depends on the group's own column.
    pub on_self: Vec<bool>,
    /// The formula reads earlier rows of its own column (a running total, say).
    pub chain: bool,
    /// Each row is a good deal of work (a lookup, a conditional sum), so
    /// even a short run is worth spreading over the cores.
    pub heavy: bool,
    /// Some function is handed references, which it follows to the cells.
    pub reads_cells: bool,
    /// For a chain of the form `above ± x` or `above * x`: the operator, the
    /// register of `x`, and whether the cell above is the left operand.
    running: Option<(BinOp, usize, bool)>,
    /// The columns whose own filled-down formulas are written out inside
    /// this program (see `Compiler::inline`). If the group in one of them
    /// changes, this program no longer says what the cells say.
    pub inlined: Vec<(SheetId, u32)>,
}

impl Program {
    /// True for a plain running total, `above + something`.
    pub fn adds_up(&self) -> bool {
        self.chain && matches!(self.running, Some((BinOp::Add, _, _)))
    }

    /// How many rows to hand a core at a time. Building text takes long
    /// enough for a slow core to hold everybody up with a whole block;
    /// much smaller pieces cost more in setting up than they save (timed
    /// at 64 to 1024 rows: half a block was the quickest).
    pub fn piece_rows(&self) -> usize {
        let slow = self
            .ops
            .iter()
            .any(|op| matches!(op, Op::Concat(_) | Op::Call { .. }));
        if slow {
            BLOCK / 2
        } else {
            BLOCK
        }
    }
}

/// Functions whose result depends on where the formula sits or on something
/// other than their arguments.
fn depends_on_place(name: &str) -> bool {
    matches!(
        name,
        "ROW"
            | "COLUMN"
            | "CELL"
            | "INFO"
            | "INDIRECT"
            | "OFFSET"
            | "SHEET"
            | "SHEETS"
            | "FORMULATEXT"
            | "ISFORMULA"
            | "SUBTOTAL"
            | "AGGREGATE"
            | "NOW"
            | "TODAY"
            | "RAND"
            | "RANDBETWEEN"
            | "RANDARRAY"
    )
}

/// Functions that take ranges but always hand back a plain value.
fn returns_value(name: &str) -> bool {
    matches!(
        name,
        "SUM"
            | "MAX"
            | "MIN"
            | "AVERAGE"
            | "COUNT"
            | "COUNTA"
            | "COUNTBLANK"
            | "PRODUCT"
            | "AND"
            | "OR"
            | "XOR"
            | "SUMIF"
            | "SUMIFS"
            | "COUNTIF"
            | "COUNTIFS"
            | "AVERAGEIF"
            | "AVERAGEIFS"
            | "MAXIFS"
            | "MINIFS"
            | "MATCH"
            | "XMATCH"
            | "SUMPRODUCT"
            | "MEDIAN"
    )
}

fn same_sheet(a: &Option<SheetRef>, b: &Option<SheetRef>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(SheetRef::Id(x)), Some(SheetRef::Id(y))) => x == y,
        _ => false,
    }
}

/// True when the formula in row `br` is the formula in row `ar` filled down.
pub(crate) fn same_shape(a: &Expr, ar: u32, b: &Expr, br: u32) -> bool {
    let d = br as i64 - ar as i64;
    let same_ref = |p: &crate::ast::CellRef, q: &crate::ast::CellRef, rows_move: bool| {
        p.abs_row == q.abs_row
            && p.abs_col == q.abs_col
            && p.col == q.col
            && if p.abs_row || !rows_move {
                p.row == q.row
            } else {
                p.row as i64 + d == q.row as i64
            }
    };
    match (a, b) {
        (Expr::Number(x), Expr::Number(y)) => x.to_bits() == y.to_bits(),
        (Expr::Text(x), Expr::Text(y)) => x == y,
        (Expr::Bool(x), Expr::Bool(y)) => x == y,
        (Expr::Error(x), Expr::Error(y)) => x == y,
        (Expr::Missing, Expr::Missing) => true,
        (Expr::Cell { sheet: s1, at: p }, Expr::Cell { sheet: s2, at: q }) => {
            same_sheet(s1, s2) && same_ref(p, q, true)
        }
        (
            Expr::Range {
                sheet: s1,
                a: a1,
                b: b1,
                kind: k1,
            },
            Expr::Range {
                sheet: s2,
                a: a2,
                b: b2,
                kind: k2,
            },
        ) => {
            let rows_move = *k1 != RangeKind::Cols;
            k1 == k2
                && same_sheet(s1, s2)
                && same_ref(a1, a2, rows_move)
                && same_ref(b1, b2, rows_move)
        }
        (Expr::Unary(o1, x), Expr::Unary(o2, y)) => o1 == o2 && same_shape(x, ar, y, br),
        (Expr::Binary(o1, x1, y1), Expr::Binary(o2, x2, y2)) => {
            o1 == o2 && same_shape(x1, ar, x2, br) && same_shape(y1, ar, y2, br)
        }
        (Expr::Func(f1, a1), Expr::Func(f2, a2)) => {
            std::ptr::eq(*f1, *f2)
                && a1.len() == a2.len()
                && a1.iter().zip(a2).all(|(x, y)| same_shape(x, ar, y, br))
        }
        (Expr::Paren(x), Expr::Paren(y)) => same_shape(x, ar, y, br),
        _ => false,
    }
}

struct Compiler<'a> {
    /// The first and last row of the group being compiled for.
    rows: (u32, u32),
    /// Whether the formulas of other columns may be written out in this one.
    may_inline: bool,
    inlined: Vec<(SheetId, u32)>,
    wb: &'a Workbook,
    sheet: SheetId,
    row: u32,
    col: u32,
    ops: Vec<Op>,
    on_self: Vec<bool>,
    sources: Vec<Source>,
    reads: Vec<Source>,
    fixed: Vec<Expr>,
    fixed_areas: Vec<Area>,
    chain: bool,
}

/// Compiles the formula in `(row, col)` of `sheet` for the group it heads.
/// `None` when the formula does something a program cannot express.
pub(crate) fn compile(
    wb: &Workbook,
    expr: &Expr,
    sheet: SheetId,
    row: u32,
    col: u32,
    rows: (u32, u32),
) -> Option<Program> {
    let prog = compile_with(wb, expr, sheet, row, col, rows, true)?;
    if prog.chain && !prog.inlined.is_empty() {
        // A column worked out from the top down goes row by row on one
        // core: it is better off reading what the other columns hold.
        return compile_with(wb, expr, sheet, row, col, rows, false);
    }
    Some(prog)
}

fn compile_with(
    wb: &Workbook,
    expr: &Expr,
    sheet: SheetId,
    row: u32,
    col: u32,
    rows: (u32, u32),
    may_inline: bool,
) -> Option<Program> {
    let mut c = Compiler {
        wb,
        sheet,
        row,
        col,
        rows,
        may_inline,
        inlined: Vec::new(),
        ops: Vec::new(),
        on_self: Vec::new(),
        sources: Vec::new(),
        reads: Vec::new(),
        fixed: Vec::new(),
        fixed_areas: Vec::new(),
        chain: false,
    };
    let result = c.value(expr)?;
    for e in &c.fixed {
        c.fixed_areas
            .extend(wb.precedents_of(e, sheet).iter().copied());
    }
    c.fixed_areas
        .sort_unstable_by_key(|a| (a.sheet, a.r1, a.c1, a.r2, a.c2));
    c.fixed_areas.dedup();
    let mut running = None;
    if c.chain {
        if let Op::Binary(op @ (BinOp::Add | BinOp::Sub | BinOp::Mul), a, b) = &c.ops[result] {
            let above = |r: usize| match &c.ops[r] {
                Op::Source(s) => {
                    let s = c.sources[*s];
                    s.sheet == sheet && s.col == col && s.drow == -1
                }
                _ => false,
            };
            if above(*a) && !c.on_self[*b] {
                running = Some((*op, *b, true));
            } else if above(*b) && !c.on_self[*a] {
                running = Some((*op, *a, false));
            }
        }
    }
    let heavy = c.ops.iter().any(|op| match op {
        Op::Call { args, .. } => args
            .iter()
            .any(|a| matches!(a, Arg::Fixed(_) | Arg::Block { .. })),
        _ => false,
    });
    let reads_cells = c.ops.iter().any(|op| match op {
        Op::Call { args, .. } => args
            .iter()
            .any(|a| !matches!(a, Arg::Reg(_) | Arg::Missing)),
        _ => false,
    });
    Some(Program {
        heavy,
        reads_cells,
        ops: c.ops,
        result,
        sources: c.sources,
        reads: c.reads,
        fixed: c.fixed,
        fixed_areas: c.fixed_areas,
        on_self: c.on_self,
        chain: c.chain,
        running,
        inlined: c.inlined,
    })
}

impl Compiler<'_> {
    fn push(&mut self, op: Op, on_self: bool) -> usize {
        self.ops.push(op);
        self.on_self.push(on_self);
        self.ops.len() - 1
    }

    fn sheet_of(&self, s: &Option<SheetRef>) -> Option<SheetId> {
        match s {
            None => Some(self.sheet),
            Some(SheetRef::Id(id)) => self.wb.sheet_by_id(*id).map(|_| *id),
            Some(SheetRef::Missing(_)) => None,
        }
    }

    fn is_own(&self, sheet: SheetId, col: u32) -> bool {
        sheet == self.sheet && col == self.col
    }

    /// Notes that the formula reads `col`, `drow` rows from its own row.
    fn read(&mut self, sheet: SheetId, col: u32, drow: i64) -> Option<Source> {
        let drow = i32::try_from(drow).ok()?;
        if self.is_own(sheet, col) {
            // Only rows above: the cell itself would be a circular reference,
            // and rows below would have to be worked out bottom-up.
            if drow >= 0 {
                return None;
            }
            self.chain = true;
        }
        let s = Source { sheet, col, drow };
        if !self.reads.contains(&s) {
            self.reads.push(s);
        }
        Some(s)
    }

    fn source(&mut self, s: Source) -> usize {
        match self.sources.iter().position(|x| *x == s) {
            Some(i) => i,
            None => {
                self.sources.push(s);
                self.sources.len() - 1
            }
        }
    }

    /// A reference to a cell of another filled-down column, `drow` rows
    /// away: instead of reading that column, write its formula out here.
    /// The group then depends only on what that formula reads, so the two
    /// columns can be worked out at the same time instead of one after the
    /// other. Returns the register holding what the cell shows, or `None`
    /// if the cell is not part of a group that can be written out.
    fn inline(&mut self, sheet: SheetId, col: u32, drow: i64) -> Option<usize> {
        // Only on the formula's own sheet: the parts of the other formula
        // that are the same in every row are worked out as if they stood
        // here, and a reference without a sheet name means this sheet.
        if !self.may_inline
            || sheet != self.sheet
            || self.is_own(sheet, col)
            || self.inlined.len() >= 8
        {
            return None;
        }
        let (top, bottom) = self.rows;
        let (first, last) = (top as i64 + drow, bottom as i64 + drow);
        if first < 0 {
            return None;
        }
        let groups = &self.wb.sheet_by_id(sheet)?.groups;
        let group = groups.get(groups.at(first as u32, col)?)?;
        // Every row this group reads there has to belong to that one group.
        if last as u32 > group.r1 || last < first {
            return None;
        }
        let prog = group.prog.clone();
        if prog.chain
            || prog.reads_cells
            || prog.ops.len() > 48
            || self.ops.len() + prog.ops.len() > 200
        {
            return None;
        }
        // Remember where things stood, to give up cleanly.
        let mark = (
            self.ops.len(),
            self.sources.len(),
            self.reads.len(),
            self.fixed.len(),
            self.chain,
        );
        let mut map: Vec<usize> = Vec::with_capacity(prog.ops.len());
        let mut ok = true;
        for op in &prog.ops {
            let on = |c: &Compiler, r: &usize| c.on_self[map[*r]];
            let (copied, on_self) = match op {
                Op::Source(s) => {
                    let src = prog.sources[*s];
                    match self.read(src.sheet, src.col, src.drow as i64 + drow) {
                        Some(moved) => {
                            let own = self.is_own(src.sheet, src.col);
                            (Op::Source(self.source(moved)), own)
                        }
                        None => {
                            ok = false;
                            break;
                        }
                    }
                }
                Op::Fixed(i) => {
                    self.fixed.push(prog.fixed[*i].clone());
                    (Op::Fixed(self.fixed.len() - 1), false)
                }
                Op::Const(v) => (Op::Const(v.clone()), false),
                Op::Unary(u, a) => (Op::Unary(*u, map[*a]), on(self, a)),
                Op::Binary(b, x, y) => {
                    (Op::Binary(*b, map[*x], map[*y]), on(self, x) || on(self, y))
                }
                Op::If { cond, then, other } => (
                    Op::If {
                        cond: map[*cond],
                        then: map[*then],
                        other: other.map(|o| map[o]),
                    },
                    on(self, cond) || on(self, then) || other.is_some_and(|o| on(self, &o)),
                ),
                Op::IfError {
                    value,
                    other,
                    na_only,
                } => (
                    Op::IfError {
                        value: map[*value],
                        other: map[*other],
                        na_only: *na_only,
                    },
                    on(self, value) || on(self, other),
                ),
                Op::Concat(parts) => (
                    Op::Concat(parts.iter().map(|p| map[*p]).collect()),
                    parts.iter().any(|p| on(self, p)),
                ),
                Op::Settle(a) => (Op::Settle(map[*a]), on(self, a)),
                Op::Call { spec, args } => {
                    let mut moved = Vec::with_capacity(args.len());
                    let mut any = false;
                    for a in args {
                        match a {
                            Arg::Reg(r) => {
                                any |= on(self, r);
                                moved.push(Arg::Reg(map[*r]));
                            }
                            Arg::Missing => moved.push(Arg::Missing),
                            _ => ok = false,
                        }
                    }
                    (Op::Call { spec, args: moved }, any)
                }
            };
            if !ok {
                break;
            }
            map.push(self.push(copied, on_self));
        }
        if !ok {
            self.ops.truncate(mark.0);
            self.on_self.truncate(mark.0);
            self.sources.truncate(mark.1);
            self.reads.truncate(mark.2);
            self.fixed.truncate(mark.3);
            self.chain = mark.4;
            return None;
        }
        self.inlined.push((sheet, col));
        let result = map[prog.result];
        let on_self = self.on_self[result];
        Some(self.push(Op::Settle(result), on_self))
    }

    /// True when the value of `e` is the same in every row of the group.
    fn is_fixed(&self, e: &Expr) -> bool {
        match e {
            Expr::Number(_) | Expr::Text(_) | Expr::Bool(_) | Expr::Error(_) | Expr::Missing => {
                true
            }
            Expr::Array(_) => true,
            Expr::Cell { at, .. } => at.abs_row,
            Expr::Range { a, b, kind, .. } => *kind == RangeKind::Cols || (a.abs_row && b.abs_row),
            Expr::Unary(_, x) | Expr::Paren(x) => self.is_fixed(x),
            Expr::Binary(_, a, b) => self.is_fixed(a) && self.is_fixed(b),
            Expr::Func(spec, args) => {
                spec.flags & VOLATILE == 0
                    && !depends_on_place(spec.name)
                    && args.iter().all(|a| self.is_fixed(a))
            }
            _ => false,
        }
    }

    /// True when `e` always evaluates to a plain value, never to a reference.
    fn is_value(&self, e: &Expr) -> bool {
        match e {
            Expr::Number(_) | Expr::Text(_) | Expr::Bool(_) | Expr::Error(_) => true,
            Expr::Unary(UnOp::Neg | UnOp::Percent, _) => true,
            Expr::Binary(op, _, _) => *op != BinOp::Range,
            Expr::Func(spec, _) => {
                matches!(spec.imp, Impl::Eager(_))
                    && (spec.arrays == NONE || returns_value(spec.name))
            }
            _ => false,
        }
    }

    /// Compiles `e` where its value is wanted. Returns the register.
    fn value(&mut self, e: &Expr) -> Option<usize> {
        match e {
            Expr::Number(n) => Some(self.push(Op::Const(Value::Number(*n)), false)),
            Expr::Text(s) => Some(self.push(Op::Const(Value::Text(s.clone())), false)),
            Expr::Bool(b) => Some(self.push(Op::Const(Value::Bool(*b)), false)),
            Expr::Error(k) => Some(self.push(Op::Const(Value::Error(*k)), false)),
            Expr::Paren(x) => self.value(x),
            Expr::Unary(UnOp::Plus, x) => self.value(x),
            _ if self.is_fixed(e) => {
                self.fixed.push(e.clone());
                Some(self.push(Op::Fixed(self.fixed.len() - 1), false))
            }
            Expr::Cell { sheet, at } => {
                let sid = self.sheet_of(sheet)?;
                if let Some(reg) = self.inline(sid, at.col, at.row as i64 - self.row as i64) {
                    return Some(reg);
                }
                let s = self.read(sid, at.col, at.row as i64 - self.row as i64)?;
                let own = self.is_own(sid, at.col);
                let i = self.source(s);
                Some(self.push(Op::Source(i), own))
            }
            Expr::Unary(op, x) => {
                let a = self.value(x)?;
                let on = self.on_self[a];
                Some(self.push(Op::Unary(*op, a), on))
            }
            Expr::Binary(BinOp::Range, _, _) => None,
            Expr::Binary(BinOp::Concat, _, _) => {
                let mut parts = Vec::new();
                self.concat_parts(e, &mut parts)?;
                let on = parts.iter().any(|p| self.on_self[*p]);
                Some(self.push(Op::Concat(parts), on))
            }
            Expr::Binary(op, a, b) => {
                let x = self.value(a)?;
                let y = self.value(b)?;
                let on = self.on_self[x] || self.on_self[y];
                Some(self.push(Op::Binary(*op, x, y), on))
            }
            Expr::Func(spec, args) => self.call(spec, args),
            _ => None,
        }
    }

    fn concat_parts(&mut self, e: &Expr, parts: &mut Vec<usize>) -> Option<()> {
        match e {
            Expr::Paren(x) => self.concat_parts(x, parts),
            Expr::Binary(BinOp::Concat, a, b) => {
                self.concat_parts(a, parts)?;
                self.concat_parts(b, parts)
            }
            _ => {
                parts.push(self.value(e)?);
                Some(())
            }
        }
    }

    /// A branch of `IF`; a branch left out counts as zero.
    fn branch(&mut self, e: &Expr) -> Option<usize> {
        match e {
            Expr::Missing => Some(self.push(Op::Const(Value::Number(0.0)), false)),
            _ => self.value(e),
        }
    }

    fn call(&mut self, spec: &'static FuncSpec, args: &[Expr]) -> Option<usize> {
        // The bulk program only tracks the references written in its arguments.
        if self
            .wb
            .implicit_target(spec.name, args, self.sheet)
            .is_some()
        {
            return None;
        }
        if matches!(spec.imp, Impl::Lazy(_)) {
            return match spec.name {
                "IF" if args.len() >= 2 => {
                    let cond = self.value(&args[0])?;
                    let then = self.branch(&args[1])?;
                    let other = match args.get(2) {
                        Some(e) => Some(self.branch(e)?),
                        None => None,
                    };
                    let on = self.on_self[cond]
                        || self.on_self[then]
                        || other.is_some_and(|o| self.on_self[o]);
                    Some(self.push(Op::If { cond, then, other }, on))
                }
                "IFERROR" | "IFNA" if args.len() == 2 => {
                    let value = self.value(&args[0])?;
                    let other = self.branch(&args[1])?;
                    let on = self.on_self[value] || self.on_self[other];
                    Some(self.push(
                        Op::IfError {
                            value,
                            other,
                            na_only: spec.name == "IFNA",
                        },
                        on,
                    ))
                }
                _ => None,
            };
        }
        if spec.flags & VOLATILE != 0 || depends_on_place(spec.name) {
            return None;
        }
        let mut out = Vec::with_capacity(args.len());
        let mut on = false;
        for (i, a) in args.iter().enumerate() {
            let mut a = a;
            while let Expr::Paren(x) = a {
                a = x;
            }
            let arg = if matches!(a, Expr::Missing) {
                Arg::Missing
            } else if spec.accepts_array(i) {
                self.reference(a)?
            } else {
                Arg::Reg(self.value(a)?)
            };
            if let Arg::Reg(r) = &arg {
                on |= self.on_self[*r];
            }
            out.push(arg);
        }
        Some(self.push(Op::Call { spec, args: out }, on))
    }

    /// An argument for a parameter that takes references and ranges whole.
    fn reference(&mut self, a: &Expr) -> Option<Arg> {
        match a {
            Expr::Cell { sheet, at } => {
                let sid = self.sheet_of(sheet)?;
                if at.abs_row {
                    let area = Area::cell(sid, at.row, at.col);
                    self.fixed_areas.push(area);
                    Some(Arg::Fixed(area))
                } else {
                    // A function reads the cell itself, which a chain has not written yet.
                    if self.is_own(sid, at.col) {
                        return None;
                    }
                    let s = self.read(sid, at.col, at.row as i64 - self.row as i64)?;
                    Some(Arg::Cell(s))
                }
            }
            Expr::Range {
                sheet,
                a: p,
                b: q,
                kind,
            } => {
                let sid = self.sheet_of(sheet)?;
                if *kind == RangeKind::Cols || (p.abs_row && q.abs_row) {
                    let area = Area::new(sid, p.row, p.col, q.row, q.col);
                    self.fixed_areas.push(area);
                    return Some(Arg::Fixed(area));
                }
                if *kind != RangeKind::Cells || p.abs_row || q.abs_row {
                    return None;
                }
                let (d1, d2) = (
                    p.row.min(q.row) as i64 - self.row as i64,
                    p.row.max(q.row) as i64 - self.row as i64,
                );
                let (c1, c2) = (p.col.min(q.col), p.col.max(q.col));
                if (d2 - d1 + 1) * (c2 - c1 + 1) as i64 > 256
                    || (sid == self.sheet && c1 <= self.col && self.col <= c2)
                {
                    return None;
                }
                for c in c1..=c2 {
                    for d in d1..=d2 {
                        self.read(sid, c, d)?;
                    }
                }
                Some(Arg::Block {
                    sheet: sid,
                    c1,
                    c2,
                    d1: d1 as i32,
                    d2: d2 as i32,
                })
            }
            _ if self.is_value(a) => Some(Arg::Reg(self.value(a)?)),
            _ => None,
        }
    }
}

// ---- running a program ------------------------------------------------------

/// The program cannot go on (an array turned up, say). The group's cells go
/// back to being evaluated one by one.
#[derive(Debug)]
pub(crate) struct Bail;

/// Text for a block of rows, stored end to end.
pub(crate) struct Texts {
    text: String,
    ends: Vec<u32>,
}

impl Texts {
    pub fn len(&self) -> usize {
        self.ends.len()
    }

    pub fn get(&self, i: usize) -> &str {
        let start = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        &self.text[start..self.ends[i] as usize]
    }
}

/// The results for a block of rows.
pub(crate) enum Block {
    Num(Vec<f64>),
    Any(Vec<Value>),
    Text(Texts),
}

impl Block {
    pub fn len(&self) -> usize {
        match self {
            Block::Num(v) => v.len(),
            Block::Any(v) => v.len(),
            Block::Text(t) => t.len(),
        }
    }
}

/// Everything a program needs to run over the rows of its group.
pub(crate) struct Run<'a> {
    pub wb: &'a Workbook,
    pub prog: &'a Program,
    pub sheet: SheetId,
    pub col: u32,
    /// The mirror behind each of `prog.sources`.
    pub cols: Vec<Arc<Column>>,
    /// The value of each of `prog.fixed`.
    pub fixed: Vec<Value>,
}

/// A register: the value of one op for every row of a block.
enum Reg<'r> {
    /// A stretch of a column mirror: element `i` is row `start + i`.
    View(&'r Column, usize),
    Num(Vec<f64>),
    Any(Vec<Value>),
    Flag(Vec<bool>),
    Text(Texts),
    /// The same value in every row.
    One(Value),
    /// Not worked out in bulk (it depends on the group's own column).
    Later,
}

enum Nums<'a> {
    Slice(&'a [f64]),
    Same(f64),
}

impl Nums<'_> {
    #[inline]
    fn at(&self, i: usize) -> f64 {
        match self {
            Nums::Slice(s) => s[i],
            Nums::Same(x) => *x,
        }
    }

    /// The numbers of `n` rows, in a vector of their own.
    fn to_vec(&self, n: usize) -> Vec<f64> {
        match self {
            Nums::Slice(s) => s[..n].to_vec(),
            Nums::Same(x) => vec![*x; n],
        }
    }
}

/// `f` of two columns of numbers for each of `n` rows. Which of the two is
/// a column and which the same number in every row is settled once, not
/// for every row, which leaves loops the compiler can turn into wide ones.
#[inline]
fn zip_nums<T>(x: &Nums, y: &Nums, n: usize, f: impl Fn(f64, f64) -> T) -> Vec<T> {
    match (x, y) {
        (Nums::Slice(a), Nums::Slice(b)) => {
            a[..n].iter().zip(&b[..n]).map(|(p, q)| f(*p, *q)).collect()
        }
        (Nums::Slice(a), Nums::Same(q)) => a[..n].iter().map(|p| f(*p, *q)).collect(),
        (Nums::Same(p), Nums::Slice(b)) => b[..n].iter().map(|q| f(*p, *q)).collect(),
        (Nums::Same(p), Nums::Same(q)) => (0..n).map(|_| f(*p, *q)).collect(),
    }
}

impl Reg<'_> {
    /// The numbers, if every element is one.
    fn nums(&self, n: usize) -> Option<Nums<'_>> {
        match self {
            Reg::Num(v) => Some(Nums::Slice(v)),
            Reg::One(Value::Number(x)) => Some(Nums::Same(*x)),
            Reg::View(col, start) if n > 0 && col.all_numbers(*start, *start + n - 1) => {
                Some(Nums::Slice(&col.nums[*start..*start + n]))
            }
            _ => None,
        }
    }

    fn value(&self, i: usize) -> Value {
        match self {
            Reg::View(col, start) => col.value(*start + i),
            Reg::Num(v) => Value::Number(v[i]),
            Reg::Any(v) => v[i].clone(),
            Reg::Flag(v) => Value::Bool(v[i]),
            Reg::Text(t) => Value::text(t.get(i)),
            Reg::One(v) => v.clone(),
            Reg::Later => Value::Empty,
        }
    }
}

/// The spans of rows `lo..=hi` that fall into one mirror block each, as
/// `(first row, number of rows)`.
pub(crate) fn blocks(lo: usize, hi: usize) -> Vec<(usize, usize)> {
    pieces(lo, hi, BLOCK)
}

/// Rows `lo..=hi` cut into spans of at most `size` rows that do not cross
/// a multiple of `size`.
pub(crate) fn pieces(lo: usize, hi: usize, size: usize) -> Vec<(usize, usize)> {
    let mut out = Vec::with_capacity((hi - lo) / size + 2);
    let mut at = lo;
    while at <= hi {
        let end = ((at / size + 1) * size).min(hi + 1);
        out.push((at, end - at));
        at = end;
    }
    out
}

fn settle(v: Value) -> Value {
    match v {
        Value::Empty => Value::Number(0.0),
        other => other,
    }
}

fn scalar_unary(op: UnOp, v: &Value) -> Value {
    match op {
        UnOp::Plus => v.clone(),
        UnOp::Neg => match to_number(v) {
            Ok(n) => Value::Number(-n),
            Err(e) => Value::Error(e),
        },
        UnOp::Percent => match to_number(v) {
            Ok(n) => Value::Number(n / 100.0),
            Err(e) => Value::Error(e),
        },
    }
}

fn unary<'r>(op: UnOp, a: &Reg<'r>, n: usize) -> Reg<'r> {
    if let Some(x) = a.nums(n) {
        return Reg::Num(
            (0..n)
                .map(|i| match op {
                    UnOp::Neg => -x.at(i),
                    UnOp::Percent => x.at(i) / 100.0,
                    UnOp::Plus => x.at(i),
                })
                .collect(),
        );
    }
    Reg::Any((0..n).map(|i| scalar_unary(op, &a.value(i))).collect())
}

fn is_comparison(op: BinOp) -> bool {
    matches!(
        op,
        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
    )
}

/// A binary operator on two columns of numbers. `None` when some row does
/// not come out as a number (a division by zero, say).
fn binary_nums<'r>(op: BinOp, x: &Nums, y: &Nums, n: usize) -> Option<Reg<'r>> {
    if is_comparison(op) {
        return Some(Reg::Flag(match op {
            BinOp::Eq => zip_nums(x, y, n, nearly_equal),
            BinOp::Ne => zip_nums(x, y, n, |p, q| !nearly_equal(p, q)),
            BinOp::Lt => zip_nums(x, y, n, |p, q| !nearly_equal(p, q) && p < q),
            BinOp::Le => zip_nums(x, y, n, |p, q| nearly_equal(p, q) || p < q),
            BinOp::Gt => zip_nums(x, y, n, |p, q| !nearly_equal(p, q) && p > q),
            _ => zip_nums(x, y, n, |p, q| nearly_equal(p, q) || p > q),
        }));
    }
    let out = match op {
        BinOp::Add => zip_nums(x, y, n, |p, q| snap(p + q, p, q)),
        BinOp::Sub => zip_nums(x, y, n, |p, q| snap(p - q, p, q)),
        BinOp::Mul => zip_nums(x, y, n, |p, q| p * q),
        // A division by zero does not come out as a number, which the
        // check below finds.
        BinOp::Div => zip_nums(x, y, n, |p, q| p / q),
        BinOp::Pow => {
            let mut out = Vec::with_capacity(n);
            for i in 0..n {
                out.push(power(x.at(i), y.at(i)).ok()?);
            }
            out
        }
        _ => return None,
    };
    if !out.iter().all(|r| r.is_finite()) {
        return None;
    }
    Some(Reg::Num(out))
}

/// A column compared with one value, with each distinct text of the column
/// compared only once.
fn compare_view<'r>(op: BinOp, a: &Reg, b: &Reg, n: usize) -> Option<Reg<'r>> {
    let (col, start, k, flipped) = match (a, b) {
        (Reg::View(c, s), Reg::One(k)) => (*c, *s, k, false),
        (Reg::One(k), Reg::View(c, s)) => (*c, *s, k, true),
        _ => return None,
    };
    if matches!(k, Value::Error(_) | Value::Array(_)) {
        return None;
    }
    let test = |v: &Value| {
        let ord = if flipped {
            compare(k, v)
        } else {
            compare(v, k)
        };
        match op {
            BinOp::Eq => ord.is_eq(),
            BinOp::Ne => ord.is_ne(),
            BinOp::Lt => ord.is_lt(),
            BinOp::Le => ord.is_le(),
            BinOp::Gt => ord.is_gt(),
            _ => ord.is_ge(),
        }
    };
    // Per distinct text: 0 not asked yet, 1 no, 2 yes.
    let mut known: Vec<u8> = Vec::new();
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let row = start + i;
        out.push(match col.kind(row) {
            column::ERR => return None,
            column::TEXT => {
                let id = col.text_id(row) as usize;
                if known.len() <= id {
                    known.resize(col.dict.len(), 0);
                }
                if known[id] == 0 {
                    known[id] = if test(&Value::Text(col.dict[id].clone())) {
                        2
                    } else {
                        1
                    };
                }
                known[id] == 2
            }
            column::NUM => test(&Value::Number(col.nums[row])),
            column::EMPTY => test(&Value::Empty),
            _ => test(&col.value(row)),
        });
    }
    Some(Reg::Flag(out))
}

fn binary<'r>(op: BinOp, a: &Reg<'r>, b: &Reg<'r>, n: usize) -> Reg<'r> {
    if let (Some(x), Some(y)) = (a.nums(n), b.nums(n)) {
        if let Some(r) = binary_nums(op, &x, &y, n) {
            return r;
        }
    } else if is_comparison(op) {
        if let Some(r) = compare_view(op, a, b, n) {
            return r;
        }
    }
    Reg::Any(
        (0..n)
            .map(|i| scalar_binary(op, &a.value(i), &b.value(i)))
            .collect(),
    )
}

fn scalar_if(cond: &Value, then: impl FnOnce() -> Value, other: impl FnOnce() -> Value) -> Value {
    match to_bool(cond) {
        Ok(true) => then(),
        Ok(false) => other(),
        Err(e) => Value::Error(e),
    }
}

fn if_<'r>(cond: &Reg<'r>, then: &Reg<'r>, other: Option<&Reg<'r>>, n: usize) -> Reg<'r> {
    if let Reg::Flag(c) = cond {
        if let (Some(t), Some(e)) = (then.nums(n), other.and_then(|o| o.nums(n))) {
            let c = &c[..n];
            let pick = |(c, (a, b)): (&bool, (f64, f64))| if *c { a } else { b };
            return Reg::Num(match (&t, &e) {
                (Nums::Slice(a), Nums::Slice(b)) => c
                    .iter()
                    .zip(a[..n].iter().zip(&b[..n]).map(|(a, b)| (*a, *b)))
                    .map(pick)
                    .collect(),
                (Nums::Slice(a), Nums::Same(b)) => c
                    .iter()
                    .zip(a[..n].iter().map(|a| (*a, *b)))
                    .map(pick)
                    .collect(),
                (Nums::Same(a), Nums::Slice(b)) => c
                    .iter()
                    .zip(b[..n].iter().map(|b| (*a, *b)))
                    .map(pick)
                    .collect(),
                (Nums::Same(a), Nums::Same(b)) => {
                    c.iter().map(|c| if *c { *a } else { *b }).collect()
                }
            });
        }
    }
    let otherwise = |i: usize| match other {
        Some(o) => o.value(i),
        None => Value::Bool(false),
    };
    Reg::Any(
        (0..n)
            .map(|i| match cond {
                Reg::Flag(c) => {
                    if c[i] {
                        then.value(i)
                    } else {
                        otherwise(i)
                    }
                }
                _ => scalar_if(&cond.value(i), || then.value(i), || otherwise(i)),
            })
            .collect(),
    )
}

fn is_hit(v: &Value, na_only: bool) -> bool {
    if na_only {
        matches!(v, Value::Error(ErrorKind::NA))
    } else {
        v.is_error()
    }
}

fn if_error<'r>(value: &Reg<'r>, other: &Reg<'r>, na_only: bool, n: usize) -> Reg<'r> {
    if let Some(x) = value.nums(n) {
        return Reg::Num(x.to_vec(n));
    }
    Reg::Any(
        (0..n)
            .map(|i| {
                let v = value.value(i);
                if is_hit(&v, na_only) {
                    other.value(i)
                } else {
                    v
                }
            })
            .collect(),
    )
}

/// Appends the text a value turns into when it is joined to other text.
/// False for an error, which makes the whole result that error.
fn push_text(out: &mut String, v: &Value) -> bool {
    match v {
        Value::Text(s) => out.push_str(s),
        Value::Number(x) => push_number(out, *x),
        Value::Empty => {}
        Value::Bool(b) => out.push_str(if *b { "TRUE" } else { "FALSE" }),
        Value::Error(_) | Value::Array(_) => return false,
    }
    true
}

fn concat<'r>(parts: &[usize], regs: &[Reg<'r>], n: usize) -> Reg<'r> {
    let mut text = String::with_capacity(n * 12);
    let mut ends = Vec::with_capacity(n);
    let mut whole = true;
    'rows: for i in 0..n {
        for &p in parts {
            let ok = match &regs[p] {
                Reg::Num(v) => {
                    push_number(&mut text, v[i]);
                    true
                }
                Reg::Flag(v) => {
                    text.push_str(if v[i] { "TRUE" } else { "FALSE" });
                    true
                }
                Reg::Text(t) => {
                    text.push_str(t.get(i));
                    true
                }
                Reg::View(col, start) => {
                    let row = start + i;
                    match col.kind(row) {
                        column::NUM => push_number(&mut text, col.nums[row]),
                        column::TEXT => text.push_str(col.text_at(row)),
                        column::EMPTY => {}
                        column::BOOL => text.push_str(if col.nums[row] != 0.0 {
                            "TRUE"
                        } else {
                            "FALSE"
                        }),
                        _ => {
                            whole = false;
                            break 'rows;
                        }
                    }
                    true
                }
                Reg::Any(v) => push_text(&mut text, &v[i]),
                Reg::One(v) => push_text(&mut text, v),
                Reg::Later => false,
            };
            if !ok {
                whole = false;
                break 'rows;
            }
        }
        ends.push(text.len() as u32);
    }
    if whole {
        return Reg::Text(Texts { text, ends });
    }
    // An error somewhere in the block: join the way the operator itself does.
    Reg::Any(
        (0..n)
            .map(|i| {
                let mut acc = regs[parts[0]].value(i);
                for &p in &parts[1..] {
                    acc = scalar_binary(BinOp::Concat, &acc, &regs[p].value(i));
                }
                acc
            })
            .collect(),
    )
}

/// The argument list for one row.
fn operands(args: &[Arg], row: u32, value: &dyn Fn(usize) -> Value, out: &mut Vec<Operand>) {
    out.clear();
    for a in args {
        out.push(match a {
            Arg::Reg(r) => Operand::Val(value(*r)),
            Arg::Cell(s) => Operand::Ref(Area::cell(
                s.sheet,
                (row as i64 + s.drow as i64) as u32,
                s.col,
            )),
            Arg::Block {
                sheet,
                c1,
                c2,
                d1,
                d2,
            } => Operand::Ref(Area {
                sheet: *sheet,
                r1: (row as i64 + *d1 as i64) as u32,
                c1: *c1,
                r2: (row as i64 + *d2 as i64) as u32,
                c2: *c2,
            }),
            Arg::Fixed(area) => Operand::Ref(*area),
            Arg::Missing => Operand::Missing,
        });
    }
}

/// Calls a function for one row, the way the evaluator calls it.
fn call_one(ctx: &mut EvalCtx, spec: &'static FuncSpec, ops: &[Operand]) -> Result<Value, Bail> {
    let Impl::Eager(f) = spec.imp else {
        return Err(Bail);
    };
    Ok(match f(ctx, ops) {
        Ok(op) => match ctx.to_value(op) {
            Value::Array(_) => return Err(Bail),
            v => v,
        },
        Err(e) => Value::Error(e),
    })
}

fn call<'r>(
    run: &Run,
    spec: &'static FuncSpec,
    args: &[Arg],
    regs: &[Reg<'r>],
    first: usize,
    n: usize,
) -> Result<Reg<'r>, Bail> {
    // Rounding plain numbers to a fixed number of places needs no ceremony.
    if spec.name == "ROUND" {
        if let [Arg::Reg(a), Arg::Reg(d)] = args {
            if let (Some(x), Reg::One(Value::Number(d))) = (regs[*a].nums(n), &regs[*d]) {
                let digits = d.trunc().clamp(-300.0, 300.0) as i32;
                return Ok(Reg::Num(match &x {
                    Nums::Slice(s) => s[..n].iter().map(|v| round_half_away(*v, digits)).collect(),
                    Nums::Same(v) => vec![round_half_away(*v, digits); n],
                }));
            }
        }
    }
    let mut ctx = EvalCtx::new(run.wb, run.sheet, first as u32, run.col);
    let mut ops: Vec<Operand> = Vec::with_capacity(args.len());
    let mut out: Vec<Value> = Vec::with_capacity(n);
    let mut all_numbers = true;
    for i in 0..n {
        let row = (first + i) as u32;
        ctx.row = row;
        operands(args, row, &|r| regs[r].value(i), &mut ops);
        let v = call_one(&mut ctx, spec, &ops)?;
        all_numbers &= v.is_number();
        out.push(v);
    }
    if all_numbers {
        return Ok(Reg::Num(out.iter().filter_map(Value::as_number).collect()));
    }
    Ok(Reg::Any(out))
}

fn eval_op<'r>(
    run: &'r Run,
    op: &Op,
    regs: &[Reg<'r>],
    first: usize,
    n: usize,
) -> Result<Reg<'r>, Bail> {
    Ok(match op {
        Op::Source(s) => {
            let start = first as i64 + run.prog.sources[*s].drow as i64;
            Reg::View(&run.cols[*s], start.max(0) as usize)
        }
        Op::Fixed(i) => Reg::One(run.fixed[*i].clone()),
        Op::Const(v) => Reg::One(v.clone()),
        Op::Unary(op, a) => unary(*op, &regs[*a], n),
        Op::Binary(op, a, b) => binary(*op, &regs[*a], &regs[*b], n),
        Op::If { cond, then, other } => if_(&regs[*cond], &regs[*then], other.map(|o| &regs[o]), n),
        Op::IfError {
            value,
            other,
            na_only,
        } => if_error(&regs[*value], &regs[*other], *na_only, n),
        Op::Concat(parts) => concat(parts, regs, n),
        Op::Settle(a) => match regs[*a].nums(n) {
            Some(x) => Reg::Num(x.to_vec(n)),
            None => Reg::Any((0..n).map(|i| settle(regs[*a].value(i))).collect()),
        },
        Op::Call { spec, args } => call(run, spec, args, regs, first, n)?,
    })
}

fn finish(reg: Reg, n: usize) -> Block {
    match reg {
        Reg::Num(v) => Block::Num(v),
        Reg::Text(t) => Block::Text(t),
        Reg::Flag(v) => Block::Any(v.into_iter().map(Value::Bool).collect()),
        Reg::Any(v) => Block::Any(v.into_iter().map(settle).collect()),
        Reg::One(v) => match settle(v) {
            Value::Number(x) => Block::Num(vec![x; n]),
            v => Block::Any(vec![v; n]),
        },
        Reg::View(col, start) => {
            if n > 0 && col.all_numbers(start, start + n - 1) {
                Block::Num(col.nums[start..start + n].to_vec())
            } else {
                Block::Any((0..n).map(|i| settle(col.value(start + i))).collect())
            }
        }
        Reg::Later => Block::Any(vec![Value::Number(0.0); n]),
    }
}

/// Works out `n` rows of a group, starting at row `first`. Any thread may
/// run this; blocks do not depend on one another.
pub(crate) fn compute_block(run: &Run, first: usize, n: usize) -> Result<Block, Bail> {
    let prog = run.prog;
    let mut regs: Vec<Reg> = Vec::with_capacity(prog.ops.len());
    for op in &prog.ops {
        let reg = eval_op(run, op, &regs, first, n)?;
        regs.push(reg);
    }
    Ok(finish(regs.swap_remove(prog.result), n))
}

/// Puts the results for a block of rows into their cells and, where the
/// column has a mirror, into the mirror's numbers and kinds for these rows.
/// Returns whether they were all numbers: a mirror is only kept up in bulk
/// for numbers.
pub(crate) fn write_block(
    block: Block,
    cells: &mut [Value],
    mirror: Option<(&mut [f64], &mut [u8])>,
) -> bool {
    match block {
        Block::Num(v) => {
            match mirror {
                // The mirror says what the cells hold and is a third of
                // their size: where it has these numbers already, the
                // cells are not even looked at.
                Some((nums, kinds)) => {
                    let same = kinds.iter().all(|k| *k == column::NUM)
                        && nums
                            .iter()
                            .zip(&v)
                            .all(|(old, new)| old.to_bits() == new.to_bits());
                    if !same {
                        let rows = cells.iter_mut().zip(&v).zip(nums.iter_mut().zip(kinds));
                        for ((cell, x), (old, kind)) in rows {
                            if *kind != column::NUM || old.to_bits() != x.to_bits() {
                                *cell = Value::Number(*x);
                                *old = *x;
                                *kind = column::NUM;
                            }
                        }
                    }
                }
                None => {
                    for (cell, x) in cells.iter_mut().zip(&v) {
                        // A cell that already shows the number is left alone.
                        if !matches!(cell, Value::Number(old) if old.to_bits() == x.to_bits()) {
                            *cell = Value::Number(*x);
                        }
                    }
                }
            }
            true
        }
        Block::Any(v) => {
            let all_numbers = v.iter().all(Value::is_number);
            if let (Some((nums, kinds)), true) = (mirror, all_numbers) {
                for (slot, x) in nums.iter_mut().zip(&v) {
                    *slot = x.as_number().unwrap_or(0.0);
                }
                kinds.fill(column::NUM);
            }
            for (cell, x) in cells.iter_mut().zip(v) {
                *cell = x;
            }
            all_numbers
        }
        Block::Text(t) => {
            for (i, cell) in cells.iter_mut().enumerate().take(t.len()) {
                let s = t.get(i);
                // Text that did not change keeps the string it has.
                if !matches!(&*cell, Value::Text(old) if **old == *s) {
                    *cell = Value::text(s);
                }
            }
            false
        }
    }
}

/// True if a sum is what it looks like: not so close to zero that it
/// counts as zero, and not too large to be a number.
#[inline]
fn plain_sum(sum: f64, before: f64, added: f64) -> bool {
    sum.is_finite() & (snap(sum, before, added).to_bits() == sum.to_bits())
}

/// The sums of one block of a running total, worked out ahead of time from
/// a guess at the total above the block.
pub(crate) struct Ahead {
    pub start: f64,
    pub sums: Vec<f64>,
}

/// Adds up a block of a running total starting from `start`, which is a
/// guess: what the row above the block held before this recalculation. A
/// running total has to be worked out from the top down, one row waiting
/// for the other, but if the row above a block comes out as it was, these
/// are the block's sums, added in the same order, and nobody has had to
/// wait for them; if it does not, they are thrown away. So when a column
/// is recalculated and mostly comes out as before, other cores can do the
/// adding. `None` if the block is not a plain running total, or a sum
/// needs the care that the row-by-row way takes.
pub(crate) fn sum_ahead(run: &Run, first: usize, n: usize, start: f64) -> Option<Ahead> {
    let prog = run.prog;
    let (BinOp::Add, x, _) = prog.running? else {
        return None;
    };
    let mut regs: Vec<Reg> = Vec::with_capacity(prog.ops.len());
    for (k, op) in prog.ops.iter().enumerate() {
        let reg = if prog.on_self[k] {
            Reg::Later
        } else {
            eval_op(run, op, &regs, first, n).ok()?
        };
        regs.push(reg);
    }
    let Some(Nums::Slice(vs)) = regs[x].nums(n) else {
        return None;
    };
    let vs = &vs[..n];
    let mut sums = Vec::with_capacity(n);
    let mut sum = start;
    for v in vs {
        sum += v;
        sums.push(sum);
    }
    let mut plain = plain_sum(sums[0], start, vs[0]);
    for (pair, v) in sums.windows(2).zip(&vs[1..]) {
        plain &= plain_sum(pair[1], pair[0], *v);
    }
    plain.then_some(Ahead { start, sums })
}

/// Works out rows `lo..=hi` of a group that reads its own earlier rows,
/// from the top down, writing each result into the column (`values`) and
/// its mirror (`own`) as it goes, since the next row may read it. The
/// parts of the formula that do not depend on the column itself are still
/// worked out a block at a time. Returns whether every row came out as a
/// number by the short way; the caller brings the mirror's counts up to
/// date afterwards with `Column::recount` or `recount_numbers`.
///
/// The rows of a plain running total are left in the mirror only: `late`
/// lists the spans `(first row, rows)` whose cells the caller still has to
/// write from the mirror, which unlike the sums can be done by all cores.
/// `ahead` hands over what another core may have added up for the block
/// that starts at a row (see `sum_ahead`).
pub(crate) fn compute_chain(
    run: &Run,
    lo: usize,
    hi: usize,
    own: &mut Column,
    values: &mut [Value],
    late: &mut Vec<(usize, usize)>,
    ahead: &dyn Fn(usize) -> Option<Ahead>,
) -> Result<bool, Bail> {
    let prog = run.prog;
    let mut numbers = true;
    let mut ctx = EvalCtx::new(run.wb, run.sheet, lo as u32, run.col);
    let mut ops: Vec<Operand> = Vec::new();
    let mut scratch: Vec<Value> = vec![Value::Empty; prog.ops.len()];
    for (first, n) in blocks(lo, hi) {
        if let Some(guess) = ahead(first) {
            // Sums from another core: they stand if the total above this
            // block came out as that core took it to be.
            let above = match first.checked_sub(1).map(|r| own.kind(r)) {
                Some(column::NUM) => Some(own.nums[first - 1]),
                Some(column::EMPTY) | None => Some(0.0),
                _ => None,
            };
            if guess.sums.len() == n && above.is_some_and(|a| a.to_bits() == guess.start.to_bits())
            {
                let out = &mut own.nums[first..first + n];
                let kinds = &mut own.kinds[first..first + n];
                let same = kinds.iter().all(|k| *k == column::NUM)
                    && out
                        .iter()
                        .zip(&guess.sums)
                        .all(|(old, new)| old.to_bits() == new.to_bits());
                if !same {
                    out.copy_from_slice(&guess.sums);
                    kinds.fill(column::NUM);
                    late.push((first, n));
                }
                continue;
            }
        }
        let mut regs: Vec<Reg> = Vec::with_capacity(prog.ops.len());
        for (k, op) in prog.ops.iter().enumerate() {
            let reg = if prog.on_self[k] {
                Reg::Later
            } else {
                eval_op(run, op, &regs, first, n)?
            };
            regs.push(reg);
        }
        let mut i = 0;
        // `above ± x` over plain numbers: a running total.
        if let Some((op, x, above_left)) = prog.running {
            if let Some(xs) = regs[x].nums(n) {
                let start = match first.checked_sub(1).map(|r| own.kind(r)) {
                    Some(column::NUM) => Some(own.nums[first - 1]),
                    Some(column::EMPTY) | None => Some(0.0),
                    _ => None,
                };
                if let Some(mut acc) = start {
                    if let (BinOp::Add, Nums::Slice(vs)) = (op, &xs) {
                        // The common case, a column added up. Only the
                        // sums here: each has to wait for the one before
                        // it, so nothing else is done on the way. The
                        // cells do not wait for each other and are left
                        // to the caller, if anything changed at all.
                        //
                        // A sum that is zero to fifteen digits counts as
                        // zero, and one too large is an error. Both are
                        // rare, and looking for them between one sum and
                        // the next would make every row wait: the block is
                        // added up as if neither happened, and done again
                        // a row at a time if one did.
                        let out = &mut own.nums[first..first + n];
                        let vs = &vs[..n];
                        let (mut sum, mut differs) = (acc, 0u64);
                        for (v, slot) in vs.iter().zip(out.iter_mut()) {
                            sum += v;
                            differs |= slot.to_bits() ^ sum.to_bits();
                            *slot = sum;
                        }
                        // The looking, which the compiler can do several
                        // rows at a time.
                        let mut plain = plain_sum(out[0], acc, vs[0]);
                        for (pair, v) in out.windows(2).zip(&vs[1..]) {
                            plain &= plain_sum(pair[1], pair[0], *v);
                        }
                        let changed = if plain {
                            acc = sum;
                            i = n;
                            differs != 0
                        } else {
                            for (v, slot) in vs.iter().zip(out.iter_mut()) {
                                let r = snap(acc + v, acc, *v);
                                if !r.is_finite() {
                                    break;
                                }
                                acc = r;
                                *slot = r;
                                i += 1;
                            }
                            true
                        };
                        let were_numbers = own.kinds[first..first + i]
                            .iter()
                            .all(|k| *k == column::NUM);
                        if i > 0 && (changed || !were_numbers) {
                            late.push((first, i));
                        }
                    }
                    while i < n {
                        let v = xs.at(i);
                        let r = match (op, above_left) {
                            (BinOp::Add, _) => snap(acc + v, acc, v),
                            (BinOp::Sub, true) => snap(acc - v, acc, v),
                            (BinOp::Sub, false) => snap(v - acc, v, acc),
                            _ => acc * v,
                        };
                        if !r.is_finite() {
                            break;
                        }
                        acc = r;
                        let row = first + i;
                        own.nums[row] = r;
                        let cell = &mut values[row];
                        if !matches!(cell, Value::Number(old) if old.to_bits() == r.to_bits()) {
                            *cell = Value::Number(r);
                        }
                        i += 1;
                    }
                    own.kinds[first..first + i].fill(column::NUM);
                }
            }
        }
        // Whatever is left of the block, one row at a time.
        numbers &= i == n;
        while i < n {
            let row = first + i;
            ctx.row = row as u32;
            for (k, op) in prog.ops.iter().enumerate() {
                if !prog.on_self[k] {
                    continue;
                }
                let get = |r: usize| -> Value {
                    if prog.on_self[r] {
                        scratch[r].clone()
                    } else {
                        regs[r].value(i)
                    }
                };
                let v = match op {
                    Op::Source(s) => {
                        let at = row as i64 + prog.sources[*s].drow as i64;
                        if at >= 0 {
                            own.value(at as usize)
                        } else {
                            Value::Empty
                        }
                    }
                    Op::Unary(u, a) => scalar_unary(*u, &get(*a)),
                    Op::Binary(b, x, y) => scalar_binary(*b, &get(*x), &get(*y)),
                    Op::If { cond, then, other } => scalar_if(
                        &get(*cond),
                        || get(*then),
                        || match other {
                            Some(o) => get(*o),
                            None => Value::Bool(false),
                        },
                    ),
                    Op::IfError {
                        value,
                        other,
                        na_only,
                    } => {
                        let v = get(*value);
                        if is_hit(&v, *na_only) {
                            get(*other)
                        } else {
                            v
                        }
                    }
                    Op::Concat(parts) => {
                        let mut acc = get(parts[0]);
                        for &p in &parts[1..] {
                            acc = scalar_binary(BinOp::Concat, &acc, &get(p));
                        }
                        acc
                    }
                    Op::Call { spec, args } => {
                        operands(args, row as u32, &get, &mut ops);
                        call_one(&mut ctx, spec, &ops)?
                    }
                    Op::Settle(a) => settle(get(*a)),
                    Op::Fixed(_) | Op::Const(_) => Value::Empty,
                };
                scratch[k] = v;
            }
            let v = settle(scratch[prog.result].clone());
            own.set(row, &v);
            values[row] = v;
            i += 1;
        }
    }
    Ok(numbers)
}

// ---- the groups of a sheet ----------------------------------------------------

/// A run of cells in one column whose formulas are one formula filled down.
pub(crate) struct Group {
    pub col: u32,
    pub r0: u32,
    pub r1: u32,
    pub prog: Arc<Program>,
    /// The rows waiting to be recalculated, as one span.
    pub dirty: Option<(u32, u32)>,
    pub in_progress: bool,
    /// Set while the group sits in the queue of a dependency trace.
    pub queued: bool,
}

/// The groups of one sheet. They are derived from the formulas, so a copy
/// of a sheet starts with none.
#[derive(Default)]
pub(crate) struct Groups {
    list: Vec<Option<Group>>,
    /// For each column, its groups from the top down.
    by_col: crate::util::FxHashMap<u32, Vec<usize>>,
    /// The groups with rows waiting to be recalculated.
    pub waiting: Vec<usize>,
}

impl Clone for Groups {
    fn clone(&self) -> Groups {
        Groups::default()
    }
}

impl std::fmt::Debug for Groups {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Groups({})",
            self.by_col.values().map(Vec::len).sum::<usize>()
        )
    }
}

impl Groups {
    pub fn clear(&mut self) {
        self.list.clear();
        self.by_col.clear();
        self.waiting.clear();
    }

    pub fn get(&self, id: usize) -> Option<&Group> {
        self.list.get(id).and_then(Option::as_ref)
    }

    /// How many group slots there are, removed groups included.
    pub fn count(&self) -> usize {
        self.list.len()
    }

    /// How many cells the groups hold between them.
    pub fn rows(&self) -> usize {
        self.list
            .iter()
            .flatten()
            .map(|g| (g.r1 - g.r0) as usize + 1)
            .sum()
    }

    pub fn get_mut(&mut self, id: usize) -> Option<&mut Group> {
        self.list.get_mut(id).and_then(Option::as_mut)
    }

    /// The group holding a cell.
    pub fn at(&self, row: u32, col: u32) -> Option<usize> {
        let ids = self.by_col.get(&col)?;
        let i = ids.partition_point(|id| self.list[*id].as_ref().is_some_and(|g| g.r1 < row));
        let id = *ids.get(i)?;
        let g = self.list[id].as_ref()?;
        (g.r0 <= row && row <= g.r1).then_some(id)
    }

    /// The groups of a column that touch rows `r1..=r2`.
    pub fn in_rows(&self, col: u32, r1: u32, r2: u32) -> Vec<usize> {
        match self.by_col.get(&col) {
            Some(ids) => ids
                .iter()
                .copied()
                .filter(|id| {
                    self.list[*id]
                        .as_ref()
                        .is_some_and(|g| g.r0 <= r2 && r1 <= g.r1)
                })
                .collect(),
            None => Vec::new(),
        }
    }

    pub fn add(&mut self, group: Group) -> usize {
        let id = self.list.len();
        let ids = self.by_col.entry(group.col).or_default();
        let at = ids.partition_point(|i| self.list[*i].as_ref().is_some_and(|g| g.r0 < group.r0));
        ids.insert(at, id);
        self.list.push(Some(group));
        id
    }

    pub fn remove(&mut self, id: usize) -> Option<Group> {
        let group = self.list.get_mut(id)?.take()?;
        if let Some(ids) = self.by_col.get_mut(&group.col) {
            ids.retain(|i| *i != id);
            if ids.is_empty() {
                self.by_col.remove(&group.col);
            }
        }
        self.waiting.retain(|i| *i != id);
        Some(group)
    }

    /// Adds rows to those of a group that wait to be recalculated. A group
    /// that reads its own earlier rows waits from there to its end. Returns
    /// whether the waiting span grew.
    pub fn mark(&mut self, id: usize, lo: u32, hi: u32) -> bool {
        let Some(g) = self.list.get_mut(id).and_then(Option::as_mut) else {
            return false;
        };
        let lo = lo.max(g.r0);
        let hi = if g.prog.chain { g.r1 } else { hi.min(g.r1) };
        if lo > hi {
            return false;
        }
        match g.dirty {
            None => {
                g.dirty = Some((lo, hi));
                self.waiting.push(id);
                true
            }
            Some((a, b)) => {
                let wider = (a.min(lo), b.max(hi));
                g.dirty = Some(wider);
                wider != (a, b)
            }
        }
    }

    /// The group has been recalculated.
    pub fn settle(&mut self, id: usize) {
        if let Some(g) = self.list.get_mut(id).and_then(Option::as_mut) {
            g.dirty = None;
            g.in_progress = false;
        }
        self.waiting.retain(|i| *i != id);
    }

    /// True when a cell belongs to a group and waits to be recalculated with it.
    pub fn is_waiting(&self, row: u32, col: u32) -> bool {
        self.at(row, col)
            .and_then(|id| self.get(id))
            .and_then(|g| g.dirty)
            .is_some_and(|(lo, hi)| lo <= row && row <= hi)
    }

    /// Calls `f` with one waiting cell of every group that has rows
    /// waiting inside the block.
    pub fn waiting_in(&self, r1: u32, c1: u32, r2: u32, c2: u32, f: &mut dyn FnMut(u32, u32)) {
        for &id in &self.waiting {
            if let Some(g) = self.get(id) {
                if let Some((lo, hi)) = g.dirty {
                    if g.col >= c1 && g.col <= c2 && lo <= r2 && r1 <= hi {
                        f(lo.max(r1), g.col);
                    }
                }
            }
        }
    }
}
