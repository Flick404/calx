//! Functions that return whole arrays, which then spill onto the sheet.

use std::cmp::Ordering;
use std::sync::Arc;

use super::{func, EvalCtx, FnResult, FuncSpec, Operand, ALL, VAR, VOLATILE, XLFN, XLWS};
use crate::eval::{compare, sort_order, to_bool};
use crate::value::{Array, ErrorKind, Value};

/// The most cells one of these functions will produce.
const MAX_CELLS: f64 = 2_000_000.0;

fn result(a: Array) -> FnResult {
    if a.is_empty() {
        return Err(ErrorKind::Calc);
    }
    Ok(Operand::Val(Value::Array(Arc::new(a))))
}

fn from_rows(rows: Vec<Vec<Value>>) -> FnResult {
    if rows.is_empty() || rows[0].is_empty() {
        return Err(ErrorKind::Calc);
    }
    result(Array::from_rows(rows))
}

fn rows_of(a: &Array) -> Vec<Vec<Value>> {
    (0..a.rows()).map(|r| a.row(r).to_vec()).collect()
}

fn sequence(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let rows = c.num(&a[0])?.trunc();
    let cols = c.num_or(a, 1, 1.0)?.trunc();
    let start = c.num_or(a, 2, 1.0)?;
    let step = c.num_or(a, 3, 1.0)?;
    if rows < 1.0 || cols < 1.0 {
        return Err(ErrorKind::Calc);
    }
    if rows * cols > MAX_CELLS {
        return Err(ErrorKind::Num);
    }
    let (rows, cols) = (rows as usize, cols as usize);
    let data = (0..rows * cols)
        .map(|i| Value::num(start + step * i as f64))
        .collect();
    result(Array::new(rows, cols, data))
}

fn randarray(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let rows = c.num_or(a, 0, 1.0)?.trunc();
    let cols = c.num_or(a, 1, 1.0)?.trunc();
    let lo = c.num_or(a, 2, 0.0)?;
    let hi = c.num_or(a, 3, 1.0)?;
    let whole = c.truth_or(a, 4, false)?;
    if rows < 1.0 || cols < 1.0 || lo > hi {
        return Err(ErrorKind::Value);
    }
    if rows * cols > MAX_CELLS {
        return Err(ErrorKind::Num);
    }
    let (rows, cols) = (rows as usize, cols as usize);
    let data = (0..rows * cols)
        .map(|_| {
            let r = c.wb.random();
            Value::num(if whole {
                let (l, h) = (lo.ceil(), hi.floor());
                l + (r * (h - l + 1.0)).floor()
            } else {
                lo + r * (hi - lo)
            })
        })
        .collect();
    result(Array::new(rows, cols, data))
}

fn filter(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let arr = c.array(&a[0]);
    let include = c.array(&a[1]);
    let keep: Result<Vec<bool>, ErrorKind> = include.values().iter().map(to_bool).collect();
    let keep = keep?;
    let by_rows = include.cols() == 1 && include.rows() == arr.rows();
    let by_cols = include.rows() == 1 && include.cols() == arr.cols();
    let rows: Vec<Vec<Value>> = if by_rows {
        (0..arr.rows())
            .filter(|r| keep[*r])
            .map(|r| arr.row(r).to_vec())
            .collect()
    } else if by_cols {
        let picked: Vec<usize> = (0..arr.cols()).filter(|k| keep[*k]).collect();
        if picked.is_empty() {
            Vec::new()
        } else {
            (0..arr.rows())
                .map(|r| picked.iter().map(|k| arr.get(r, *k).clone()).collect())
                .collect()
        }
    } else {
        return Err(ErrorKind::Value);
    };
    if rows.is_empty() {
        return match c.opt(a, 2) {
            Some(fallback) => Ok(fallback.clone()),
            None => Err(ErrorKind::Calc),
        };
    }
    from_rows(rows)
}

