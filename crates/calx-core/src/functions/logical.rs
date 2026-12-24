//! Logic: IF and its relatives. Most of these are lazy, so that only the
//! branch that is needed gets evaluated.

use std::cmp::Ordering;
use std::sync::Arc;

use super::{boolean, func, lazy_func, EvalCtx, FnResult, FuncSpec, Operand, ALL, NONE, VAR, XLFN};
use crate::ast::Expr;
use crate::eval::{compare, to_bool};
use crate::value::{Array, ErrorKind, Value};

/// Element `(r, c)` of a value under broadcasting rules.
fn pick(v: &Value, r: usize, c: usize) -> Value {
    match v {
        Value::Array(a) => {
            let rr = if a.rows() == 1 { 0 } else { r };
            let cc = if a.cols() == 1 { 0 } else { c };
            if rr < a.rows() && cc < a.cols() {
                a.get(rr, cc).clone()
            } else {
                Value::Error(ErrorKind::NA)
            }
        }
        other => other.clone(),
    }
}

fn shape(v: &Value) -> (usize, usize) {
    match v {
        Value::Array(a) => (a.rows(), a.cols()),
        _ => (1, 1),
    }
}

/// Evaluates a branch; an omitted branch counts as zero.
fn branch(c: &mut EvalCtx, e: &Expr) -> Operand {
    match c.eval(e) {
        Operand::Missing => Operand::Val(Value::Number(0.0)),
        other => other,
    }
}

fn if_(c: &mut EvalCtx, a: &[Expr]) -> FnResult {
    let cond = c.eval_value(&a[0]);
    match cond {
        Value::Array(conds) => {
            // An array condition picks element by element.
            c.note_array();
            let yes = a.get(1).map(|e| {
                let op = branch(c, e);
                c.to_value(op)
            });
            let no = a.get(2).map(|e| {
                let op = branch(c, e);
                c.to_value(op)
            });
            let yes = yes.unwrap_or(Value::Bool(true));
            let no = no.unwrap_or(Value::Bool(false));
            let mut rows = conds.rows();
            let mut cols = conds.cols();
            for v in [&yes, &no] {
                let (r, k) = shape(v);
                rows = rows.max(r);
                cols = cols.max(k);
            }
            let cond_value = Value::Array(conds);
            let mut data = Vec::with_capacity(rows * cols);
            for r in 0..rows {
                for k in 0..cols {
                    let v = match to_bool(&pick(&cond_value, r, k)) {
                        Ok(true) => pick(&yes, r, k),
                        Ok(false) => pick(&no, r, k),
                        Err(e) => Value::Error(e),
                    };
                    data.push(v);
                }
            }
            Ok(Operand::Val(Value::Array(Arc::new(Array::new(
                rows, cols, data,
            )))))
        }
        v => {
            if to_bool(&v)? {
                Ok(branch(c, &a[1]))
            } else {
                match a.get(2) {
                    Some(e) => Ok(branch(c, e)),
                    None => boolean(false),
                }
            }
        }
    }
}

fn ifs(c: &mut EvalCtx, a: &[Expr]) -> FnResult {
    if a.len() % 2 != 0 {
        return Err(ErrorKind::NA);
    }
    for pair in a.chunks(2) {
        let cond = c.eval_value(&pair[0]);
        if to_bool(cond.scalar())? {
            return Ok(branch(c, &pair[1]));
        }
    }
    Err(ErrorKind::NA)
}

