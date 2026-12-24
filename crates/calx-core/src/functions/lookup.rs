//! Lookups and functions that work with references.

use std::cmp::Ordering;
use std::sync::Arc;

use super::criteria::{has_wildcards, wildcard_match};
use super::grid::Grid;
use super::{
    arg, func, num, text, val, EvalCtx, FnResult, FuncSpec, Operand, ALL, NONE, VOLATILE, XLFN,
};
use crate::addr::{col_name, Area, MAX_COLS, MAX_ROWS};
use crate::ast::quote_sheet_name;
use crate::eval::compare;
use crate::util::eq_text;
use crate::value::{Array, ErrorKind, Value};

fn type_rank(v: &Value) -> u8 {
    match v {
        Value::Number(_) => 0,
        Value::Text(_) => 1,
        Value::Bool(_) => 2,
        _ => 3,
    }
}

/// The value being looked for; a blank cell looks for zero.
fn needle_of(c: &EvalCtx, op: &Operand) -> Result<Value, ErrorKind> {
    match c.scalar(op) {
        Value::Error(e) => Err(e),
        Value::Empty => Ok(Value::Number(0.0)),
        v => Ok(v),
    }
}

/// One row or one column of a grid.
struct Line<'g> {
    grid: &'g Grid,
    /// True when the line runs down a column.
    vertical: bool,
    fixed: usize,
    len: usize,
}