/// Ordering for SORT: ascending or descending, with blanks last either way.
fn ordered(a: &Value, b: &Value, descending: bool) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        _ => {
            let o = sort_order(a, b);
            if descending {
                o.reverse()
            } else {
                o
            }
        }
    }
}

fn sort(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let arr = c.array(&a[0]);
    let index = c.num_or(a, 1, 1.0)?.trunc();
    let order = c.num_or(a, 2, 1.0)?;
    let by_col = c.truth_or(a, 3, false)?;
    if order != 1.0 && order != -1.0 {
        return Err(ErrorKind::Value);
    }
    let descending = order < 0.0;
    let work = if by_col {
        arr.transpose()
    } else {
        (*arr).clone()
    };
    if index < 1.0 || index as usize > work.cols() {
        return Err(ErrorKind::Value);
    }
    let key = index as usize - 1;
    let mut rows = rows_of(&work);
    rows.sort_by(|x, y| ordered(&x[key], &y[key], descending));
    let sorted = Array::from_rows(rows);
    result(if by_col { sorted.transpose() } else { sorted })
}

fn sortby(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let arr = c.array(&a[0]);
    let mut keys: Vec<(Arc<Array>, bool)> = Vec::new();
    let mut i = 1;
    while i < a.len() {
        let key = c.array(&a[i]);
        let order = c.num_or(a, i + 1, 1.0)?;
        if order != 1.0 && order != -1.0 {
            return Err(ErrorKind::Value);
        }
        keys.push((key, order < 0.0));
        i += 2;
    }
    let by_rows = keys
        .iter()
        .all(|(k, _)| k.cols() == 1 && k.rows() == arr.rows());
    let by_cols = keys
        .iter()
        .all(|(k, _)| k.rows() == 1 && k.cols() == arr.cols());
    if !by_rows && !by_cols {
        return Err(ErrorKind::Value);
    }
    let n = if by_rows { arr.rows() } else { arr.cols() };
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&x, &y| {
        for (k, descending) in &keys {
            let o = ordered(&k.values()[x], &k.values()[y], *descending);
            if o != Ordering::Equal {
                return o;
            }
        }
        Ordering::Equal
    });
    let rows: Vec<Vec<Value>> = if by_rows {
        order.iter().map(|&r| arr.row(r).to_vec()).collect()
    } else {
        (0..arr.rows())
            .map(|r| order.iter().map(|&k| arr.get(r, k).clone()).collect())
            .collect()
    };
    from_rows(rows)
}

fn same_row(x: &[Value], y: &[Value]) -> bool {
    x.len() == y.len()
        && x.iter().zip(y).all(|(p, q)| match (p, q) {
            (Value::Error(e), Value::Error(f)) => e == f,
            (Value::Error(_), _) | (_, Value::Error(_)) => false,
            (Value::Empty, Value::Empty) => true,
            (Value::Empty, _) | (_, Value::Empty) => false,
            _ => {
                std::mem::discriminant(p) == std::mem::discriminant(q)
                    && compare(p, q) == Ordering::Equal
            }
        })
}

fn unique(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let arr = c.array(&a[0]);
    let by_col = c.truth_or(a, 1, false)?;
    let once = c.truth_or(a, 2, false)?;
    let work = if by_col {
        arr.transpose()
    } else {
        (*arr).clone()
    };
    let mut seen: Vec<(Vec<Value>, usize)> = Vec::new();
    for r in 0..work.rows() {
        let row = work.row(r);
        match seen.iter_mut().find(|(s, _)| same_row(s, row)) {
            Some(entry) => entry.1 += 1,
            None => seen.push((row.to_vec(), 1)),
        }
    }
    let rows: Vec<Vec<Value>> = seen
        .into_iter()
        .filter(|(_, n)| !once || *n == 1)
        .map(|(r, _)| r)
        .collect();
    if rows.is_empty() {
        return Err(ErrorKind::Calc);
    }
    let out = Array::from_rows(rows);
    result(if by_col { out.transpose() } else { out })
}

