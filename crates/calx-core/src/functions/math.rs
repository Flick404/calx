//! Arithmetic, rounding, trigonometry and the conditional sums.

use std::f64::consts::PI;
use std::sync::Arc;

use super::criteria::CriteriaSet;
use super::grid::Grid;
use super::stat::{mean, variance};
use super::{
    arg, func, num, text, Agg, EvalCtx, FnResult, FuncSpec, Operand, ALL, ARRAY_NATIVE, NONE, VAR,
    VOLATILE, XLFN,
};
use crate::ast::Expr;
use crate::numfmt::round_half_away;
use crate::value::{Array, ErrorKind, Value};

/// A function of one number.
macro_rules! unary {
    ($fname:ident, $x:ident => $body:expr) => {
        fn $fname(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
            let $x = c.num(&a[0])?;
            num($body)
        }
    };
}

pub(crate) use crate::util::snap15;

fn sum(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let mut s = 0.0;
    c.visit_numbers(a, Agg::Numbers, &mut |x| s += x)?;
    num(s)
}

fn product(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let mut p = 1.0;
    let mut n = 0usize;
    c.visit_numbers(a, Agg::Numbers, &mut |x| {
        p *= x;
        n += 1;
    })?;
    num(if n == 0 { 0.0 } else { p })
}

fn sumsq(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let mut s = 0.0;
    c.visit_numbers(a, Agg::Numbers, &mut |x| s += x * x)?;
    num(s)
}

unary!(abs, x => x.abs());
unary!(sign, x => if x > 0.0 { 1.0 } else if x < 0.0 { -1.0 } else { 0.0 });
unary!(int, x => snap15(x).floor());
unary!(sqrt, x => x.sqrt());
unary!(sqrtpi, x => (x * PI).sqrt());
unary!(exp, x => x.exp());
unary!(ln, x => if x <= 0.0 { f64::NAN } else { x.ln() });
unary!(log10, x => if x <= 0.0 { f64::NAN } else { x.log10() });
unary!(sin, x => x.sin());
unary!(cos, x => x.cos());
unary!(tan, x => x.tan());
unary!(asin, x => x.asin());
unary!(acos, x => x.acos());
unary!(atan, x => x.atan());
unary!(sinh, x => x.sinh());
unary!(cosh, x => x.cosh());
unary!(tanh, x => x.tanh());
unary!(asinh, x => x.asinh());
unary!(acosh, x => x.acosh());
unary!(atanh, x => if x.abs() >= 1.0 { f64::NAN } else { x.atanh() });
unary!(sec, x => 1.0 / x.cos());
unary!(sech, x => 1.0 / x.cosh());
unary!(acot, x => PI / 2.0 - x.atan());
unary!(acoth, x => if x.abs() <= 1.0 { f64::NAN } else { 0.5 * ((x + 1.0) / (x - 1.0)).ln() });
unary!(degrees, x => x.to_degrees());
unary!(radians, x => x.to_radians());

/// `1 / f(x)`, with `#DIV/0!` where `f(x)` is zero.
fn reciprocal(c: &mut EvalCtx, a: &[Operand], f: fn(f64) -> f64) -> FnResult {
    let d = f(c.num(&a[0])?);
    if d == 0.0 {
        return Err(ErrorKind::Div0);
    }
    num(1.0 / d)
}

fn cot(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    reciprocal(c, a, f64::tan)
}

fn csc(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    reciprocal(c, a, f64::sin)
}

fn coth(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    reciprocal(c, a, f64::tanh)
}

fn csch(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    reciprocal(c, a, f64::sinh)
}

fn pi(_: &mut EvalCtx, _: &[Operand]) -> FnResult {
    num(PI)
}

fn atan2(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (x, y) = (c.num(&a[0])?, c.num(&a[1])?);
    if x == 0.0 && y == 0.0 {
        return Err(ErrorKind::Div0);
    }
    num(y.atan2(x))
}

fn power(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(crate::eval::power(c.num(&a[0])?, c.num(&a[1])?)?)
}

fn log(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    let base = c.num_or(a, 1, 10.0)?;
    if x <= 0.0 || base <= 0.0 {
        return Err(ErrorKind::Num);
    }
    if base == 1.0 {
        return Err(ErrorKind::Div0);
    }
    num(x.ln() / base.ln())
}

fn digits_arg(c: &EvalCtx, a: &[Operand], i: usize) -> Result<i32, ErrorKind> {
    Ok(c.num_or(a, i, 0.0)?.trunc().clamp(-300.0, 300.0) as i32)
}

fn round(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    num(round_half_away(x, digits_arg(c, a, 1)?))
}

/// Rounds towards (`up = false`) or away from (`up = true`) zero.
pub(crate) fn round_dir(x: f64, digits: i32, up: bool) -> f64 {
    if digits > 15 || x == 0.0 {
        return x;
    }
    let p = 10f64.powi(digits);
    let y = snap15(x.abs() * p);
    let r = if up { y.ceil() } else { y.floor() };
    (r / p).copysign(x)
}

fn roundup(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    num(round_dir(x, digits_arg(c, a, 1)?, true))
}