/// Shared by IFERROR and IFNA: replaces values that `is_hit` flags.
fn if_error_like(c: &mut EvalCtx, a: &[Expr], is_hit: fn(&Value) -> bool) -> FnResult {
    let first = c.eval(&a[0]);
    // Keep references as references when nothing needs replacing.
    if let Operand::Ref(area) = &first {
        if area.is_single() {
            let v = c.get(area.sheet, area.r1, area.c1);
            if !is_hit(v) {
                return Ok(first);
            }
            return Ok(branch(c, &a[1]));
        }
    }
    let v = c.to_value(first);
    match v {
        Value::Array(arr) => {
            c.note_array();
            if !arr.values().iter().any(is_hit) {
                return Ok(Operand::Val(Value::Array(arr)));
            }
            let fallback = {
                let op = branch(c, &a[1]);
                c.to_value(op)
            };
            let (fr, fc) = shape(&fallback);
            let rows = arr.rows().max(fr);
            let cols = arr.cols().max(fc);
            let source = Value::Array(arr);
            let mut data = Vec::with_capacity(rows * cols);
            for r in 0..rows {
                for k in 0..cols {
                    let x = pick(&source, r, k);
                    data.push(if is_hit(&x) { pick(&fallback, r, k) } else { x });
                }
            }
            Ok(Operand::Val(Value::Array(Arc::new(Array::new(
                rows, cols, data,
            )))))
        }
        v => {
            if is_hit(&v) {
                Ok(branch(c, &a[1]))
            } else {
                Ok(Operand::Val(v))
            }
        }
    }
}

fn iferror(c: &mut EvalCtx, a: &[Expr]) -> FnResult {
    if_error_like(c, a, |v| v.is_error())
}

fn ifna(c: &mut EvalCtx, a: &[Expr]) -> FnResult {
    if_error_like(c, a, |v| matches!(v, Value::Error(ErrorKind::NA)))
}

fn switch(c: &mut EvalCtx, a: &[Expr]) -> FnResult {
    let subject = c.eval_value(&a[0]);
    let subject = subject.scalar().clone();
    if let Value::Error(e) = subject {
        return Err(e);
    }
    let rest = &a[1..];
    let pairs = rest.len() / 2;
    for i in 0..pairs {
        let candidate = c.eval_value(&rest[i * 2]);
        let candidate = candidate.scalar();
        if let Value::Error(e) = candidate {
            return Err(*e);
        }
        if compare(&subject, candidate) == Ordering::Equal {
            return Ok(branch(c, &rest[i * 2 + 1]));
        }
    }
    if rest.len() % 2 == 1 {
        Ok(branch(c, &rest[rest.len() - 1]))
    } else {
        Err(ErrorKind::NA)
    }
}

fn choose(c: &mut EvalCtx, a: &[Expr]) -> FnResult {
    let index = c.eval_value(&a[0]);
    let n = crate::eval::to_number(index.scalar())?.trunc();
    if n < 1.0 || n as usize > a.len() - 1 {
        return Err(ErrorKind::Value);
    }
    Ok(branch(c, &a[n as usize]))
}

fn let_(c: &mut EvalCtx, a: &[Expr]) -> FnResult {
    if a.len() % 2 == 0 {
        return Err(ErrorKind::Value);
    }
    let mark = c.locals_len();
    let mut result = Err(ErrorKind::Value);
    for (i, pair) in a.chunks(2).enumerate() {
        if pair.len() == 2 {
            let name = match &pair[0] {
                Expr::Name(n) => n.clone(),
                _ => {
                    c.truncate_locals(mark);
                    return Err(ErrorKind::Value);
                }
            };
            // Bind the value itself, not the expression, so it is worked out once.
            let value = c.eval(&pair[1]);
            c.push_local(name, value);
        } else {
            let _ = i;
            result = Ok(c.eval(&pair[0]));
        }
    }
    c.truncate_locals(mark);
    result
}