/// The span TAKE keeps (or DROP removes) out of `len` items.
fn take_span(len: usize, n: f64) -> (usize, usize) {
    let k = (n.abs() as usize).min(len);
    if n >= 0.0 {
        (0, k)
    } else {
        (len - k, len)
    }
}

fn take(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let arr = c.array(&a[0]);
    let (r0, r1) = match c.opt(a, 1) {
        Some(op) => {
            let n = c.num(op)?.trunc();
            if n == 0.0 {
                return Err(ErrorKind::Calc);
            }
            take_span(arr.rows(), n)
        }
        None => (0, arr.rows()),
    };
    let (c0, c1) = match c.opt(a, 2) {
        Some(op) => {
            let n = c.num(op)?.trunc();
            if n == 0.0 {
                return Err(ErrorKind::Calc);
            }
            take_span(arr.cols(), n)
        }
        None => (0, arr.cols()),
    };
    from_rows((r0..r1).map(|r| arr.row(r)[c0..c1].to_vec()).collect())
}

fn drop_fn(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let arr = c.array(&a[0]);
    let keep = |len: usize, n: f64| {
        let (d0, d1) = take_span(len, n);
        if n >= 0.0 {
            (d1, len)
        } else {
            (0, d0)
        }
    };
    let (r0, r1) = match c.opt(a, 1) {
        Some(op) => keep(arr.rows(), c.num(op)?.trunc()),
        None => (0, arr.rows()),
    };
    let (c0, c1) = match c.opt(a, 2) {
        Some(op) => keep(arr.cols(), c.num(op)?.trunc()),
        None => (0, arr.cols()),
    };
    if r0 >= r1 || c0 >= c1 {
        return Err(ErrorKind::Calc);
    }
    from_rows((r0..r1).map(|r| arr.row(r)[c0..c1].to_vec()).collect())
}

/// Turns 1-based (or negative, from the end) positions into indices.
fn positions(c: &EvalCtx, a: &[Operand], len: usize) -> Result<Vec<usize>, ErrorKind> {
    let mut out = Vec::new();
    for op in a {
        for v in c.array(op).values() {
            let n = crate::eval::to_number(v)?.trunc();
            let i = if n > 0.0 {
                n as i64 - 1
            } else {
                len as i64 + n as i64
            };
            if n == 0.0 || i < 0 || i as usize >= len {
                return Err(ErrorKind::Value);
            }
            out.push(i as usize);
        }
    }
    Ok(out)
}

fn choosecols(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let arr = c.array(&a[0]);
    let picked = positions(c, &a[1..], arr.cols())?;
    from_rows(
        (0..arr.rows())
            .map(|r| picked.iter().map(|k| arr.get(r, *k).clone()).collect())
            .collect(),
    )
}

fn chooserows(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let arr = c.array(&a[0]);
    let picked = positions(c, &a[1..], arr.rows())?;
    from_rows(picked.iter().map(|r| arr.row(*r).to_vec()).collect())
}

fn vstack(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let mut rows: Vec<Vec<Value>> = Vec::new();
    for op in a {
        rows.extend(rows_of(&c.array(op)));
    }
    from_rows(rows)
}

fn hstack(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let arrays: Vec<Arc<Array>> = a.iter().map(|op| c.array(op)).collect();
    let height = arrays.iter().map(|x| x.rows()).max().unwrap_or(0);
    let mut rows: Vec<Vec<Value>> = vec![Vec::new(); height];
    for arr in &arrays {
        for (r, row) in rows.iter_mut().enumerate() {
            for k in 0..arr.cols() {
                row.push(if r < arr.rows() {
                    arr.get(r, k).clone()
                } else {
                    Value::Error(ErrorKind::NA)
                });
            }
        }
    }
    from_rows(rows)
}