impl<'g> Line<'g> {
    fn column(c: &EvalCtx, grid: &'g Grid, col: usize) -> Line<'g> {
        Line {
            grid,
            vertical: true,
            fixed: col,
            len: grid.data_rows(c),
        }
    }

    fn row(c: &EvalCtx, grid: &'g Grid, row: usize) -> Line<'g> {
        Line {
            grid,
            vertical: false,
            fixed: row,
            len: grid.data_cols(c),
        }
    }

    /// The line a one-dimensional grid forms, or `None` for a 2-D block.
    fn of_vector(c: &EvalCtx, grid: &'g Grid) -> Option<Line<'g>> {
        if grid.cols() == 1 {
            Some(Line::column(c, grid, 0))
        } else if grid.rows() == 1 {
            Some(Line::row(c, grid, 0))
        } else {
            None
        }
    }

    fn get<'s, 'a: 's>(&'s self, c: &EvalCtx<'a>, i: usize) -> &'s Value {
        if self.vertical {
            self.grid.get(c, i, self.fixed)
        } else {
            self.grid.get(c, self.fixed, i)
        }
    }
}

fn exact(needle: &Value, v: &Value, wild: bool) -> bool {
    match (needle, v) {
        (Value::Text(p), Value::Text(t)) => {
            if wild {
                wildcard_match(p, t)
            } else {
                eq_text(p, t)
            }
        }
        (Value::Number(_), Value::Number(_)) | (Value::Bool(_), Value::Bool(_)) => {
            compare(needle, v) == Ordering::Equal
        }
        _ => false,
    }
}

fn find_exact(
    c: &EvalCtx,
    line: &Line,
    needle: &Value,
    wild: bool,
    reverse: bool,
) -> Option<usize> {
    // A tall column is searched through its mirror, which keeps its rows
    // sorted by what they hold.
    if !wild && line.vertical && line.len > 0 {
        if let Some(a) = line.grid.area() {
            let col = a.c1 + line.fixed as u32;
            let column = Area {
                sheet: a.sheet,
                r1: a.r1,
                c1: col,
                r2: a.r1 + line.len as u32 - 1,
                c2: col,
            };
            if let Some((mirror, start, end)) = c.column(&column, 256) {
                if start >= end {
                    return None;
                }
                let hit = match needle {
                    Value::Text(s) => Some(mirror.find_text(s, start, end - 1, reverse)),
                    Value::Number(x) => Some(mirror.find_number(*x, start, end - 1, reverse)),
                    _ => None,
                };
                if let Some(hit) = hit {
                    return hit.map(|row| row - start);
                }
            }
        }
    }
    if reverse {
        (0..line.len)
            .rev()
            .find(|&i| exact(needle, line.get(c, i), wild))
    } else {
        (0..line.len).find(|&i| exact(needle, line.get(c, i), wild))
    }
}

/// In data sorted ascending: the last position holding a value no larger than the needle.
fn find_at_most(c: &EvalCtx, line: &Line, needle: &Value) -> Option<usize> {
    let (mut lo, mut hi) = (0usize, line.len);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let v = line.get(c, mid);
        // Blanks sort after everything, so trailing empty cells are harmless.
        let greater = v.is_empty() || compare(v, needle) == Ordering::Greater;
        if greater {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    if lo == 0 {
        return None;
    }
    let found = line.get(c, lo - 1);
    (type_rank(found) == type_rank(needle)).then_some(lo - 1)
}

/// In data sorted descending: the last position holding a value no smaller than the needle.
fn find_at_least_desc(c: &EvalCtx, line: &Line, needle: &Value) -> Option<usize> {
    let (mut lo, mut hi) = (0usize, line.len);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let v = line.get(c, mid);
        let smaller = v.is_empty() || compare(v, needle) == Ordering::Less;
        if smaller {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    if lo == 0 {
        return None;
    }
    let found = line.get(c, lo - 1);
    (type_rank(found) == type_rank(needle)).then_some(lo - 1)
}

/// Unsorted data: an exact match, or failing that the nearest value below
/// (`direction < 0`) or above (`direction > 0`) the needle.
fn find_nearest(
    c: &EvalCtx,
    line: &Line,
    needle: &Value,
    direction: i32,
    reverse: bool,
) -> Option<usize> {
    let mut best: Option<usize> = None;
    let order: Box<dyn Iterator<Item = usize>> = if reverse {
        Box::new((0..line.len).rev())
    } else {
        Box::new(0..line.len)
    };
    for i in order {
        let v = line.get(c, i);
        if type_rank(v) != type_rank(needle) {
            continue;
        }
        match compare(v, needle) {
            Ordering::Equal => return Some(i),
            ord => {
                let on_side = (direction < 0 && ord == Ordering::Less)
                    || (direction > 0 && ord == Ordering::Greater);
                if !on_side {
                    continue;
                }
                let closer = match best {
                    None => true,
                    Some(b) => {
                        let cur = compare(v, line.get(c, b));
                        (direction < 0 && cur == Ordering::Greater)
                            || (direction > 0 && cur == Ordering::Less)
                    }
                };
                if closer {
                    best = Some(i);
                }
            }
        }
    }
    best
}

/// A reference to one cell of a grid, or its value when the grid is an array.
fn cell_of(c: &EvalCtx, grid: &Grid, r: usize, col: usize) -> Operand {
    match grid.area() {
        Some(a) => Operand::Ref(Area::cell(a.sheet, a.r1 + r as u32, a.c1 + col as u32)),
        None => Operand::Val(grid.get(c, r, col).clone()),
    }
}

/// A rectangular part of a grid, as a reference where possible.
fn block_of(c: &EvalCtx, grid: &Grid, r0: usize, c0: usize, rows: usize, cols: usize) -> Operand {
    match grid {
        Grid::Area(a) => Operand::Ref(Area {
            sheet: a.sheet,
            r1: a.r1 + r0 as u32,
            c1: a.c1 + c0 as u32,
            r2: a.r1 + (r0 + rows) as u32 - 1,
            c2: a.c1 + (c0 + cols) as u32 - 1,
        }),
        Grid::Arr(arr) => {
            if rows == 1 && cols == 1 {
                return Operand::Val(grid.get(c, r0, c0).clone());
            }
            let mut data = Vec::with_capacity(rows * cols);
            for r in r0..r0 + rows {
                for k in c0..c0 + cols {
                    data.push(arr.get(r, k).clone());
                }
            }
            Operand::Val(Value::Array(Arc::new(Array::new(rows, cols, data))))
        }
    }
}

fn vlookup(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let needle = needle_of(c, &a[0])?;
    let grid = Grid::new(&a[1]);
    let index = c.num(&a[2])?.trunc();
    let approximate = c.truth_or(a, 3, true)?;
    if index < 1.0 {
        return Err(ErrorKind::Value);
    }
    if index as usize > grid.cols() {
        return Err(ErrorKind::Ref);
    }
    let line = Line::column(c, &grid, 0);
    let hit = if approximate {
        find_at_most(c, &line, &needle)
    } else {
        let wild = matches!(&needle, Value::Text(s) if has_wildcards(s));
        find_exact(c, &line, &needle, wild, false)
    };
    match hit {
        Some(r) => Ok(cell_of(c, &grid, r, index as usize - 1)),
        None => Err(ErrorKind::NA),
    }
}

fn hlookup(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let needle = needle_of(c, &a[0])?;
    let grid = Grid::new(&a[1]);
    let index = c.num(&a[2])?.trunc();
    let approximate = c.truth_or(a, 3, true)?;
    if index < 1.0 {
        return Err(ErrorKind::Value);
    }
    if index as usize > grid.rows() {
        return Err(ErrorKind::Ref);
    }
    let line = Line::row(c, &grid, 0);
    let hit = if approximate {
        find_at_most(c, &line, &needle)
    } else {
        let wild = matches!(&needle, Value::Text(s) if has_wildcards(s));
        find_exact(c, &line, &needle, wild, false)
    };
    match hit {
        Some(k) => Ok(cell_of(c, &grid, index as usize - 1, k)),
        None => Err(ErrorKind::NA),
    }
}

fn lookup(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let needle = needle_of(c, &a[0])?;
    let grid = Grid::new(&a[1]);
    // A block is searched along its longer side: the first column when it
    // is at least as tall as it is wide, the first row otherwise.
    let vertical = grid.rows() >= grid.cols();
    let line = if vertical {
        Line::column(c, &grid, 0)
    } else {
        Line::row(c, &grid, 0)
    };
    let Some(i) = find_at_most(c, &line, &needle) else {
        return Err(ErrorKind::NA);
    };
    match c.opt(a, 2) {
        Some(result) => {
            let rg = Grid::new(result);
            let along_rows = rg.cols() == 1 || (rg.rows() > 1 && rg.rows() >= rg.cols());
            if along_rows {
                if i >= rg.rows() {
                    return Err(ErrorKind::NA);
                }
                Ok(cell_of(c, &rg, i, 0))
            } else {
                if i >= rg.cols() {
                    return Err(ErrorKind::NA);
                }
                Ok(cell_of(c, &rg, 0, i))
            }
        }
        None => {
            if vertical {
                Ok(cell_of(c, &grid, i, grid.cols() - 1))
            } else {
                Ok(cell_of(c, &grid, grid.rows() - 1, i))
            }
        }
    }
}

fn match_fn(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let needle = needle_of(c, &a[0])?;
    let grid = Grid::new(&a[1]);
    let kind = c.num_or(a, 2, 1.0)?;
    let line = Line::of_vector(c, &grid).ok_or(ErrorKind::NA)?;
    let hit = if kind == 0.0 {
        let wild = matches!(&needle, Value::Text(s) if has_wildcards(s));
        find_exact(c, &line, &needle, wild, false)
    } else if kind > 0.0 {
        find_at_most(c, &line, &needle)
    } else {
        find_at_least_desc(c, &line, &needle)
    };
    match hit {
        Some(i) => num(i as f64 + 1.0),
        None => Err(ErrorKind::NA),
    }
}

/// The search XLOOKUP and XMATCH share.
fn xfind(
    c: &EvalCtx,
    line: &Line,
    needle: &Value,
    match_mode: f64,
    search_mode: f64,
) -> Result<Option<usize>, ErrorKind> {
    let (mm, sm) = (match_mode.trunc() as i64, search_mode.trunc() as i64);
    if !matches!(mm, -1..=2) || !matches!(sm, -2 | -1 | 1 | 2) {
        return Err(ErrorKind::Value);
    }
    let reverse = sm == -1;
    Ok(match (mm, sm) {
        (0, 2) => find_at_most(c, line, needle).filter(|&i| exact(needle, line.get(c, i), false)),
        (0, -2) => {
            find_at_least_desc(c, line, needle).filter(|&i| exact(needle, line.get(c, i), false))
        }
        (0, _) => find_exact(c, line, needle, false, reverse),
        (2, _) => find_exact(c, line, needle, true, reverse),
        (-1, 2) => find_at_most(c, line, needle),
        (1, -2) => find_at_least_desc(c, line, needle),
        (dir, _) => find_nearest(c, line, needle, dir as i32, reverse),
    })
}

fn xmatch(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let needle = needle_of(c, &a[0])?;
    let grid = Grid::new(&a[1]);
    let line = Line::of_vector(c, &grid).ok_or(ErrorKind::Value)?;
    let hit = xfind(
        c,
        &line,
        &needle,
        c.num_or(a, 2, 0.0)?,
        c.num_or(a, 3, 1.0)?,
    )?;
    match hit {
        Some(i) => num(i as f64 + 1.0),
        None => Err(ErrorKind::NA),
    }
}

fn xlookup(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let needle = needle_of(c, &a[0])?;
    let grid = Grid::new(&a[1]);
    let result = Grid::new(&a[2]);
    let line = Line::of_vector(c, &grid).ok_or(ErrorKind::Value)?;
    let vertical = line.vertical;
    let hit = xfind(
        c,
        &line,
        &needle,
        c.num_or(a, 4, 0.0)?,
        c.num_or(a, 5, 1.0)?,
    )?;
    let Some(i) = hit else {
        return match c.opt(a, 3) {
            Some(fallback) => Ok(fallback.clone()),
            None => Err(ErrorKind::NA),
        };
    };
    if vertical {
        if result.rows() != grid.rows() {
            return Err(ErrorKind::Value);
        }
        Ok(block_of(c, &result, i, 0, 1, result.cols()))
    } else {
        if result.cols() != grid.cols() {
            return Err(ErrorKind::Value);
        }
        Ok(block_of(c, &result, 0, i, result.rows(), 1))
    }
}

fn index(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let grid = Grid::new(&a[0]);
    let (rows, cols) = (grid.rows(), grid.cols());
    let mut r = c.num_or(a, 1, 0.0)?.trunc();
    let mut k = c.num_or(a, 2, 0.0)?.trunc();
    if a.len() < 3 && rows == 1 && cols > 1 {
        // A single row indexed with one number: the number picks the column.
        k = r;
        r = 1.0;
    }
    if r < 0.0 || k < 0.0 {
        return Err(ErrorKind::Value);
    }
    let (r, k) = (r as usize, k as usize);
    if r > rows || k > cols {
        return Err(ErrorKind::Ref);
    }
    Ok(match (r, k) {
        (0, 0) => block_of(c, &grid, 0, 0, rows, cols),
        (0, k) => block_of(c, &grid, 0, k - 1, rows, 1),
        (r, 0) => block_of(c, &grid, r - 1, 0, 1, cols),
        (r, k) => cell_of(c, &grid, r - 1, k - 1),
    })
}

fn offset(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let Operand::Ref(base) = &a[0] else {
        return Err(ErrorKind::Value);
    };
    let dr = c.num(&a[1])?.trunc() as i64;
    let dc = c.num(&a[2])?.trunc() as i64;
    let mut h = c.num_or(a, 3, base.rows() as f64)?.trunc() as i64;
    let mut w = c.num_or(a, 4, base.cols() as f64)?.trunc() as i64;
    if h == 0 || w == 0 {
        return Err(ErrorKind::Ref);
    }
    let mut r1 = base.r1 as i64 + dr;
    let mut c1 = base.c1 as i64 + dc;
    // A negative size extends up or to the left of the anchor.
    if h < 0 {
        r1 += h + 1;
        h = -h;
    }
    if w < 0 {
        c1 += w + 1;
        w = -w;
    }
    let (r2, c2) = (r1 + h - 1, c1 + w - 1);
    if r1 < 0 || c1 < 0 || r2 >= MAX_ROWS as i64 || c2 >= MAX_COLS as i64 {
        return Err(ErrorKind::Ref);
    }
    Ok(Operand::Ref(Area {
        sheet: base.sheet,
        r1: r1 as u32,
        c1: c1 as u32,
        r2: r2 as u32,
        c2: c2 as u32,
    }))
}

fn indirect(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    if !c.truth_or(a, 1, true)? {
        // R1C1 notation is not supported.
        return Err(ErrorKind::Ref);
    }
    match c.wb.resolve_reference(&s, c.sheet) {
        Some(area) => Ok(Operand::Ref(area)),
        None => Err(ErrorKind::Ref),
    }
}

fn sequence_of(count: u32, first: u32, vertical: bool) -> FnResult {
    let values: Vec<Value> = (0..count)
        .map(|i| Value::Number((first + i + 1) as f64))
        .collect();
    Ok(Operand::Val(Value::from(if vertical {
        Array::column(values)
    } else {
        Array::row_of(values)
    })))
}

fn row(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    match a.first() {
        None | Some(Operand::Missing) => num(c.row as f64 + 1.0),
        Some(Operand::Ref(area)) => {
            if area.rows() == 1 {
                num(area.r1 as f64 + 1.0)
            } else {
                c.note_array();
                sequence_of(area.rows().min(MAX_ROWS), area.r1, true)
            }
        }
        Some(_) => Err(ErrorKind::Value),
    }
}

fn column(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    match a.first() {
        None | Some(Operand::Missing) => num(c.col as f64 + 1.0),
        Some(Operand::Ref(area)) => {
            if area.cols() == 1 {
                num(area.c1 as f64 + 1.0)
            } else {
                c.note_array();
                sequence_of(area.cols(), area.c1, false)
            }
        }
        Some(_) => Err(ErrorKind::Value),
    }
}

fn rows(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    if let Operand::Val(Value::Error(e)) = &a[0] {
        return Err(*e);
    }
    num(c.dims(&a[0]).0 as f64)
}

fn columns(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    if let Operand::Val(Value::Error(e)) = &a[0] {
        return Err(*e);
    }
    num(c.dims(&a[0]).1 as f64)
}

fn address(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let r = c.num(&a[0])?.trunc();
    let k = c.num(&a[1])?.trunc();
    let abs = c.num_or(a, 2, 1.0)?.trunc() as i64;
    let a1 = c.truth_or(a, 3, true)?;
    if r < 1.0 || k < 1.0 || r > MAX_ROWS as f64 || k > MAX_COLS as f64 || !(1..=4).contains(&abs) {
        return Err(ErrorKind::Value);
    }
    let (abs_row, abs_col) = (abs == 1 || abs == 2, abs == 1 || abs == 3);
    let body = if a1 {
        format!(
            "{}{}{}{}",
            if abs_col { "$" } else { "" },
            col_name(k as u32 - 1),
            if abs_row { "$" } else { "" },
            r as u32
        )
    } else {
        let part = |n: f64, absolute: bool| {
            if absolute {
                format!("{n}")
            } else {
                format!("[{n}]")
            }
        };
        format!("R{}C{}", part(r, abs_row), part(k, abs_col))
    };
    match c.opt(a, 4) {
        Some(op) => {
            let sheet = c.text(op)?;
            text(format!("{}!{}", quote_sheet_name(&sheet), body))
        }
        None => text(body),
    }
}

fn transpose(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    Ok(Operand::Val(Value::from(c.array(&a[0]).transpose())))
}

fn hyperlink(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    val(c.scalar(c.opt(a, 1).unwrap_or(&a[0])))
}

fn formulatext(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let Operand::Ref(area) = &a[0] else {
        return Err(ErrorKind::NA);
    };
    let index = c.wb.index_of(area.sheet).ok_or(ErrorKind::Ref)?;
    match c.wb.formula_text(index, area.r1, area.c1) {
        Some(s) => text(s),
        None => Err(ErrorKind::NA),
    }
}

fn areas(_: &mut EvalCtx, a: &[Operand]) -> FnResult {
    match &a[0] {
        Operand::Ref(_) => num(1.0),
        _ => Err(ErrorKind::Value),
    }
}

fn sheet(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let index = match a.first() {
        None | Some(Operand::Missing) => c.wb.index_of(c.sheet),
        Some(Operand::Ref(area)) => c.wb.index_of(area.sheet),
        Some(other) => {
            let name = c.text(other)?;
            c.wb.sheet_index(&name)
        }
    };
    match index {
        Some(i) => num(i as f64 + 1.0),
        None => Err(ErrorKind::NA),
    }
}

fn sheets(c: &mut EvalCtx, _: &[Operand]) -> FnResult {
    num(c.wb.sheet_count() as f64)
}

pub(crate) static FUNCS: &[FuncSpec] = &[
    func!("VLOOKUP", 3, 4, arg(1), 0, Lookup, vlookup, "VLOOKUP(lookup_value, table, column_index, [approximate])", "Finds a value in the first column of a table and returns the value in the same row of another column."),
    func!("HLOOKUP", 3, 4, arg(1), 0, Lookup, hlookup, "HLOOKUP(lookup_value, table, row_index, [approximate])", "Finds a value in the first row of a table and returns the value in the same column of another row."),
    func!("XLOOKUP", 3, 6, arg(1) | arg(2) | arg(3), XLFN, Lookup, xlookup, "XLOOKUP(lookup_value, lookup_array, return_array, [if_not_found], [match_mode], [search_mode])", "Finds a value in one range and returns the matching item from another."),
    func!("LOOKUP", 2, 3, arg(1) | arg(2), 0, Lookup, lookup, "LOOKUP(lookup_value, lookup_vector, [result_vector])", "Finds a value in a sorted row or column and returns the item at the same position in another."),
    func!("MATCH", 2, 3, arg(1), 0, Lookup, match_fn, "MATCH(lookup_value, lookup_array, [match_type])", "Gives the position of a value in a row or column."),
    func!("XMATCH", 2, 4, arg(1), XLFN, Lookup, xmatch, "XMATCH(lookup_value, lookup_array, [match_mode], [search_mode])", "Gives the position of a value in a row or column, with exact matching by default."),
    func!("INDEX", 2, 3, arg(0), 0, Lookup, index, "INDEX(array, row, [column])", "Gives the item at a row and column of a range."),
    func!("OFFSET", 3, 5, arg(0), VOLATILE, Lookup, offset, "OFFSET(reference, rows, cols, [height], [width])", "Gives a range that is a number of rows and columns away from a starting point."),
    func!("INDIRECT", 1, 2, NONE, VOLATILE, Lookup, indirect, "INDIRECT(ref_text, [a1])", "Turns text such as \"B2\" into a reference."),
    func!("ROW", 0, 1, ALL, 0, Lookup, row, "ROW([reference])", "Gives the row number of a reference, or of the cell holding the formula."),
    func!("COLUMN", 0, 1, ALL, 0, Lookup, column, "COLUMN([reference])", "Gives the column number of a reference, or of the cell holding the formula."),
    func!("ROWS", 1, 1, ALL, 0, Lookup, rows, "ROWS(array)", "Counts the rows in a range or array."),
    func!("COLUMNS", 1, 1, ALL, 0, Lookup, columns, "COLUMNS(array)", "Counts the columns in a range or array."),
    func!("ADDRESS", 2, 5, NONE, 0, Lookup, address, "ADDRESS(row, column, [abs_type], [a1], [sheet])", "Writes a cell address as text from a row and column number."),
    func!("TRANSPOSE", 1, 1, ALL, 0, Lookup, transpose, "TRANSPOSE(array)", "Swaps the rows and columns of an array."),
    func!("HYPERLINK", 1, 2, NONE, 0, Lookup, hyperlink, "HYPERLINK(link, [label])", "Shows a label for a link."),
    func!("FORMULATEXT", 1, 1, ALL, XLFN, Lookup, formulatext, "FORMULATEXT(reference)", "Gives the formula in a cell as text."),
    func!("AREAS", 1, 1, ALL, 0, Lookup, areas, "AREAS(reference)", "Counts the areas in a reference."),
    func!("SHEET", 0, 1, ALL, XLFN, Information, sheet, "SHEET([value])", "Gives the position of a sheet in the workbook."),
    func!("SHEETS", 0, 1, ALL, XLFN, Information, sheets, "SHEETS([reference])", "Counts the sheets in the workbook."),
];
