//! Descriptive statistics, counting and the conditional aggregates.

use super::criteria::{CriteriaSet, Numbers};
use super::math::{number_pairs, round_dir};
use super::{arg, func, num, Agg, EvalCtx, FnResult, FuncSpec, Operand, ALL, NONE, VAR, XLFN};
use crate::eval::nearly_equal;
use crate::input::text_to_number;
use crate::value::{ErrorKind, Value};

pub(crate) fn mean(xs: &[f64]) -> Result<f64, ErrorKind> {
    if xs.is_empty() {
        Err(ErrorKind::Div0)
    } else {
        Ok(xs.iter().sum::<f64>() / xs.len() as f64)
    }
}

/// Sum of squared deviations from the mean.
pub(crate) fn devsq_of(xs: &[f64]) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    let m = xs.iter().sum::<f64>() / xs.len() as f64;
    xs.iter().map(|x| (x - m) * (x - m)).sum()
}

pub(crate) fn variance(xs: &[f64], sample: bool) -> Result<f64, ErrorKind> {
    let n = xs.len();
    if n == 0 || (sample && n < 2) {
        return Err(ErrorKind::Div0);
    }
    Ok(devsq_of(xs) / (n - usize::from(sample)) as f64)
}

pub(crate) fn sorted(mut xs: Vec<f64>) -> Vec<f64> {
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    xs
}

fn average(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (s, n) = c.sum_count(a, Agg::Numbers)?;
    if n == 0 {
        return Err(ErrorKind::Div0);
    }
    num(s / n as f64)
}

fn averagea(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(mean(&c.numbers(a, Agg::All)?)?)
}

fn count(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let mut n = 0usize;
    for op in a {
        match op {
            Operand::Missing => n += 1,
            Operand::Val(Value::Array(arr)) => {
                n += arr.values().iter().filter(|v| v.is_number()).count()
            }
            Operand::Val(v) => match v {
                Value::Number(_) | Value::Bool(_) => n += 1,
                Value::Text(s) if text_to_number(s).is_some() => n += 1,
                _ => {}
            },
            Operand::Ref(area) => c.visit_area(area, &mut |_, _, v| {
                if v.is_number() {
                    n += 1;
                }
            }),
        }
    }
    num(n as f64)
}

fn counta(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let mut n = 0usize;
    for op in a {
        match op {
            Operand::Missing => n += 1,
            Operand::Val(Value::Array(arr)) => {
                n += arr.values().iter().filter(|v| !v.is_empty()).count()
            }
            Operand::Val(Value::Empty) => {}
            Operand::Val(_) => n += 1,
            Operand::Ref(area) => c.visit_area(area, &mut |_, _, _| n += 1),
        }
    }
    num(n as f64)
}

fn is_blankish(v: &Value) -> bool {
    match v {
        Value::Empty => true,
        Value::Text(s) => s.is_empty(),
        _ => false,
    }
}

fn countblank(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    match &a[0] {
        Operand::Ref(area) => {
            let mut filled = 0u64;
            c.visit_area(area, &mut |_, _, v| {
                if !is_blankish(v) {
                    filled += 1;
                }
            });
            num((area.cell_count() - filled) as f64)
        }
        other => {
            let arr = c.array(other);
            num(arr.values().iter().filter(|v| is_blankish(v)).count() as f64)
        }
    }
}

fn countif(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let set = CriteriaSet::new(c, a)?;
    let mut n = 0u64;
    set.for_each_match(c, &mut |_, _| n += 1);
    num((n + set.unvisited_blank_matches()) as f64)
}

/// Numbers at the positions where every criterion holds.
fn matched_numbers(
    c: &EvalCtx,
    set: CriteriaSet,
    grid: Numbers<'_>,
) -> Result<Vec<f64>, ErrorKind> {
    let mut out = Vec::new();
    let mut err = None;
    set.for_each_match(c, &mut |r, col| match grid.number(c, r, col) {
        Ok(Some(x)) => out.push(x),
        Err(e) if err.is_none() => err = Some(e),
        _ => {}
    });
    match err {
        Some(e) => Err(e),
        None => Ok(out),
    }
}