/// The values of an array in reading order (or column by column), with
/// blanks and/or errors left out as `ignore` asks.
fn flattened(c: &EvalCtx, a: &[Operand]) -> Result<Vec<Value>, ErrorKind> {
    let arr = c.array(&a[0]);
    let ignore = c.num_or(a, 1, 0.0)?.trunc() as i64;
    let by_col = c.truth_or(a, 2, false)?;
    if !(0..=3).contains(&ignore) {
        return Err(ErrorKind::Value);
    }
    let source = if by_col {
        arr.transpose()
    } else {
        (*arr).clone()
    };
    Ok(source
        .into_values()
        .into_iter()
        .filter(|v| !((ignore & 1 != 0 && v.is_empty()) || (ignore & 2 != 0 && v.is_error())))
        .collect())
}

fn tocol(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    result(Array::column(flattened(c, a)?))
}

fn torow(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    result(Array::row_of(flattened(c, a)?))
}

fn wrap(c: &EvalCtx, a: &[Operand], by_rows: bool) -> FnResult {
    let arr = c.array(&a[0]);
    if arr.rows() != 1 && arr.cols() != 1 {
        return Err(ErrorKind::Value);
    }
    let n = c.num(&a[1])?.trunc();
    if n < 1.0 {
        return Err(ErrorKind::Num);
    }
    let pad = match c.opt(a, 2) {
        Some(op) => c.scalar(op),
        None => Value::Error(ErrorKind::NA),
    };
    let n = n as usize;
    let mut rows: Vec<Vec<Value>> = arr.values().chunks(n).map(|ch| ch.to_vec()).collect();
    for r in &mut rows {
        r.resize(n, pad.clone());
    }
    let out = Array::from_rows(rows);
    result(if by_rows { out } else { out.transpose() })
}

fn wraprows(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    wrap(c, a, true)
}

fn wrapcols(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    wrap(c, a, false)
}

fn expand(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let arr = c.array(&a[0]);
    let rows = c.num_or(a, 1, arr.rows() as f64)?.trunc();
    let cols = c.num_or(a, 2, arr.cols() as f64)?.trunc();
    let pad = match c.opt(a, 3) {
        Some(op) => c.scalar(op),
        None => Value::Error(ErrorKind::NA),
    };
    if rows < arr.rows() as f64 || cols < arr.cols() as f64 {
        return Err(ErrorKind::Value);
    }
    if rows * cols > MAX_CELLS {
        return Err(ErrorKind::Num);
    }
    let (rows, cols) = (rows as usize, cols as usize);
    let mut out = Array::filled(rows, cols, pad);
    for r in 0..arr.rows() {
        for k in 0..arr.cols() {
            out.set(r, k, arr.get(r, k).clone());
        }
    }
    result(out)
}

fn frequency(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let data = c.numbers(&a[0..1], crate::eval::Agg::Numbers)?;
    let mut bins = c.numbers(&a[1..2], crate::eval::Agg::Numbers)?;
    bins.sort_by(|x, y| x.partial_cmp(y).unwrap_or(Ordering::Equal));
    let mut counts = vec![0usize; bins.len() + 1];
    for x in data {
        let slot = bins.iter().position(|b| x <= *b).unwrap_or(bins.len());
        counts[slot] += 1;
    }
    result(Array::column(
        counts
            .into_iter()
            .map(|n| Value::Number(n as f64))
            .collect(),
    ))
}