fn rounddown(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    num(round_dir(x, digits_arg(c, a, 1)?, false))
}

fn mround(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (x, m) = (c.num(&a[0])?, c.num(&a[1])?);
    if m == 0.0 {
        return num(0.0);
    }
    if x * m < 0.0 {
        return Err(ErrorKind::Num);
    }
    num(snap15(snap15(x / m).round() * m))
}

fn ceiling(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    let s = c.num_or(a, 1, 1.0)?;
    if s == 0.0 {
        return num(0.0);
    }
    if x > 0.0 && s < 0.0 {
        return Err(ErrorKind::Num);
    }
    num(snap15(snap15(x / s).ceil() * s))
}

fn floor(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    let s = c.num_or(a, 1, 1.0)?;
    if s == 0.0 {
        return if x == 0.0 {
            num(0.0)
        } else {
            Err(ErrorKind::Div0)
        };
    }
    if x > 0.0 && s < 0.0 {
        return Err(ErrorKind::Num);
    }
    num(snap15(snap15(x / s).floor() * s))
}

fn ceiling_math(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    let s = c.num_or(a, 1, 1.0)?.abs();
    let mode = c.num_or(a, 2, 0.0)?;
    if s == 0.0 {
        return num(0.0);
    }
    let q = snap15(x / s);
    let r = if x < 0.0 && mode != 0.0 {
        q.floor()
    } else {
        q.ceil()
    };
    num(snap15(r * s))
}

fn floor_math(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    let s = c.num_or(a, 1, 1.0)?.abs();
    let mode = c.num_or(a, 2, 0.0)?;
    if s == 0.0 {
        return num(0.0);
    }
    let q = snap15(x / s);
    let r = if x < 0.0 && mode != 0.0 {
        q.ceil()
    } else {
        q.floor()
    };
    num(snap15(r * s))
}

fn ceiling_precise(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    let s = c.num_or(a, 1, 1.0)?.abs();
    if s == 0.0 {
        return num(0.0);
    }
    num(snap15(snap15(x / s).ceil() * s))
}

fn floor_precise(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    let s = c.num_or(a, 1, 1.0)?.abs();
    if s == 0.0 {
        return num(0.0);
    }
    num(snap15(snap15(x / s).floor() * s))
}

fn trunc(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    num(round_dir(x, digits_arg(c, a, 1)?, false))
}

unary!(even, x => {
    let r = (snap15(x.abs()) / 2.0).ceil() * 2.0;
    r.copysign(x)
});

unary!(odd, x => {
    let mut r = snap15(x.abs()).ceil();
    if r % 2.0 == 0.0 {
        r += 1.0;
    }
    if x < 0.0 { -r } else { r }
});

fn mod_(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (n, d) = (c.num(&a[0])?, c.num(&a[1])?);
    if d == 0.0 {
        return Err(ErrorKind::Div0);
    }
    let r = n - d * (n / d).floor();
    // Guard against a result that lands on the divisor through rounding.
    num(if r == d { 0.0 } else { r })
}

fn quotient(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (n, d) = (c.num(&a[0])?, c.num(&a[1])?);
    if d == 0.0 {
        return Err(ErrorKind::Div0);
    }
    num((n / d).trunc())
}

fn rand(c: &mut EvalCtx, _: &[Operand]) -> FnResult {
    num(c.wb.random())
}

fn randbetween(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let lo = c.num(&a[0])?.ceil();
    let hi = c.num(&a[1])?.floor();
    if lo > hi {
        return Err(ErrorKind::Num);
    }
    num(lo + (c.wb.random() * (hi - lo + 1.0)).floor())
}

pub(crate) fn factorial(n: f64) -> Result<f64, ErrorKind> {
    if n < 0.0 || n > 170.0 {
        return Err(ErrorKind::Num);
    }
    let mut r = 1.0;
    let mut k = 2.0;
    while k <= n {
        r *= k;
        k += 1.0;
    }
    Ok(r)
}

fn fact(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(factorial(c.num(&a[0])?.trunc())?)
}

fn factdouble(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let n = c.num(&a[0])?.trunc();
    if n < -1.0 {
        return Err(ErrorKind::Num);
    }
    let mut r = 1.0;
    let mut k = n;
    while k > 1.0 {
        r *= k;
        k -= 2.0;
    }
    num(r)
}

pub(crate) fn combinations(n: f64, k: f64) -> Result<f64, ErrorKind> {
    if n < 0.0 || k < 0.0 || k > n {
        return Err(ErrorKind::Num);
    }
    let k = k.min(n - k);
    let mut r = 1.0;
    let mut i = 1.0;
    while i <= k {
        r = r * (n - k + i) / i;
        i += 1.0;
    }
    Ok(r.round())
}

fn combin(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(combinations(c.num(&a[0])?.trunc(), c.num(&a[1])?.trunc())?)
}

fn combina(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (n, k) = (c.num(&a[0])?.trunc(), c.num(&a[1])?.trunc());
    if n < 0.0 || k < 0.0 {
        return Err(ErrorKind::Num);
    }
    if n == 0.0 && k == 0.0 {
        return num(1.0);
    }
    num(combinations(n + k - 1.0, k)?)
}