fn averageif(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let set = CriteriaSet::new(c, &a[0..2])?;
    let target = Numbers::new(c, c.opt(a, 2).unwrap_or(&a[0]));
    num(mean(&matched_numbers(c, set, target)?)?)
}

fn averageifs(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (set, target) = CriteriaSet::with_target(c, a)?;
    num(mean(&matched_numbers(c, set, target)?)?)
}

fn maxifs(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (set, target) = CriteriaSet::with_target(c, a)?;
    let xs = matched_numbers(c, set, target)?;
    num(xs.iter().copied().reduce(f64::max).unwrap_or(0.0))
}

fn minifs(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (set, target) = CriteriaSet::with_target(c, a)?;
    let xs = matched_numbers(c, set, target)?;
    num(xs.iter().copied().reduce(f64::min).unwrap_or(0.0))
}

fn extreme(c: &EvalCtx, a: &[Operand], mode: Agg, pick: fn(f64, f64) -> f64) -> FnResult {
    let mut best: Option<f64> = None;
    c.visit_numbers(a, mode, &mut |x| {
        best = Some(match best {
            Some(b) => pick(b, x),
            None => x,
        })
    })?;
    num(best.unwrap_or(0.0))
}

fn max(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    extreme(c, a, Agg::Numbers, f64::max)
}

fn min(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    extreme(c, a, Agg::Numbers, f64::min)
}

fn maxa(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    extreme(c, a, Agg::All, f64::max)
}

fn mina(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    extreme(c, a, Agg::All, f64::min)
}

fn median(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = sorted(c.numbers(a, Agg::Numbers)?);
    let n = xs.len();
    if n == 0 {
        return Err(ErrorKind::Num);
    }
    num(if n % 2 == 1 {
        xs[n / 2]
    } else {
        (xs[n / 2 - 1] + xs[n / 2]) / 2.0
    })
}

fn mode(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = c.numbers(a, Agg::Numbers)?;
    // The most frequent value; ties go to the one that appears first.
    let mut order: Vec<(f64, usize)> = Vec::new();
    let mut index: std::collections::HashMap<u64, usize> = std::collections::HashMap::new();
    for x in xs {
        let key = if x == 0.0 { 0u64 } else { x.to_bits() };
        match index.get(&key) {
            Some(&i) => order[i].1 += 1,
            None => {
                index.insert(key, order.len());
                order.push((x, 1));
            }
        }
    }
    let mut best: Option<(f64, usize)> = None;
    for (x, n) in order {
        if n > 1 && best.is_none_or(|(_, bn)| n > bn) {
            best = Some((x, n));
        }
    }
    match best {
        Some((x, _)) => num(x),
        None => Err(ErrorKind::NA),
    }
}

fn var_s(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(variance(&c.numbers(a, Agg::Numbers)?, true)?)
}

fn var_p(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(variance(&c.numbers(a, Agg::Numbers)?, false)?)
}

fn stdev_s(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(variance(&c.numbers(a, Agg::Numbers)?, true)?.sqrt())
}

fn stdev_p(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(variance(&c.numbers(a, Agg::Numbers)?, false)?.sqrt())
}

fn vara(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(variance(&c.numbers(a, Agg::All)?, true)?)
}

fn varpa(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(variance(&c.numbers(a, Agg::All)?, false)?)
}

fn stdeva(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(variance(&c.numbers(a, Agg::All)?, true)?.sqrt())
}

fn stdevpa(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(variance(&c.numbers(a, Agg::All)?, false)?.sqrt())
}

fn large(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = sorted(c.numbers(&a[0..1], Agg::Numbers)?);
    let k = c.num(&a[1])?.ceil();
    if k < 1.0 || k as usize > xs.len() {
        return Err(ErrorKind::Num);
    }
    num(xs[xs.len() - k as usize])
}

fn small(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = sorted(c.numbers(&a[0..1], Agg::Numbers)?);
    let k = c.num(&a[1])?.ceil();
    if k < 1.0 || k as usize > xs.len() {
        return Err(ErrorKind::Num);
    }
    num(xs[k as usize - 1])
}