/// Gathers the truth values AND, OR and XOR work on.
fn truths(c: &EvalCtx, a: &[Operand]) -> Result<Vec<bool>, ErrorKind> {
    fn element(v: &Value, out: &mut Vec<bool>) -> Result<(), ErrorKind> {
        match v {
            Value::Bool(b) => out.push(*b),
            Value::Number(n) => out.push(*n != 0.0),
            Value::Error(e) => return Err(*e),
            _ => {}
        }
        Ok(())
    }
    let mut out = Vec::new();
    for op in a {
        match op {
            Operand::Missing => out.push(false),
            Operand::Val(Value::Array(arr)) => {
                for v in arr.values() {
                    element(v, &mut out)?;
                }
            }
            Operand::Val(Value::Empty) => {}
            // Text typed straight into the call counts only when it spells
            // TRUE or FALSE; any other text is passed over.
            Operand::Val(Value::Text(s)) => {
                if s.eq_ignore_ascii_case("true") {
                    out.push(true);
                } else if s.eq_ignore_ascii_case("false") {
                    out.push(false);
                }
            }
            Operand::Val(v) => out.push(to_bool(v)?),
            Operand::Ref(area) => {
                let mut err = None;
                c.visit_area(area, &mut |_, _, v| {
                    if err.is_none() {
                        if let Err(e) = element(v, &mut out) {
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
    if out.is_empty() {
        return Err(ErrorKind::Value);
    }
    Ok(out)
}

fn and(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    boolean(truths(c, a)?.iter().all(|b| *b))
}

fn or(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    boolean(truths(c, a)?.iter().any(|b| *b))
}

fn xor(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    boolean(truths(c, a)?.iter().filter(|b| **b).count() % 2 == 1)
}

fn not(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    boolean(!c.truth(&a[0])?)
}

fn true_(_: &mut EvalCtx, _: &[Operand]) -> FnResult {
    boolean(true)
}

fn false_(_: &mut EvalCtx, _: &[Operand]) -> FnResult {
    boolean(false)
}

pub(crate) static FUNCS: &[FuncSpec] = &[
    lazy_func!(
        "IF",
        2,
        3,
        0,
        Logical,
        if_,
        "IF(condition, value_if_true, [value_if_false])",
        "Returns one value when a condition holds and another when it does not."
    ),
    lazy_func!(
        "IFS",
        2,
        VAR,
        XLFN,
        Logical,
        ifs,
        "IFS(condition1, value1, [condition2, value2], ...)",
        "Returns the value paired with the first condition that holds."
    ),
    lazy_func!(
        "IFERROR",
        2,
        2,
        0,
        Logical,
        iferror,
        "IFERROR(value, value_if_error)",
        "Returns a fallback when a formula produces an error."
    ),
    lazy_func!(
        "IFNA",
        2,
        2,
        XLFN,
        Logical,
        ifna,
        "IFNA(value, value_if_na)",
        "Returns a fallback when a formula produces #N/A."
    ),
    lazy_func!(
        "SWITCH",
        3,
        VAR,
        XLFN,
        Logical,
        switch,
        "SWITCH(expression, case1, result1, [case2, result2], ..., [default])",
        "Compares an expression with a list of cases and returns the matching result."
    ),
    lazy_func!(
        "CHOOSE",
        2,
        VAR,
        0,
        Lookup,
        choose,
        "CHOOSE(index, value1, [value2], ...)",
        "Picks one of its arguments by position."
    ),
    lazy_func!(
        "LET",
        3,
        VAR,
        XLFN,
        Logical,
        let_,
        "LET(name1, value1, [name2, value2], ..., calculation)",
        "Names intermediate results so a calculation can reuse them."
    ),
    func!(
        "AND",
        1,
        VAR,
        ALL,
        0,
        Logical,
        and,
        "AND(logical1, [logical2], ...)",
        "Is TRUE when every argument is true."
    ),
    func!(
        "OR",
        1,
        VAR,
        ALL,
        0,
        Logical,
        or,
        "OR(logical1, [logical2], ...)",
        "Is TRUE when at least one argument is true."
    ),
    func!(
        "XOR",
        1,
        VAR,
        ALL,
        XLFN,
        Logical,
        xor,
        "XOR(logical1, [logical2], ...)",
        "Is TRUE when an odd number of arguments are true."
    ),
    func!(
        "NOT",
        1,
        1,
        NONE,
        0,
        Logical,
        not,
        "NOT(logical)",
        "Turns TRUE into FALSE and FALSE into TRUE."
    ),
    func!(
        "TRUE",
        0,
        0,
        NONE,
        0,
        Logical,
        true_,
        "TRUE()",
        "The logical value TRUE."
    ),
    func!(
        "FALSE",
        0,
        0,
        NONE,
        0,
        Logical,
        false_,
        "FALSE()",
        "The logical value FALSE."
    ),
];
