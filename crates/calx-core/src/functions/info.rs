//! Questions about a value: what type it is, whether it is an error, and so on.

use super::{boolean, func, num, text, EvalCtx, FnResult, FuncSpec, Operand, ALL, NONE, XLFN};
use crate::addr::cell_name;
use crate::eval::to_number;
use crate::value::{ErrorKind, Value};

fn isblank(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    boolean(matches!(a[0], Operand::Missing) || c.scalar(&a[0]).is_empty())
}

fn isnumber(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    boolean(c.scalar(&a[0]).is_number())
}

fn istext(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    boolean(c.scalar(&a[0]).is_text())
}

fn isnontext(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    boolean(!c.scalar(&a[0]).is_text())
}

fn islogical(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    boolean(matches!(c.scalar(&a[0]), Value::Bool(_)))
}

fn iserror(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    boolean(c.scalar(&a[0]).is_error())
}

fn iserr(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    boolean(matches!(c.scalar(&a[0]), Value::Error(e) if e != ErrorKind::NA))
}

fn isna(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    boolean(matches!(c.scalar(&a[0]), Value::Error(ErrorKind::NA)))
}

fn parity(c: &EvalCtx, op: &Operand) -> Result<bool, ErrorKind> {
    match c.scalar(op) {
        Value::Bool(_) => Err(ErrorKind::Value),
        v => Ok(to_number(&v)?.trunc().abs() % 2.0 == 0.0),
    }
}

fn iseven(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    boolean(parity(c, &a[0])?)
}

fn isodd(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    boolean(!parity(c, &a[0])?)
}

fn isformula(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let Operand::Ref(area) = &a[0] else {
        return Err(ErrorKind::Value);
    };
    let cell =
        c.wb.sheet_by_id(area.sheet)
            .and_then(|s| s.cell(area.r1, area.c1));
    boolean(cell.is_some_and(|cell| cell.formula.is_some()))
}

fn isref(_: &mut EvalCtx, a: &[Operand]) -> FnResult {
    boolean(matches!(a[0], Operand::Ref(_)))
}

fn na(_: &mut EvalCtx, _: &[Operand]) -> FnResult {
    Err(ErrorKind::NA)
}

fn error_type(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    match c.scalar(&a[0]) {
        Value::Error(e) => num(e.type_code() as f64),
        _ => Err(ErrorKind::NA),
    }
}

fn type_fn(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let v = match &a[0] {
        Operand::Ref(area) if !area.is_single() => return num(64.0),
        Operand::Val(Value::Array(arr)) if arr.len() > 1 => return num(64.0),
        other => c.scalar(other),
    };
    num(match v {
        Value::Number(_) | Value::Empty => 1.0,
        Value::Text(_) => 2.0,
        Value::Bool(_) => 4.0,
        Value::Error(_) => 16.0,
        Value::Array(_) => 64.0,
    })
}

fn n(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    match c.scalar(&a[0]) {
        Value::Number(x) => num(x),
        Value::Bool(b) => num(if b { 1.0 } else { 0.0 }),
        Value::Error(e) => Err(e),
        _ => num(0.0),
    }
}

fn cell(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let kind = c.text(&a[0])?.to_ascii_lowercase();
    let (sheet, row, col) = match a.get(1) {
        Some(Operand::Ref(area)) => (area.sheet, area.r1, area.c1),
        None | Some(Operand::Missing) => (c.sheet, c.row, c.col),
        Some(_) => return Err(ErrorKind::Value),
    };
    match kind.as_str() {
        "row" => num(row as f64 + 1.0),
        "col" => num(col as f64 + 1.0),
        "address" => {
            let name = cell_name(row, col);
            let (letters, digits) =
                name.split_at(name.find(|ch: char| ch.is_ascii_digit()).unwrap_or(0));
            text(format!("${letters}${digits}"))
        }
        "contents" => Ok(Operand::Val(c.get(sheet, row, col).clone())),
        "type" => text(match c.get(sheet, row, col) {
            Value::Empty => "b",
            Value::Text(_) => "l",
            _ => "v",
        }),
        _ => Err(ErrorKind::Value),
    }
}

pub(crate) static FUNCS: &[FuncSpec] = &[
    func!(
        "ISBLANK",
        1,
        1,
        NONE,
        0,
        Information,
        isblank,
        "ISBLANK(value)",
        "Checks whether a cell is empty."
    ),
    func!(
        "ISNUMBER",
        1,
        1,
        NONE,
        0,
        Information,
        isnumber,
        "ISNUMBER(value)",
        "Checks whether a value is a number."
    ),
    func!(
        "ISTEXT",
        1,
        1,
        NONE,
        0,
        Information,
        istext,
        "ISTEXT(value)",
        "Checks whether a value is text."
    ),
    func!(
        "ISNONTEXT",
        1,
        1,
        NONE,
        0,
        Information,
        isnontext,
        "ISNONTEXT(value)",
        "Checks whether a value is anything but text."
    ),
    func!(
        "ISLOGICAL",
        1,
        1,
        NONE,
        0,
        Information,
        islogical,
        "ISLOGICAL(value)",
        "Checks whether a value is TRUE or FALSE."
    ),
    func!(
        "ISERROR",
        1,
        1,
        NONE,
        0,
        Information,
        iserror,
        "ISERROR(value)",
        "Checks whether a value is any error."
    ),
    func!(
        "ISERR",
        1,
        1,
        NONE,
        0,
        Information,
        iserr,
        "ISERR(value)",
        "Checks whether a value is an error other than #N/A."
    ),
    func!(
        "ISNA",
        1,
        1,
        NONE,
        0,
        Information,
        isna,
        "ISNA(value)",
        "Checks whether a value is the #N/A error."
    ),
    func!(
        "ISEVEN",
        1,
        1,
        NONE,
        0,
        Information,
        iseven,
        "ISEVEN(number)",
        "Checks whether a number is even."
    ),
    func!(
        "ISODD",
        1,
        1,
        NONE,
        0,
        Information,
        isodd,
        "ISODD(number)",
        "Checks whether a number is odd."
    ),
    func!(
        "ISFORMULA",
        1,
        1,
        ALL,
        XLFN,
        Information,
        isformula,
        "ISFORMULA(reference)",
        "Checks whether a cell holds a formula."
    ),
    func!(
        "ISREF",
        1,
        1,
        ALL,
        0,
        Information,
        isref,
        "ISREF(value)",
        "Checks whether a value is a reference."
    ),
    func!(
        "NA",
        0,
        0,
        NONE,
        0,
        Information,
        na,
        "NA()",
        "Gives the #N/A error, meaning no value is available."
    ),
    func!(
        "ERROR.TYPE",
        1,
        1,
        NONE,
        0,
        Information,
        error_type,
        "ERROR.TYPE(error)",
        "Gives a number that identifies an error value."
    ),
    func!(
        "TYPE",
        1,
        1,
        ALL,
        0,
        Information,
        type_fn,
        "TYPE(value)",
        "Gives a number for the kind of value: 1 number, 2 text, 4 logical, 16 error, 64 array."
    ),
    func!(
        "N",
        1,
        1,
        NONE,
        0,
        Information,
        n,
        "N(value)",
        "Converts a value to a number; text becomes 0."
    ),
    func!(
        "CELL",
        1,
        2,
        ALL,
        0,
        Information,
        cell,
        "CELL(info_type, [reference])",
        "Gives information about a cell, such as its address or row."
    ),
];