fn permut(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (n, k) = (c.num(&a[0])?.trunc(), c.num(&a[1])?.trunc());
    if n < 0.0 || k < 0.0 || k > n {
        return Err(ErrorKind::Num);
    }
    let mut r = 1.0;
    let mut i = 0.0;
    while i < k {
        r *= n - i;
        i += 1.0;
    }
    num(r)
}

fn permutationa(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (n, k) = (c.num(&a[0])?.trunc(), c.num(&a[1])?.trunc());
    if n < 0.0 || k < 0.0 {
        return Err(ErrorKind::Num);
    }
    num(n.powf(k))
}

fn gcd2(mut a: f64, mut b: f64) -> f64 {
    while b != 0.0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

fn gcd(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = c.numbers(a, Agg::Numbers)?;
    let mut g = 0.0;
    for x in xs {
        let x = x.trunc();
        if x < 0.0 {
            return Err(ErrorKind::Num);
        }
        g = gcd2(g, x);
    }
    num(g)
}

fn lcm(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = c.numbers(a, Agg::Numbers)?;
    let mut l = 1.0;
    for x in xs {
        let x = x.trunc();
        if x < 0.0 {
            return Err(ErrorKind::Num);
        }
        if x == 0.0 {
            return num(0.0);
        }
        l = l / gcd2(l, x) * x;
    }
    num(l)
}

fn multinomial(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = c.numbers(a, Agg::Numbers)?;
    let mut total = 0.0;
    let mut r = 1.0;
    for x in xs {
        let x = x.trunc();
        if x < 0.0 {
            return Err(ErrorKind::Num);
        }
        total += x;
        r *= combinations(total, x)?;
    }
    num(r)
}

fn seriessum(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (x, n, m) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    let coefficients = c.numbers(&a[3..4], Agg::Numbers)?;
    let mut s = 0.0;
    for (i, k) in coefficients.iter().enumerate() {
        s += k * x.powf(n + i as f64 * m);
    }
    num(s)
}

/// The arguments as equally shaped grids of numbers, non-numbers counting as zero.
fn numeric_arrays(c: &EvalCtx, a: &[Operand]) -> Result<Vec<Arc<Array>>, ErrorKind> {
    let arrays: Vec<Arc<Array>> = a.iter().map(|op| c.array(op)).collect();
    let shape = (arrays[0].rows(), arrays[0].cols());
    if arrays.iter().any(|x| (x.rows(), x.cols()) != shape) {
        return Err(ErrorKind::Value);
    }
    Ok(arrays)
}

fn sumproduct(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let arrays = numeric_arrays(c, a)?;
    let n = arrays[0].len();
    let mut total = 0.0;
    for i in 0..n {
        let mut p = 1.0;
        for arr in &arrays {
            match &arr.values()[i] {
                Value::Number(x) => p *= x,
                Value::Error(e) => return Err(*e),
                _ => p = 0.0,
            }
        }
        total += p;
    }
    num(total)
}

/// Pairs of numbers from two equally sized arrays, skipping positions
/// where either side is not a number.
pub(crate) fn number_pairs(
    c: &EvalCtx,
    x: &Operand,
    y: &Operand,
) -> Result<Vec<(f64, f64)>, ErrorKind> {
    let (xa, ya) = (c.array(x), c.array(y));
    if xa.len() != ya.len() {
        return Err(ErrorKind::NA);
    }
    let mut out = Vec::with_capacity(xa.len());
    for (p, q) in xa.values().iter().zip(ya.values()) {
        match (p, q) {
            (Value::Error(e), _) | (_, Value::Error(e)) => return Err(*e),
            (Value::Number(p), Value::Number(q)) => out.push((*p, *q)),
            _ => {}
        }
    }
    Ok(out)
}

fn sumx2my2(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(number_pairs(c, &a[0], &a[1])?
        .iter()
        .map(|(x, y)| x * x - y * y)
        .sum())
}

fn sumx2py2(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(number_pairs(c, &a[0], &a[1])?
        .iter()
        .map(|(x, y)| x * x + y * y)
        .sum())
}

fn sumxmy2(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(number_pairs(c, &a[0], &a[1])?
        .iter()
        .map(|(x, y)| (x - y) * (x - y))
        .sum())
}

fn sumif(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let set = CriteriaSet::new(c, &a[0..2])?;
    let target = Grid::new(c.opt(a, 2).unwrap_or(&a[0]));
    let mut total = 0.0;
    let mut err = None;
    set.for_each_match(c, &mut |r, col| match target.get(c, r, col) {
        Value::Number(x) => total += x,
        Value::Error(e) if err.is_none() => err = Some(*e),
        _ => {}
    });
    match err {
        Some(e) => Err(e),
        None => num(total),
    }
}

fn sumifs(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let set = CriteriaSet::new(c, &a[1..])?;
    let target = Grid::new(&a[0]);
    let mut total = 0.0;
    let mut err = None;
    set.for_each_match(c, &mut |r, col| match target.get(c, r, col) {
        Value::Number(x) => total += x,
        Value::Error(e) if err.is_none() => err = Some(*e),
        _ => {}
    });
    match err {
        Some(e) => Err(e),
        None => num(total),
    }
}

fn subtotal(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let code = c.num(&a[0])?.trunc() as i64;
    let code = if (101..=111).contains(&code) {
        code - 100
    } else {
        code
    };
    if !(1..=11).contains(&code) {
        return Err(ErrorKind::Value);
    }
    // Gather the values, leaving out cells that are themselves subtotals.
    let mut numbers: Vec<f64> = Vec::new();
    let mut filled = 0usize;
    let mut err = None;
    for op in &a[1..] {
        match op {
            Operand::Ref(area) => {
                let sheet = c.wb.sheet_by_id(area.sheet);
                c.visit_area(area, &mut |r, col, v| {
                    let nested = sheet
                        .and_then(|s| s.cell(area.r1 + r, area.c1 + col))
                        .and_then(|cell| cell.formula.as_ref())
                        .is_some_and(
                            |f| matches!(&f.expr, Expr::Func(spec, _) if spec.name == "SUBTOTAL"),
                        );
                    if nested {
                        return;
                    }
                    filled += 1;
                    match v {
                        Value::Number(x) => numbers.push(*x),
                        Value::Error(e) if err.is_none() => err = Some(*e),
                        _ => {}
                    }
                });
            }
            other => {
                let v = c.scalar(other);
                if !v.is_empty() {
                    filled += 1;
                }
                if let Value::Number(x) = v {
                    numbers.push(x);
                }
            }
        }
    }
    if code == 3 {
        return num(filled as f64);
    }
    if let Some(e) = err {
        return Err(e);
    }
    match code {
        1 => num(mean(&numbers)?),
        2 => num(numbers.len() as f64),
        4 => num(numbers
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max)
            .max(if numbers.is_empty() {
                0.0
            } else {
                f64::NEG_INFINITY
            })),
        5 => {
            num(numbers
                .iter()
                .copied()
                .fold(f64::INFINITY, f64::min)
                .min(if numbers.is_empty() {
                    0.0
                } else {
                    f64::INFINITY
                }))
        }
        6 => num(if numbers.is_empty() {
            0.0
        } else {
            numbers.iter().product()
        }),
        7 => num(variance(&numbers, true)?.sqrt()),
        8 => num(variance(&numbers, false)?.sqrt()),
        9 => num(numbers.iter().sum()),
        10 => num(variance(&numbers, true)?),
        _ => num(variance(&numbers, false)?),
    }
}