pub(crate) static FUNCS: &[FuncSpec] = &[
    func!(
        "SEQUENCE",
        1,
        4,
        ALL,
        XLFN,
        Array,
        sequence,
        "SEQUENCE(rows, [columns], [start], [step])",
        "Makes a grid of numbers that count up from a starting value."
    ),
    func!(
        "RANDARRAY",
        0,
        5,
        ALL,
        XLFN | VOLATILE,
        Array,
        randarray,
        "RANDARRAY([rows], [columns], [min], [max], [whole_number])",
        "Makes a grid of random numbers."
    ),
    func!(
        "FILTER",
        2,
        3,
        ALL,
        XLFN | XLWS,
        Array,
        filter,
        "FILTER(array, include, [if_empty])",
        "Keeps the rows (or columns) of a range that meet a condition."
    ),
    func!(
        "SORT",
        1,
        4,
        ALL,
        XLFN | XLWS,
        Array,
        sort,
        "SORT(array, [sort_index], [sort_order], [by_column])",
        "Sorts the rows of a range by one of its columns."
    ),
    func!(
        "SORTBY",
        2,
        VAR,
        ALL,
        XLFN,
        Array,
        sortby,
        "SORTBY(array, by_array1, [order1], [by_array2, order2], ...)",
        "Sorts a range by the values of other ranges."
    ),
    func!(
        "UNIQUE",
        1,
        3,
        ALL,
        XLFN,
        Array,
        unique,
        "UNIQUE(array, [by_column], [exactly_once])",
        "Lists the distinct rows of a range."
    ),
    func!(
        "TAKE",
        2,
        3,
        ALL,
        XLFN,
        Array,
        take,
        "TAKE(array, rows, [columns])",
        "Keeps rows or columns from the start or the end of an array."
    ),
    func!(
        "DROP",
        2,
        3,
        ALL,
        XLFN,
        Array,
        drop_fn,
        "DROP(array, rows, [columns])",
        "Removes rows or columns from the start or the end of an array."
    ),
    func!(
        "CHOOSECOLS",
        2,
        VAR,
        ALL,
        XLFN,
        Array,
        choosecols,
        "CHOOSECOLS(array, column1, [column2], ...)",
        "Picks columns of an array by position."
    ),
    func!(
        "CHOOSEROWS",
        2,
        VAR,
        ALL,
        XLFN,
        Array,
        chooserows,
        "CHOOSEROWS(array, row1, [row2], ...)",
        "Picks rows of an array by position."
    ),
    func!(
        "VSTACK",
        1,
        VAR,
        ALL,
        XLFN,
        Array,
        vstack,
        "VSTACK(array1, [array2], ...)",
        "Stacks arrays on top of one another."
    ),
    func!(
        "HSTACK",
        1,
        VAR,
        ALL,
        XLFN,
        Array,
        hstack,
        "HSTACK(array1, [array2], ...)",
        "Puts arrays side by side."
    ),
    func!(
        "TOCOL",
        1,
        3,
        ALL,
        XLFN,
        Array,
        tocol,
        "TOCOL(array, [ignore], [scan_by_column])",
        "Lays an array out as a single column."
    ),
    func!(
        "TOROW",
        1,
        3,
        ALL,
        XLFN,
        Array,
        torow,
        "TOROW(array, [ignore], [scan_by_column])",
        "Lays an array out as a single row."
    ),
    func!(
        "WRAPROWS",
        2,
        3,
        ALL,
        XLFN,
        Array,
        wraprows,
        "WRAPROWS(vector, wrap_count, [pad_with])",
        "Wraps a row or column of values into rows of a given length."
    ),
    func!(
        "WRAPCOLS",
        2,
        3,
        ALL,
        XLFN,
        Array,
        wrapcols,
        "WRAPCOLS(vector, wrap_count, [pad_with])",
        "Wraps a row or column of values into columns of a given length."
    ),
    func!(
        "EXPAND",
        2,
        4,
        ALL,
        XLFN,
        Array,
        expand,
        "EXPAND(array, rows, [columns], [pad_with])",
        "Pads an array out to a larger size."
    ),
    func!(
        "FREQUENCY",
        2,
        2,
        ALL,
        0,
        Statistical,
        frequency,
        "FREQUENCY(data, bins)",
        "Counts how many values fall into each of a set of bins."
    ),
];