fn rank_impl(c: &EvalCtx, a: &[Operand], average: bool) -> FnResult {
    let x = c.num(&a[0])?;
    let xs = c.numbers(&a[1..2], Agg::Numbers)?;
    let ascending = c.num_or(a, 2, 0.0)? != 0.0;
    let ties = xs.iter().filter(|v| nearly_equal(**v, x)).count();
    if ties == 0 {
        return Err(ErrorKind::NA);
    }
    let ahead = xs
        .iter()
        .filter(|v| !nearly_equal(**v, x) && if ascending { **v < x } else { **v > x })
        .count();
    let rank = ahead as f64 + 1.0;
    num(if average {
        rank + (ties as f64 - 1.0) / 2.0
    } else {
        rank
    })
}

fn rank(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    rank_impl(c, a, false)
}

fn rank_avg(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    rank_impl(c, a, true)
}

/// The inclusive percentile of sorted data, `k` in 0..=1.
pub(crate) fn percentile_inc(xs: &[f64], k: f64) -> Result<f64, ErrorKind> {
    if xs.is_empty() || !(0.0..=1.0).contains(&k) {
        return Err(ErrorKind::Num);
    }
    let pos = k * (xs.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let frac = pos - lo as f64;
    Ok(if lo + 1 < xs.len() {
        xs[lo] + frac * (xs[lo + 1] - xs[lo])
    } else {
        xs[lo]
    })
}

fn percentile_exc(xs: &[f64], k: f64) -> Result<f64, ErrorKind> {
    if xs.is_empty() || k <= 0.0 || k >= 1.0 {
        return Err(ErrorKind::Num);
    }
    let pos = k * (xs.len() + 1) as f64;
    if pos < 1.0 || pos > xs.len() as f64 {
        return Err(ErrorKind::Num);
    }
    let lo = pos.floor() as usize;
    let frac = pos - lo as f64;
    Ok(if lo < xs.len() {
        xs[lo - 1] + frac * (xs[lo] - xs[lo - 1])
    } else {
        xs[lo - 1]
    })
}

fn percentile(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = sorted(c.numbers(&a[0..1], Agg::Numbers)?);
    num(percentile_inc(&xs, c.num(&a[1])?)?)
}

fn percentile_exc_fn(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = sorted(c.numbers(&a[0..1], Agg::Numbers)?);
    num(percentile_exc(&xs, c.num(&a[1])?)?)
}

fn quartile(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = sorted(c.numbers(&a[0..1], Agg::Numbers)?);
    let q = c.num(&a[1])?.trunc();
    if !(0.0..=4.0).contains(&q) {
        return Err(ErrorKind::Num);
    }
    num(percentile_inc(&xs, q / 4.0)?)
}

fn quartile_exc(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = sorted(c.numbers(&a[0..1], Agg::Numbers)?);
    let q = c.num(&a[1])?.trunc();
    if !(1.0..=3.0).contains(&q) {
        return Err(ErrorKind::Num);
    }
    num(percentile_exc(&xs, q / 4.0)?)
}

fn percentrank_impl(c: &EvalCtx, a: &[Operand], exclusive: bool) -> FnResult {
    let xs = sorted(c.numbers(&a[0..1], Agg::Numbers)?);
    let x = c.num(&a[1])?;
    let digits = c.num_or(a, 2, 3.0)?.trunc();
    if digits < 1.0 {
        return Err(ErrorKind::Num);
    }
    let n = xs.len();
    if n == 0 {
        return Err(ErrorKind::Num);
    }
    if x < xs[0] || x > xs[n - 1] {
        return Err(ErrorKind::NA);
    }
    let scale = |below: f64| {
        if exclusive {
            (below + 1.0) / (n as f64 + 1.0)
        } else if n == 1 {
            1.0
        } else {
            below / (n as f64 - 1.0)
        }
    };
    let below = xs
        .iter()
        .filter(|v| **v < x && !nearly_equal(**v, x))
        .count();
    let r = if xs.iter().any(|v| nearly_equal(*v, x)) {
        scale(below as f64)
    } else {
        // Between two data points: interpolate between their ranks.
        let (lo, hi) = (xs[below - 1], xs[below]);
        let (rl, rh) = (scale(below as f64 - 1.0), scale(below as f64));
        rl + (x - lo) / (hi - lo) * (rh - rl)
    };
    num(round_dir(r, digits as i32, false))
}

fn percentrank(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    percentrank_impl(c, a, false)
}

fn percentrank_exc(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    percentrank_impl(c, a, true)
}

/// Sums behind a least-squares fit of y on x.
pub(crate) struct Fit {
    pub n: f64,
    pub mean_x: f64,
    pub mean_y: f64,
    pub sxx: f64,
    pub syy: f64,
    pub sxy: f64,
}

pub(crate) fn fit(pairs: &[(f64, f64)]) -> Result<Fit, ErrorKind> {
    let n = pairs.len() as f64;
    if pairs.is_empty() {
        return Err(ErrorKind::Div0);
    }
    let mean_x = pairs.iter().map(|p| p.0).sum::<f64>() / n;
    let mean_y = pairs.iter().map(|p| p.1).sum::<f64>() / n;
    let (mut sxx, mut syy, mut sxy) = (0.0, 0.0, 0.0);
    for (x, y) in pairs {
        sxx += (x - mean_x) * (x - mean_x);
        syy += (y - mean_y) * (y - mean_y);
        sxy += (x - mean_x) * (y - mean_y);
    }
    Ok(Fit {
        n,
        mean_x,
        mean_y,
        sxx,
        syy,
        sxy,
    })
}

fn correl(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let f = fit(&number_pairs(c, &a[0], &a[1])?)?;
    if f.sxx == 0.0 || f.syy == 0.0 {
        return Err(ErrorKind::Div0);
    }
    num(f.sxy / (f.sxx * f.syy).sqrt())
}

fn rsq(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let f = fit(&number_pairs(c, &a[0], &a[1])?)?;
    if f.sxx == 0.0 || f.syy == 0.0 {
        return Err(ErrorKind::Div0);
    }
    num(f.sxy * f.sxy / (f.sxx * f.syy))
}

fn covariance_p(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let f = fit(&number_pairs(c, &a[0], &a[1])?)?;
    num(f.sxy / f.n)
}

fn covariance_s(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let f = fit(&number_pairs(c, &a[0], &a[1])?)?;
    if f.n < 2.0 {
        return Err(ErrorKind::Div0);
    }
    num(f.sxy / (f.n - 1.0))
}

/// `known_y` comes first in these functions; pairs are returned as (x, y).
fn xy_fit(c: &EvalCtx, known_y: &Operand, known_x: &Operand) -> Result<Fit, ErrorKind> {
    let f = fit(&number_pairs(c, known_x, known_y)?)?;
    if f.sxx == 0.0 {
        return Err(ErrorKind::Div0);
    }
    Ok(f)
}

fn slope(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let f = xy_fit(c, &a[0], &a[1])?;
    num(f.sxy / f.sxx)
}

fn intercept(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let f = xy_fit(c, &a[0], &a[1])?;
    num(f.mean_y - f.sxy / f.sxx * f.mean_x)
}

fn forecast(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    let f = xy_fit(c, &a[1], &a[2])?;
    let b = f.sxy / f.sxx;
    num(f.mean_y + b * (x - f.mean_x))
}

fn steyx(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let f = xy_fit(c, &a[0], &a[1])?;
    if f.n < 3.0 {
        return Err(ErrorKind::Div0);
    }
    num(((f.syy - f.sxy * f.sxy / f.sxx) / (f.n - 2.0))
        .max(0.0)
        .sqrt())
}

fn geomean(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = c.numbers(a, Agg::Numbers)?;
    if xs.is_empty() || xs.iter().any(|x| *x <= 0.0) {
        return Err(ErrorKind::Num);
    }
    num((xs.iter().map(|x| x.ln()).sum::<f64>() / xs.len() as f64).exp())
}

fn harmean(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = c.numbers(a, Agg::Numbers)?;
    if xs.is_empty() || xs.iter().any(|x| *x <= 0.0) {
        return Err(ErrorKind::Num);
    }
    num(xs.len() as f64 / xs.iter().map(|x| 1.0 / x).sum::<f64>())
}

fn avedev(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = c.numbers(a, Agg::Numbers)?;
    let m = mean(&xs).map_err(|_| ErrorKind::Num)?;
    num(xs.iter().map(|x| (x - m).abs()).sum::<f64>() / xs.len() as f64)
}

fn devsq(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = c.numbers(a, Agg::Numbers)?;
    if xs.is_empty() {
        return Err(ErrorKind::Num);
    }
    num(devsq_of(&xs))
}

fn skew(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = c.numbers(a, Agg::Numbers)?;
    let n = xs.len() as f64;
    if n < 3.0 {
        return Err(ErrorKind::Div0);
    }
    let m = mean(&xs)?;
    let s = variance(&xs, true)?.sqrt();
    if s == 0.0 {
        return Err(ErrorKind::Div0);
    }
    let sum: f64 = xs.iter().map(|x| ((x - m) / s).powi(3)).sum();
    num(n / ((n - 1.0) * (n - 2.0)) * sum)
}

fn skew_p(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = c.numbers(a, Agg::Numbers)?;
    let n = xs.len() as f64;
    if n < 3.0 {
        return Err(ErrorKind::Div0);
    }
    let m = mean(&xs)?;
    let s = variance(&xs, false)?.sqrt();
    if s == 0.0 {
        return Err(ErrorKind::Div0);
    }
    num(xs.iter().map(|x| ((x - m) / s).powi(3)).sum::<f64>() / n)
}

fn kurt(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = c.numbers(a, Agg::Numbers)?;
    let n = xs.len() as f64;
    if n < 4.0 {
        return Err(ErrorKind::Div0);
    }
    let m = mean(&xs)?;
    let s = variance(&xs, true)?.sqrt();
    if s == 0.0 {
        return Err(ErrorKind::Div0);
    }
    let sum: f64 = xs.iter().map(|x| ((x - m) / s).powi(4)).sum();
    num(n * (n + 1.0) / ((n - 1.0) * (n - 2.0) * (n - 3.0)) * sum
        - 3.0 * (n - 1.0) * (n - 1.0) / ((n - 2.0) * (n - 3.0)))
}

fn standardize(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (x, m, s) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    if s <= 0.0 {
        return Err(ErrorKind::Num);
    }
    num((x - m) / s)
}

fn trimmean(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = sorted(c.numbers(&a[0..1], Agg::Numbers)?);
    let p = c.num(&a[1])?;
    if !(0.0..1.0).contains(&p) || xs.is_empty() {
        return Err(ErrorKind::Num);
    }
    let cut = (xs.len() as f64 * p / 2.0).floor() as usize;
    num(mean(&xs[cut..xs.len() - cut])?)
}

fn fisher(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    if x.abs() >= 1.0 {
        return Err(ErrorKind::Num);
    }
    num(x.atanh())
}

fn fisherinv(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(c.num(&a[0])?.tanh())
}

const PAIRS_EVEN: u32 = 0x5555_5555;
const TARGET_THEN_PAIRS: u32 = 0xAAAA_AAAB;

pub(crate) static FUNCS: &[FuncSpec] = &[
    func!(
        "AVERAGE",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        average,
        "AVERAGE(number1, [number2], ...)",
        "Gives the arithmetic mean of numbers."
    ),
    func!(
        "AVERAGEA",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        averagea,
        "AVERAGEA(value1, [value2], ...)",
        "Gives the mean, counting text and FALSE as 0 and TRUE as 1."
    ),
    func!(
        "AVERAGEIF",
        2,
        3,
        arg(0) | arg(2),
        0,
        Statistical,
        averageif,
        "AVERAGEIF(range, criteria, [average_range])",
        "Averages the cells that meet a condition."
    ),
    func!(
        "AVERAGEIFS",
        3,
        VAR,
        TARGET_THEN_PAIRS,
        0,
        Statistical,
        averageifs,
        "AVERAGEIFS(average_range, range1, criteria1, [range2, criteria2], ...)",
        "Averages the cells that meet every one of several conditions."
    ),
    func!(
        "COUNT",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        count,
        "COUNT(value1, [value2], ...)",
        "Counts the cells that hold numbers."
    ),
    func!(
        "COUNTA",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        counta,
        "COUNTA(value1, [value2], ...)",
        "Counts the cells that are not empty."
    ),
    func!(
        "COUNTBLANK",
        1,
        1,
        ALL,
        0,
        Statistical,
        countblank,
        "COUNTBLANK(range)",
        "Counts the empty cells in a range."
    ),
    func!(
        "COUNTIF",
        2,
        2,
        arg(0),
        0,
        Statistical,
        countif,
        "COUNTIF(range, criteria)",
        "Counts the cells that meet a condition."
    ),
    func!(
        "COUNTIFS",
        2,
        VAR,
        PAIRS_EVEN,
        0,
        Statistical,
        countif,
        "COUNTIFS(range1, criteria1, [range2, criteria2], ...)",
        "Counts the cells that meet every one of several conditions."
    ),
    func!(
        "MAX",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        max,
        "MAX(number1, [number2], ...)",
        "Gives the largest number."
    ),
    func!(
        "MIN",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        min,
        "MIN(number1, [number2], ...)",
        "Gives the smallest number."
    ),
    func!(
        "MAXA",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        maxa,
        "MAXA(value1, [value2], ...)",
        "Gives the largest value, counting text and FALSE as 0 and TRUE as 1."
    ),
    func!(
        "MINA",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        mina,
        "MINA(value1, [value2], ...)",
        "Gives the smallest value, counting text and FALSE as 0 and TRUE as 1."
    ),
    func!(
        "MAXIFS",
        3,
        VAR,
        TARGET_THEN_PAIRS,
        XLFN,
        Statistical,
        maxifs,
        "MAXIFS(max_range, range1, criteria1, [range2, criteria2], ...)",
        "Gives the largest of the cells that meet every condition."
    ),
    func!(
        "MINIFS",
        3,
        VAR,
        TARGET_THEN_PAIRS,
        XLFN,
        Statistical,
        minifs,
        "MINIFS(min_range, range1, criteria1, [range2, criteria2], ...)",
        "Gives the smallest of the cells that meet every condition."
    ),
    func!(
        "MEDIAN",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        median,
        "MEDIAN(number1, [number2], ...)",
        "Gives the middle value of a set of numbers."
    ),
    func!(
        "MODE",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        mode,
        "MODE(number1, [number2], ...)",
        "Gives the value that occurs most often."
    ),
    func!(
        "MODE.SNGL",
        1,
        VAR,
        ALL,
        XLFN,
        Statistical,
        mode,
        "MODE.SNGL(number1, [number2], ...)",
        "Gives the value that occurs most often."
    ),
    func!(
        "VAR",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        var_s,
        "VAR(number1, [number2], ...)",
        "Estimates variance from a sample."
    ),
    func!(
        "VAR.S",
        1,
        VAR,
        ALL,
        XLFN,
        Statistical,
        var_s,
        "VAR.S(number1, [number2], ...)",
        "Estimates variance from a sample."
    ),
    func!(
        "VARP",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        var_p,
        "VARP(number1, [number2], ...)",
        "Gives the variance of a whole population."
    ),
    func!(
        "VAR.P",
        1,
        VAR,
        ALL,
        XLFN,
        Statistical,
        var_p,
        "VAR.P(number1, [number2], ...)",
        "Gives the variance of a whole population."
    ),
    func!(
        "VARA",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        vara,
        "VARA(value1, [value2], ...)",
        "Estimates variance from a sample, counting text and logical values."
    ),
    func!(
        "VARPA",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        varpa,
        "VARPA(value1, [value2], ...)",
        "Gives the variance of a population, counting text and logical values."
    ),
    func!(
        "STDEV",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        stdev_s,
        "STDEV(number1, [number2], ...)",
        "Estimates standard deviation from a sample."
    ),
    func!(
        "STDEV.S",
        1,
        VAR,
        ALL,
        XLFN,
        Statistical,
        stdev_s,
        "STDEV.S(number1, [number2], ...)",
        "Estimates standard deviation from a sample."
    ),
    func!(
        "STDEVP",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        stdev_p,
        "STDEVP(number1, [number2], ...)",
        "Gives the standard deviation of a whole population."
    ),
    func!(
        "STDEV.P",
        1,
        VAR,
        ALL,
        XLFN,
        Statistical,
        stdev_p,
        "STDEV.P(number1, [number2], ...)",
        "Gives the standard deviation of a whole population."
    ),
    func!(
        "STDEVA",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        stdeva,
        "STDEVA(value1, [value2], ...)",
        "Estimates standard deviation from a sample, counting text and logical values."
    ),
    func!(
        "STDEVPA",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        stdevpa,
        "STDEVPA(value1, [value2], ...)",
        "Gives the standard deviation of a population, counting text and logical values."
    ),
    func!(
        "LARGE",
        2,
        2,
        arg(0),
        0,
        Statistical,
        large,
        "LARGE(array, k)",
        "Gives the k-th largest value."
    ),
    func!(
        "SMALL",
        2,
        2,
        arg(0),
        0,
        Statistical,
        small,
        "SMALL(array, k)",
        "Gives the k-th smallest value."
    ),
    func!(
        "RANK",
        2,
        3,
        arg(1),
        0,
        Statistical,
        rank,
        "RANK(number, ref, [order])",
        "Gives the rank of a number in a list."
    ),
    func!(
        "RANK.EQ",
        2,
        3,
        arg(1),
        XLFN,
        Statistical,
        rank,
        "RANK.EQ(number, ref, [order])",
        "Gives the rank of a number in a list; ties share the top rank."
    ),
    func!(
        "RANK.AVG",
        2,
        3,
        arg(1),
        XLFN,
        Statistical,
        rank_avg,
        "RANK.AVG(number, ref, [order])",
        "Gives the rank of a number in a list; ties share the average rank."
    ),
    func!(
        "PERCENTILE",
        2,
        2,
        arg(0),
        0,
        Statistical,
        percentile,
        "PERCENTILE(array, k)",
        "Gives the k-th percentile, k from 0 to 1."
    ),
    func!(
        "PERCENTILE.INC",
        2,
        2,
        arg(0),
        XLFN,
        Statistical,
        percentile,
        "PERCENTILE.INC(array, k)",
        "Gives the k-th percentile, k from 0 to 1 inclusive."
    ),
    func!(
        "PERCENTILE.EXC",
        2,
        2,
        arg(0),
        XLFN,
        Statistical,
        percentile_exc_fn,
        "PERCENTILE.EXC(array, k)",
        "Gives the k-th percentile, k strictly between 0 and 1."
    ),
    func!(
        "QUARTILE",
        2,
        2,
        arg(0),
        0,
        Statistical,
        quartile,
        "QUARTILE(array, quart)",
        "Gives a quartile of a data set (0 to 4)."
    ),
    func!(
        "QUARTILE.INC",
        2,
        2,
        arg(0),
        XLFN,
        Statistical,
        quartile,
        "QUARTILE.INC(array, quart)",
        "Gives a quartile of a data set (0 to 4)."
    ),
    func!(
        "QUARTILE.EXC",
        2,
        2,
        arg(0),
        XLFN,
        Statistical,
        quartile_exc,
        "QUARTILE.EXC(array, quart)",
        "Gives a quartile of a data set (1 to 3), exclusive method."
    ),
    func!(
        "PERCENTRANK",
        2,
        3,
        arg(0),
        0,
        Statistical,
        percentrank,
        "PERCENTRANK(array, x, [significance])",
        "Gives the rank of a value as a fraction of the data set."
    ),
    func!(
        "PERCENTRANK.INC",
        2,
        3,
        arg(0),
        XLFN,
        Statistical,
        percentrank,
        "PERCENTRANK.INC(array, x, [significance])",
        "Gives the rank of a value as a fraction of the data set, 0 to 1 inclusive."
    ),
    func!(
        "PERCENTRANK.EXC",
        2,
        3,
        arg(0),
        XLFN,
        Statistical,
        percentrank_exc,
        "PERCENTRANK.EXC(array, x, [significance])",
        "Gives the rank of a value as a fraction of the data set, exclusive method."
    ),
    func!(
        "CORREL",
        2,
        2,
        ALL,
        0,
        Statistical,
        correl,
        "CORREL(array1, array2)",
        "Gives the correlation coefficient of two data sets."
    ),
    func!(
        "PEARSON",
        2,
        2,
        ALL,
        0,
        Statistical,
        correl,
        "PEARSON(array1, array2)",
        "Gives the Pearson correlation coefficient of two data sets."
    ),
    func!(
        "RSQ",
        2,
        2,
        ALL,
        0,
        Statistical,
        rsq,
        "RSQ(known_ys, known_xs)",
        "Gives the square of the correlation coefficient."
    ),
    func!(
        "COVAR",
        2,
        2,
        ALL,
        0,
        Statistical,
        covariance_p,
        "COVAR(array1, array2)",
        "Gives the population covariance of two data sets."
    ),
    func!(
        "COVARIANCE.P",
        2,
        2,
        ALL,
        XLFN,
        Statistical,
        covariance_p,
        "COVARIANCE.P(array1, array2)",
        "Gives the population covariance of two data sets."
    ),
    func!(
        "COVARIANCE.S",
        2,
        2,
        ALL,
        XLFN,
        Statistical,
        covariance_s,
        "COVARIANCE.S(array1, array2)",
        "Gives the sample covariance of two data sets."
    ),
    func!(
        "SLOPE",
        2,
        2,
        ALL,
        0,
        Statistical,
        slope,
        "SLOPE(known_ys, known_xs)",
        "Gives the slope of the best-fit line."
    ),
    func!(
        "INTERCEPT",
        2,
        2,
        ALL,
        0,
        Statistical,
        intercept,
        "INTERCEPT(known_ys, known_xs)",
        "Gives where the best-fit line crosses the y-axis."
    ),
    func!(
        "FORECAST",
        3,
        3,
        arg(1) | arg(2),
        0,
        Statistical,
        forecast,
        "FORECAST(x, known_ys, known_xs)",
        "Predicts a value along the best-fit line."
    ),
    func!(
        "FORECAST.LINEAR",
        3,
        3,
        arg(1) | arg(2),
        XLFN,
        Statistical,
        forecast,
        "FORECAST.LINEAR(x, known_ys, known_xs)",
        "Predicts a value along the best-fit line."
    ),
    func!(
        "STEYX",
        2,
        2,
        ALL,
        0,
        Statistical,
        steyx,
        "STEYX(known_ys, known_xs)",
        "Gives the standard error of the predicted y values."
    ),
    func!(
        "GEOMEAN",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        geomean,
        "GEOMEAN(number1, [number2], ...)",
        "Gives the geometric mean of positive numbers."
    ),
    func!(
        "HARMEAN",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        harmean,
        "HARMEAN(number1, [number2], ...)",
        "Gives the harmonic mean of positive numbers."
    ),
    func!(
        "AVEDEV",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        avedev,
        "AVEDEV(number1, [number2], ...)",
        "Gives the average distance of numbers from their mean."
    ),
    func!(
        "DEVSQ",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        devsq,
        "DEVSQ(number1, [number2], ...)",
        "Adds the squared deviations of numbers from their mean."
    ),
    func!(
        "SKEW",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        skew,
        "SKEW(number1, [number2], ...)",
        "Gives the skewness of a sample."
    ),
    func!(
        "SKEW.P",
        1,
        VAR,
        ALL,
        XLFN,
        Statistical,
        skew_p,
        "SKEW.P(number1, [number2], ...)",
        "Gives the skewness of a population."
    ),
    func!(
        "KURT",
        1,
        VAR,
        ALL,
        0,
        Statistical,
        kurt,
        "KURT(number1, [number2], ...)",
        "Gives the kurtosis of a data set."
    ),
    func!(
        "STANDARDIZE",
        3,
        3,
        NONE,
        0,
        Statistical,
        standardize,
        "STANDARDIZE(x, mean, standard_dev)",
        "Converts a value to a z-score."
    ),
    func!(
        "TRIMMEAN",
        2,
        2,
        arg(0),
        0,
        Statistical,
        trimmean,
        "TRIMMEAN(array, percent)",
        "Gives the mean after dropping a share of the highest and lowest values."
    ),
    func!(
        "FISHER",
        1,
        1,
        NONE,
        0,
        Statistical,
        fisher,
        "FISHER(x)",
        "Gives the Fisher transformation of a value."
    ),
    func!(
        "FISHERINV",
        1,
        1,
        NONE,
        0,
        Statistical,
        fisherinv,
        "FISHERINV(y)",
        "Gives the inverse of the Fisher transformation."
    ),
];