const ROMAN: [(u32, &str); 13] = [
    (1000, "M"),
    (900, "CM"),
    (500, "D"),
    (400, "CD"),
    (100, "C"),
    (90, "XC"),
    (50, "L"),
    (40, "XL"),
    (10, "X"),
    (9, "IX"),
    (5, "V"),
    (4, "IV"),
    (1, "I"),
];

fn roman(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let n = c.num(&a[0])?.trunc();
    if !(0.0..=3999.0).contains(&n) {
        return Err(ErrorKind::Value);
    }
    let mut n = n as u32;
    let mut out = String::new();
    for (v, s) in ROMAN {
        while n >= v {
            out.push_str(s);
            n -= v;
        }
    }
    text(out)
}

fn arabic(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    let s = s.trim().to_ascii_uppercase();
    let (negative, body) = match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.as_str()),
    };
    let value = |ch: char| match ch {
        'I' => Some(1.0),
        'V' => Some(5.0),
        'X' => Some(10.0),
        'L' => Some(50.0),
        'C' => Some(100.0),
        'D' => Some(500.0),
        'M' => Some(1000.0),
        _ => None,
    };
    let digits: Option<Vec<f64>> = body.chars().map(value).collect();
    let digits = digits.ok_or(ErrorKind::Value)?;
    let mut total = 0.0;
    for (i, d) in digits.iter().enumerate() {
        if digits.get(i + 1).is_some_and(|next| next > d) {
            total -= d;
        } else {
            total += d;
        }
    }
    num(if negative { -total } else { total })
}

fn base(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let n = c.num(&a[0])?.trunc();
    let radix = c.num(&a[1])?.trunc();
    let min_len = c.num_or(a, 2, 0.0)?.trunc();
    if !(0.0..9_007_199_254_740_992.0).contains(&n)
        || !(2.0..=36.0).contains(&radix)
        || !(0.0..=255.0).contains(&min_len)
    {
        return Err(ErrorKind::Num);
    }
    let (mut n, radix) = (n as u64, radix as u64);
    let mut digits = Vec::new();
    loop {
        let d = (n % radix) as u32;
        digits.push(
            std::char::from_digit(d, 36)
                .unwrap_or('0')
                .to_ascii_uppercase(),
        );
        n /= radix;
        if n == 0 {
            break;
        }
    }
    while digits.len() < min_len as usize {
        digits.push('0');
    }
    text(digits.iter().rev().collect::<String>())
}

fn decimal(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let s = c.text(&a[0])?;
    let radix = c.num(&a[1])?.trunc();
    if !(2.0..=36.0).contains(&radix) {
        return Err(ErrorKind::Num);
    }
    let mut total = 0.0;
    for ch in s.trim().chars() {
        let d = ch.to_digit(radix as u32).ok_or(ErrorKind::Num)?;
        total = total * radix + d as f64;
    }
    num(total)
}

/// Reads an argument as a matrix of numbers.
fn matrix(c: &EvalCtx, op: &Operand) -> Result<(usize, usize, Vec<f64>), ErrorKind> {
    let arr = c.array(op);
    let mut data = Vec::with_capacity(arr.len());
    for v in arr.values() {
        match v {
            Value::Number(x) => data.push(*x),
            Value::Error(e) => return Err(*e),
            _ => return Err(ErrorKind::Value),
        }
    }
    Ok((arr.rows(), arr.cols(), data))
}

fn matrix_result(rows: usize, cols: usize, data: Vec<f64>) -> FnResult {
    let values = data.into_iter().map(Value::num).collect();
    Ok(Operand::Val(Value::Array(Arc::new(Array::new(
        rows, cols, values,
    )))))
}

fn mmult(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (r1, c1, x) = matrix(c, &a[0])?;
    let (r2, c2, y) = matrix(c, &a[1])?;
    if c1 != r2 {
        return Err(ErrorKind::Value);
    }
    let mut out = vec![0.0; r1 * c2];
    for i in 0..r1 {
        for j in 0..c2 {
            let mut s = 0.0;
            for k in 0..c1 {
                s += x[i * c1 + k] * y[k * c2 + j];
            }
            out[i * c2 + j] = s;
        }
    }
    matrix_result(r1, c2, out)
}

/// LU decomposition with partial pivoting. Returns the determinant and,
/// when asked, the inverse.
fn decompose(n: usize, mut m: Vec<f64>, want_inverse: bool) -> (f64, Option<Vec<f64>>) {
    let mut inv: Vec<f64> = vec![0.0; n * n];
    for i in 0..n {
        inv[i * n + i] = 1.0;
    }
    let mut det = 1.0;
    for col in 0..n {
        let mut pivot = col;
        for r in col + 1..n {
            if m[r * n + col].abs() > m[pivot * n + col].abs() {
                pivot = r;
            }
        }
        if m[pivot * n + col].abs() < 1e-300 {
            return (0.0, None);
        }
        if pivot != col {
            for k in 0..n {
                m.swap(pivot * n + k, col * n + k);
                inv.swap(pivot * n + k, col * n + k);
            }
            det = -det;
        }
        let p = m[col * n + col];
        det *= p;
        for k in 0..n {
            m[col * n + k] /= p;
            inv[col * n + k] /= p;
        }
        for r in 0..n {
            if r == col {
                continue;
            }
            let f = m[r * n + col];
            if f == 0.0 {
                continue;
            }
            for k in 0..n {
                m[r * n + k] -= f * m[col * n + k];
                inv[r * n + k] -= f * inv[col * n + k];
            }
        }
    }
    (det, if want_inverse { Some(inv) } else { None })
}

fn mdeterm(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (r, k, m) = matrix(c, &a[0])?;
    if r != k {
        return Err(ErrorKind::Value);
    }
    num(decompose(r, m, false).0)
}

fn minverse(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (r, k, m) = matrix(c, &a[0])?;
    if r != k {
        return Err(ErrorKind::Value);
    }
    match decompose(r, m, true) {
        (_, Some(inv)) => matrix_result(r, r, inv),
        _ => Err(ErrorKind::Num),
    }
}

fn munit(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let n = c.num(&a[0])?.trunc();
    if !(1.0..=2000.0).contains(&n) {
        return Err(ErrorKind::Value);
    }
    let n = n as usize;
    let mut out = vec![0.0; n * n];
    for i in 0..n {
        out[i * n + i] = 1.0;
    }
    matrix_result(n, n, out)
}

pub(crate) static FUNCS: &[FuncSpec] = &[
    func!(
        "SUM",
        1,
        VAR,
        ALL,
        0,
        Math,
        sum,
        "SUM(number1, [number2], ...)",
        "Adds numbers together."
    ),
    func!(
        "PRODUCT",
        1,
        VAR,
        ALL,
        0,
        Math,
        product,
        "PRODUCT(number1, [number2], ...)",
        "Multiplies numbers together."
    ),
    func!(
        "SUMSQ",
        1,
        VAR,
        ALL,
        0,
        Math,
        sumsq,
        "SUMSQ(number1, [number2], ...)",
        "Adds the squares of numbers."
    ),
    func!(
        "SUMPRODUCT",
        1,
        VAR,
        ALL,
        ARRAY_NATIVE,
        Math,
        sumproduct,
        "SUMPRODUCT(array1, [array2], ...)",
        "Multiplies matching items of arrays and adds up the results."
    ),
    func!(
        "SUMIF",
        2,
        3,
        arg(0) | arg(2),
        0,
        Math,
        sumif,
        "SUMIF(range, criteria, [sum_range])",
        "Adds the cells that meet a condition."
    ),
    func!(
        "SUMIFS",
        3,
        VAR,
        0xAAAA_AAAB,
        0,
        Math,
        sumifs,
        "SUMIFS(sum_range, range1, criteria1, [range2, criteria2], ...)",
        "Adds the cells that meet every one of several conditions."
    ),
    func!(
        "SUMX2MY2",
        2,
        2,
        ALL,
        0,
        Math,
        sumx2my2,
        "SUMX2MY2(array_x, array_y)",
        "Adds the differences of the squares of matching items."
    ),
    func!(
        "SUMX2PY2",
        2,
        2,
        ALL,
        0,
        Math,
        sumx2py2,
        "SUMX2PY2(array_x, array_y)",
        "Adds the sums of the squares of matching items."
    ),
    func!(
        "SUMXMY2",
        2,
        2,
        ALL,
        0,
        Math,
        sumxmy2,
        "SUMXMY2(array_x, array_y)",
        "Adds the squares of the differences of matching items."
    ),
    func!(
        "SUBTOTAL",
        2,
        VAR,
        !1,
        0,
        Math,
        subtotal,
        "SUBTOTAL(function_code, range1, [range2], ...)",
        "Aggregates a list (9 sums, 1 averages, 2 counts…), skipping other subtotals."
    ),
    func!(
        "SERIESSUM",
        4,
        4,
        arg(3),
        0,
        Math,
        seriessum,
        "SERIESSUM(x, n, m, coefficients)",
        "Adds up a power series."
    ),
    func!(
        "ABS",
        1,
        1,
        NONE,
        0,
        Math,
        abs,
        "ABS(number)",
        "Gives a number without its sign."
    ),
    func!(
        "SIGN",
        1,
        1,
        NONE,
        0,
        Math,
        sign,
        "SIGN(number)",
        "Gives 1, 0 or -1 for a positive, zero or negative number."
    ),
    func!(
        "INT",
        1,
        1,
        NONE,
        0,
        Math,
        int,
        "INT(number)",
        "Rounds a number down to the nearest whole number."
    ),
    func!(
        "TRUNC",
        1,
        2,
        NONE,
        0,
        Math,
        trunc,
        "TRUNC(number, [digits])",
        "Cuts a number off at a number of decimal places."
    ),
    func!(
        "ROUND",
        2,
        2,
        NONE,
        0,
        Math,
        round,
        "ROUND(number, digits)",
        "Rounds a number to a number of decimal places."
    ),
    func!(
        "ROUNDUP",
        2,
        2,
        NONE,
        0,
        Math,
        roundup,
        "ROUNDUP(number, digits)",
        "Rounds a number away from zero."
    ),
    func!(
        "ROUNDDOWN",
        2,
        2,
        NONE,
        0,
        Math,
        rounddown,
        "ROUNDDOWN(number, digits)",
        "Rounds a number towards zero."
    ),
    func!(
        "MROUND",
        2,
        2,
        NONE,
        0,
        Math,
        mround,
        "MROUND(number, multiple)",
        "Rounds a number to the nearest multiple."
    ),
    func!(
        "CEILING",
        1,
        2,
        NONE,
        0,
        Math,
        ceiling,
        "CEILING(number, [significance])",
        "Rounds a number up to the nearest multiple."
    ),
    func!(
        "FLOOR",
        1,
        2,
        NONE,
        0,
        Math,
        floor,
        "FLOOR(number, [significance])",
        "Rounds a number down to the nearest multiple."
    ),
    func!(
        "CEILING.MATH",
        1,
        3,
        NONE,
        XLFN,
        Math,
        ceiling_math,
        "CEILING.MATH(number, [significance], [mode])",
        "Rounds a number up to the nearest multiple, with control over negative numbers."
    ),
    func!(
        "FLOOR.MATH",
        1,
        3,
        NONE,
        XLFN,
        Math,
        floor_math,
        "FLOOR.MATH(number, [significance], [mode])",
        "Rounds a number down to the nearest multiple, with control over negative numbers."
    ),
    func!(
        "CEILING.PRECISE",
        1,
        2,
        NONE,
        XLFN,
        Math,
        ceiling_precise,
        "CEILING.PRECISE(number, [significance])",
        "Rounds a number up to the nearest multiple, whatever its sign."
    ),
    func!(
        "ISO.CEILING",
        1,
        2,
        NONE,
        0,
        Math,
        ceiling_precise,
        "ISO.CEILING(number, [significance])",
        "Rounds a number up to the nearest multiple, whatever its sign."
    ),
    func!(
        "FLOOR.PRECISE",
        1,
        2,
        NONE,
        XLFN,
        Math,
        floor_precise,
        "FLOOR.PRECISE(number, [significance])",
        "Rounds a number down to the nearest multiple, whatever its sign."
    ),
    func!(
        "EVEN",
        1,
        1,
        NONE,
        0,
        Math,
        even,
        "EVEN(number)",
        "Rounds a number away from zero to the nearest even whole number."
    ),
    func!(
        "ODD",
        1,
        1,
        NONE,
        0,
        Math,
        odd,
        "ODD(number)",
        "Rounds a number away from zero to the nearest odd whole number."
    ),
    func!(
        "MOD",
        2,
        2,
        NONE,
        0,
        Math,
        mod_,
        "MOD(number, divisor)",
        "Gives the remainder of a division."
    ),
    func!(
        "QUOTIENT",
        2,
        2,
        NONE,
        0,
        Math,
        quotient,
        "QUOTIENT(numerator, denominator)",
        "Gives the whole-number part of a division."
    ),
    func!(
        "POWER",
        2,
        2,
        NONE,
        0,
        Math,
        power,
        "POWER(number, power)",
        "Raises a number to a power."
    ),
    func!(
        "SQRT",
        1,
        1,
        NONE,
        0,
        Math,
        sqrt,
        "SQRT(number)",
        "Gives the square root of a number."
    ),
    func!(
        "SQRTPI",
        1,
        1,
        NONE,
        0,
        Math,
        sqrtpi,
        "SQRTPI(number)",
        "Gives the square root of a number times pi."
    ),
    func!(
        "EXP",
        1,
        1,
        NONE,
        0,
        Math,
        exp,
        "EXP(number)",
        "Raises e to a power."
    ),
    func!(
        "LN",
        1,
        1,
        NONE,
        0,
        Math,
        ln,
        "LN(number)",
        "Gives the natural logarithm of a number."
    ),
    func!(
        "LOG",
        1,
        2,
        NONE,
        0,
        Math,
        log,
        "LOG(number, [base])",
        "Gives the logarithm of a number to a base (10 unless stated)."
    ),
    func!(
        "LOG10",
        1,
        1,
        NONE,
        0,
        Math,
        log10,
        "LOG10(number)",
        "Gives the base-10 logarithm of a number."
    ),
    func!("PI", 0, 0, NONE, 0, Math, pi, "PI()", "The number pi."),
    func!(
        "RAND",
        0,
        0,
        NONE,
        VOLATILE,
        Math,
        rand,
        "RAND()",
        "Gives a random number from 0 up to 1."
    ),
    func!(
        "RANDBETWEEN",
        2,
        2,
        NONE,
        VOLATILE,
        Math,
        randbetween,
        "RANDBETWEEN(bottom, top)",
        "Gives a random whole number between two bounds."
    ),
    func!(
        "SIN",
        1,
        1,
        NONE,
        0,
        Math,
        sin,
        "SIN(angle)",
        "Gives the sine of an angle in radians."
    ),
    func!(
        "COS",
        1,
        1,
        NONE,
        0,
        Math,
        cos,
        "COS(angle)",
        "Gives the cosine of an angle in radians."
    ),
    func!(
        "TAN",
        1,
        1,
        NONE,
        0,
        Math,
        tan,
        "TAN(angle)",
        "Gives the tangent of an angle in radians."
    ),
    func!(
        "ASIN",
        1,
        1,
        NONE,
        0,
        Math,
        asin,
        "ASIN(number)",
        "Gives the angle whose sine is a number."
    ),
    func!(
        "ACOS",
        1,
        1,
        NONE,
        0,
        Math,
        acos,
        "ACOS(number)",
        "Gives the angle whose cosine is a number."
    ),
    func!(
        "ATAN",
        1,
        1,
        NONE,
        0,
        Math,
        atan,
        "ATAN(number)",
        "Gives the angle whose tangent is a number."
    ),
    func!(
        "ATAN2",
        2,
        2,
        NONE,
        0,
        Math,
        atan2,
        "ATAN2(x, y)",
        "Gives the angle from the x-axis to the point (x, y)."
    ),
    func!(
        "SINH",
        1,
        1,
        NONE,
        0,
        Math,
        sinh,
        "SINH(number)",
        "Gives the hyperbolic sine of a number."
    ),
    func!(
        "COSH",
        1,
        1,
        NONE,
        0,
        Math,
        cosh,
        "COSH(number)",
        "Gives the hyperbolic cosine of a number."
    ),
    func!(
        "TANH",
        1,
        1,
        NONE,
        0,
        Math,
        tanh,
        "TANH(number)",
        "Gives the hyperbolic tangent of a number."
    ),
    func!(
        "ASINH",
        1,
        1,
        NONE,
        0,
        Math,
        asinh,
        "ASINH(number)",
        "Gives the inverse hyperbolic sine of a number."
    ),
    func!(
        "ACOSH",
        1,
        1,
        NONE,
        0,
        Math,
        acosh,
        "ACOSH(number)",
        "Gives the inverse hyperbolic cosine of a number."
    ),
    func!(
        "ATANH",
        1,
        1,
        NONE,
        0,
        Math,
        atanh,
        "ATANH(number)",
        "Gives the inverse hyperbolic tangent of a number."
    ),
    func!(
        "SEC",
        1,
        1,
        NONE,
        XLFN,
        Math,
        sec,
        "SEC(angle)",
        "Gives the secant of an angle in radians."
    ),
    func!(
        "CSC",
        1,
        1,
        NONE,
        XLFN,
        Math,
        csc,
        "CSC(angle)",
        "Gives the cosecant of an angle in radians."
    ),
    func!(
        "COT",
        1,
        1,
        NONE,
        XLFN,
        Math,
        cot,
        "COT(angle)",
        "Gives the cotangent of an angle in radians."
    ),
    func!(
        "SECH",
        1,
        1,
        NONE,
        XLFN,
        Math,
        sech,
        "SECH(number)",
        "Gives the hyperbolic secant of a number."
    ),
    func!(
        "CSCH",
        1,
        1,
        NONE,
        XLFN,
        Math,
        csch,
        "CSCH(number)",
        "Gives the hyperbolic cosecant of a number."
    ),
    func!(
        "COTH",
        1,
        1,
        NONE,
        XLFN,
        Math,
        coth,
        "COTH(number)",
        "Gives the hyperbolic cotangent of a number."
    ),
    func!(
        "ACOT",
        1,
        1,
        NONE,
        XLFN,
        Math,
        acot,
        "ACOT(number)",
        "Gives the angle whose cotangent is a number."
    ),
    func!(
        "ACOTH",
        1,
        1,
        NONE,
        XLFN,
        Math,
        acoth,
        "ACOTH(number)",
        "Gives the inverse hyperbolic cotangent of a number."
    ),
    func!(
        "DEGREES",
        1,
        1,
        NONE,
        0,
        Math,
        degrees,
        "DEGREES(radians)",
        "Converts radians to degrees."
    ),
    func!(
        "RADIANS",
        1,
        1,
        NONE,
        0,
        Math,
        radians,
        "RADIANS(degrees)",
        "Converts degrees to radians."
    ),
    func!(
        "FACT",
        1,
        1,
        NONE,
        0,
        Math,
        fact,
        "FACT(number)",
        "Gives the factorial of a number."
    ),
    func!(
        "FACTDOUBLE",
        1,
        1,
        NONE,
        0,
        Math,
        factdouble,
        "FACTDOUBLE(number)",
        "Gives the double factorial of a number."
    ),
    func!(
        "COMBIN",
        2,
        2,
        NONE,
        0,
        Math,
        combin,
        "COMBIN(n, k)",
        "Counts the ways to choose k items from n."
    ),
    func!(
        "COMBINA",
        2,
        2,
        NONE,
        XLFN,
        Math,
        combina,
        "COMBINA(n, k)",
        "Counts the ways to choose k items from n when items may repeat."
    ),
    func!(
        "PERMUT",
        2,
        2,
        NONE,
        0,
        Statistical,
        permut,
        "PERMUT(n, k)",
        "Counts the ordered arrangements of k items from n."
    ),
    func!(
        "PERMUTATIONA",
        2,
        2,
        NONE,
        XLFN,
        Statistical,
        permutationa,
        "PERMUTATIONA(n, k)",
        "Counts the ordered arrangements of k items from n when items may repeat."
    ),
    func!(
        "GCD",
        1,
        VAR,
        ALL,
        0,
        Math,
        gcd,
        "GCD(number1, [number2], ...)",
        "Gives the greatest common divisor."
    ),
    func!(
        "LCM",
        1,
        VAR,
        ALL,
        0,
        Math,
        lcm,
        "LCM(number1, [number2], ...)",
        "Gives the least common multiple."
    ),
    func!(
        "MULTINOMIAL",
        1,
        VAR,
        ALL,
        0,
        Math,
        multinomial,
        "MULTINOMIAL(number1, [number2], ...)",
        "Gives the multinomial coefficient of a set of numbers."
    ),
    func!(
        "ROMAN",
        1,
        2,
        NONE,
        0,
        Math,
        roman,
        "ROMAN(number, [form])",
        "Writes a number in Roman numerals."
    ),
    func!(
        "ARABIC",
        1,
        1,
        NONE,
        XLFN,
        Math,
        arabic,
        "ARABIC(text)",
        "Reads a Roman numeral as a number."
    ),
    func!(
        "BASE",
        2,
        3,
        NONE,
        XLFN,
        Math,
        base,
        "BASE(number, radix, [min_length])",
        "Writes a number in another base."
    ),
    func!(
        "DECIMAL",
        2,
        2,
        NONE,
        XLFN,
        Math,
        decimal,
        "DECIMAL(text, radix)",
        "Reads a number written in another base."
    ),
    func!(
        "MMULT",
        2,
        2,
        ALL,
        ARRAY_NATIVE,
        Math,
        mmult,
        "MMULT(array1, array2)",
        "Multiplies two matrices."
    ),
    func!(
        "MDETERM",
        1,
        1,
        ALL,
        ARRAY_NATIVE,
        Math,
        mdeterm,
        "MDETERM(array)",
        "Gives the determinant of a square matrix."
    ),
    func!(
        "MINVERSE",
        1,
        1,
        ALL,
        ARRAY_NATIVE,
        Math,
        minverse,
        "MINVERSE(array)",
        "Gives the inverse of a square matrix."
    ),
    func!(
        "MUNIT",
        1,
        1,
        NONE,
        XLFN,
        Math,
        munit,
        "MUNIT(dimension)",
        "Gives the identity matrix of a given size."
    ),
];
