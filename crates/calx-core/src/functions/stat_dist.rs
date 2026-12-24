//! Probability distributions and their inverses.
//!
//! Densities are built on Loader's saddle-point form of the Poisson and
//! binomial probabilities, which stays accurate for large parameters where
//! subtracting log-gammas would not. Cumulative probabilities come from
//! the incomplete gamma and beta functions, always as a pair of lower and
//! upper tails so that small tails keep their precision.

use std::f64::consts::{FRAC_1_SQRT_2, PI, SQRT_2, TAU};

use super::engineering::{erf, erfc};
use super::math::{factorial, number_pairs};
use super::stat::{mean, variance};
use super::{arg, func, num, Agg, EvalCtx, FnResult, FuncSpec, Operand, NONE, XLFN};
use crate::value::ErrorKind;

type Num = Result<f64, ErrorKind>;

const EPS: f64 = 1e-16;
/// Keeps the denominators of continued fractions away from zero.
const TINY: f64 = 1e-300;
const MAX_TERMS: usize = 2_000_000;
/// The largest number of degrees of freedom.
const MAX_DF: f64 = 1e10;

/// Fails with `#NUM!` unless `ok` holds.
fn require(ok: bool) -> Result<(), ErrorKind> {
    if ok {
        Ok(())
    } else {
        Err(ErrorKind::Num)
    }
}

// ---- gamma function ----------------------------------------------------

/// The gamma function for `x >= 0.5` (Lanczos approximation, g = 7).
fn lanczos(x: f64) -> f64 {
    const C: [f64; 8] = [
        676.5203681218851,
        -1259.1392167224028,
        771.3234287776531,
        -176.6150291621406,
        12.507343278686905,
        -0.13857109526572012,
        9.984369578019572e-6,
        1.5056327351493116e-7,
    ];
    let x = x - 1.0;
    let mut sum = 0.9999999999998099;
    for (i, c) in C.iter().enumerate() {
        sum += c / (x + i as f64 + 1.0);
    }
    let t = x + 7.5;
    // The power is taken in two halves so it does not overflow too early.
    let half = t.powf((x + 0.5) / 2.0);
    TAU.sqrt() * half * (-t).exp() * half * sum
}

fn gamma_of(x: f64) -> Num {
    if x.fract() == 0.0 {
        require(x > 0.0)?;
        return factorial(x - 1.0);
    }
    if x < 0.5 {
        // Reflection, with the sine taken of the fractional part only.
        let sign = if x.floor() % 2.0 == 0.0 { 1.0 } else { -1.0 };
        let sine = sign * (PI * (x - x.floor())).sin();
        return Ok(PI / (sine * lanczos(1.0 - x)));
    }
    Ok(lanczos(x))
}

/// The error of Stirling's formula: `ln(x!) - ln(sqrt(2 pi x) (x/e)^x)`.
fn stirling_error(x: f64) -> f64 {
    if x > 15.0 {
        let s = 1.0 / (x * x);
        (1.0 / 12.0 - s * (1.0 / 360.0 - s * (1.0 / 1260.0 - s * (1.0 / 1680.0 - s / 1188.0)))) / x
    } else {
        ln_gamma(x + 1.0) - (x + 0.5) * x.ln() + x - TAU.ln() / 2.0
    }
}

/// The logarithm of the gamma function for `x > 0`.
fn ln_gamma(x: f64) -> f64 {
    if x == 1.0 || x == 2.0 {
        0.0
    } else if x < 0.5 {
        lanczos(x + 1.0).ln() - x.ln()
    } else if x <= 16.0 {
        lanczos(x).ln()
    } else {
        (x - 0.5) * x.ln() - x + TAU.ln() / 2.0 + stirling_error(x)
    }
}

/// `x ln(x / m) + m - x`, without cancellation when `x` is close to `m`.
fn deviance(x: f64, m: f64) -> f64 {
    if (x - m).abs() >= 0.1 * (x + m) {
        return x * (x / m).ln() + m - x;
    }
    let v = (x - m) / (x + m);
    let mut sum = (x - m) * v;
    let mut term = 2.0 * x * v;
    let mut k = 3.0;
    loop {
        term *= v * v;
        let next = sum + term / k;
        if next == sum {
            return sum;
        }
        sum = next;
        k += 2.0;
    }
}

/// `m^x e^-m / x!` for real `x >= 0`.
fn poisson_pmf(x: f64, m: f64) -> f64 {
    if m == 0.0 {
        return if x == 0.0 { 1.0 } else { 0.0 };
    }
    if x == 0.0 {
        return (-m).exp();
    }
    (-stirling_error(x) - deviance(x, m)).exp() / (TAU * x).sqrt()
}

/// The probability of `x` successes in `n` trials, for real `0 <= x <= n`;
/// `q` is `1 - p`.
fn binomial_pmf(x: f64, n: f64, p: f64, q: f64) -> f64 {
    if p == 0.0 {
        return if x == 0.0 { 1.0 } else { 0.0 };
    }
    if q == 0.0 {
        return if x == n { 1.0 } else { 0.0 };
    }
    if x == 0.0 {
        return (n * if p < 0.5 { (-p).ln_1p() } else { q.ln() }).exp();
    }
    if x == n {
        return (n * if q < 0.5 { (-q).ln_1p() } else { p.ln() }).exp();
    }
    let y = n - x;
    let e = stirling_error(n) - stirling_error(x) - stirling_error(y);
    (e - deviance(x, n * p) - deviance(y, n * q)).exp() * (n / (TAU * x * y)).sqrt()
}

// ---- incomplete gamma and beta -----------------------------------------

/// The regularised incomplete gamma function: lower and upper tail. Both
/// are NaN when the parameters are too large for the sum to settle.
fn gamma_tails(a: f64, x: f64) -> (f64, f64) {
    if x <= 0.0 {
        return (0.0, 1.0);
    }
    if x.is_infinite() {
        return (1.0, 0.0);
    }
    let front = poisson_pmf(a, x);
    if x < a + 1.0 {
        let (mut term, mut sum, mut k) = (1.0, 1.0, a);
        for _ in 0..MAX_TERMS {
            k += 1.0;
            term *= x / k;
            sum += term;
            if term < sum * EPS {
                let p = at_most_one(front * sum);
                return (p, 1.0 - p);
            }
        }
    } else {
        let mut b = x + 1.0 - a;
        let mut c = 1.0 / TINY;
        let mut d = 1.0 / b;
        let mut h = d;
        for i in 1..MAX_TERMS {
            let i = i as f64;
            let an = -i * (i - a);
            b += 2.0;
            d = 1.0 / away_from_zero(an * d + b);
            c = away_from_zero(b + an / c);
            h *= d * c;
            if (d * c - 1.0).abs() < 4.0 * EPS {
                let q = at_most_one(front * a * h);
                return (1.0 - q, q);
            }
        }
    }
    (f64::NAN, f64::NAN)
}

/// Trims rounding error above 1. Unlike `min`, it lets NaN through.
fn at_most_one(p: f64) -> f64 {
    if p > 1.0 {
        1.0
    } else {
        p
    }
}

fn away_from_zero(x: f64) -> f64 {
    if x.abs() < TINY {
        TINY
    } else {
        x
    }
}

/// `x^a y^b / B(a, b)` with `y = 1 - x`.
fn beta_front(a: f64, b: f64, x: f64, y: f64) -> f64 {
    if x <= 0.0 || y <= 0.0 {
        return 0.0;
    }
    binomial_pmf(a, a + b, x, y) * (a / (a + b)) * b
}

/// The regularised incomplete beta function: lower and upper tail. `y` is
/// `1 - x`, passed along because the caller often knows it more precisely.
fn beta_tails(a: f64, b: f64, x: f64, y: f64) -> (f64, f64) {
    if x <= 0.0 {
        return (0.0, 1.0);
    }
    if y <= 0.0 {
        return (1.0, 0.0);
    }
    let front = beta_front(a, b, x, y);
    if x < (a + 1.0) / (a + b + 2.0) {
        let p = at_most_one(front * beta_fraction(a, b, x, y));
        (p, 1.0 - p)
    } else {
        let q = at_most_one(front * beta_fraction(b, a, y, x));
        (1.0 - q, q)
    }
}

/// The continued fraction of the incomplete beta function, in the form of
/// DiDonato and Morris. It takes `y = 1 - x` as well, so nothing is lost
/// when `x` is next to 1.
fn beta_fraction(a: f64, b: f64, x: f64, y: f64) -> f64 {
    let lead = a * y - b * x + 1.0;
    let mut f = away_from_zero(a * lead / (a + 1.0));
    let (mut c, mut d) = (f, 0.0);
    for m in 1..MAX_TERMS {
        let m = m as f64;
        let e = a + 2.0 * m - 1.0;
        let over = (a + m - 1.0) / e * ((a + b + m - 1.0) / e) * m * (b - m) * x * x;
        let under = m + m * (b - m) * x / e + (a + m) * (lead + m * (1.0 + y)) / (e + 2.0);
        d = 1.0 / away_from_zero(under + over * d);
        c = away_from_zero(under + over / c);
        f *= c * d;
        if (c * d - 1.0).abs() < 4.0 * EPS {
            return 1.0 / f;
        }
    }
    f64::NAN
}

/// Finds `u` where a distribution's lower tail is `p` and its upper tail
/// `q = 1 - p`. `tails(u)` gives both tails and the density with respect
/// to `u`. Works on the logarithm of the smaller tail, by Newton's method
/// inside a shrinking bracket. Gives an infinity when `u` is beyond ±700.
fn invert(p: f64, q: f64, start: f64, tails: impl Fn(f64) -> (f64, f64, f64)) -> f64 {
    const LIMIT: f64 = 700.0;
    let error = |u: f64| {
        let (lower, upper, density) = tails(u);
        if p <= q {
            (lower.ln() - p.ln(), density / lower)
        } else {
            (q.ln() - upper.ln(), density / upper)
        }
    };
    let (mut lo, mut hi) = (start, start);
    let mut step = 1.0;
    let first = error(start).0;
    if first.is_nan() {
        return f64::NAN;
    }
    if first < 0.0 {
        loop {
            hi = (hi + step).min(LIMIT);
            if error(hi).0 >= 0.0 {
                break;
            }
            if hi == LIMIT {
                return f64::INFINITY;
            }
            lo = hi;
            step *= 2.0;
        }
    } else {
        loop {
            lo = (lo - step).max(-LIMIT);
            if error(lo).0 < 0.0 {
                break;
            }
            if lo == -LIMIT {
                return f64::NEG_INFINITY;
            }
            hi = lo;
            step *= 2.0;
        }
    }
    let mut u = (lo + hi) / 2.0;
    for _ in 0..200 {
        let (e, slope) = error(u);
        if e.is_nan() {
            return f64::NAN;
        }
        if e < 0.0 {
            lo = u;
        } else {
            hi = u;
        }
        let newton = u - e / slope;
        let next = if newton >= lo && newton <= hi {
            newton
        } else {
            (lo + hi) / 2.0
        };
        let moved = (next - u).abs();
        u = next;
        if moved <= 2e-16 * u.abs().max(1.0) {
            break;
        }
    }
    u
}

/// The point where the unit-scale gamma distribution has lower tail `p`.
fn gamma_quantile(p: f64, q: f64, a: f64) -> f64 {
    if p == 0.0 {
        return 0.0;
    }
    if q == 0.0 {
        return f64::INFINITY;
    }
    // Solve for ln x.
    let start = a.ln().clamp(-600.0, 600.0);
    invert(p, q, start, |u| {
        let x = u.exp();
        let (lower, upper) = gamma_tails(a, x);
        (lower, upper, poisson_pmf(a, x) * a)
    })
    .exp()
}

/// `ln(x / (1 - x))` for the point where the beta distribution has lower
/// tail `p`. The odds carry both `x` and `1 - x` at full precision.
fn beta_log_odds(p: f64, q: f64, a: f64, b: f64) -> f64 {
    if p == 0.0 {
        return f64::NEG_INFINITY;
    }
    if q == 0.0 {
        return f64::INFINITY;
    }
    invert(p, q, (a / b).ln().clamp(-600.0, 600.0), |u| {
        let (x, y) = (1.0 / (1.0 + (-u).exp()), 1.0 / (1.0 + u.exp()));
        let (lower, upper) = beta_tails(a, b, x, y);
        (lower, upper, beta_front(a, b, x, y))
    })
}

// ---- normal ------------------------------------------------------------

fn normal_pdf(z: f64) -> f64 {
    (-z * z / 2.0).exp() / TAU.sqrt()
}

fn normal_cdf(z: f64) -> f64 {
    0.5 * erfc(-z * FRAC_1_SQRT_2)
}

/// The inverse of `normal_cdf`: Acklam's rational approximation, refined
/// by Halley's method.
fn normal_quantile(p: f64) -> Num {
    require(p > 0.0 && p < 1.0)?;
    if p > 0.5 {
        return Ok(-normal_quantile(1.0 - p)?);
    }
    const A: [f64; 6] = [
        -39.69683028665376,
        220.9460984245205,
        -275.9285104469687,
        138.357751867269,
        -30.66479806614716,
        2.506628277459239,
    ];
    const B: [f64; 6] = [
        -54.47609879822406,
        161.5858368580409,
        -155.6989798598866,
        66.80131188771972,
        -13.28068155288572,
        1.0,
    ];
    const C: [f64; 6] = [
        -0.007784894002430293,
        -0.3223964580411365,
        -2.400758277161838,
        -2.549732539343734,
        4.374664141464968,
        2.938163982698783,
    ];
    const D: [f64; 5] = [
        0.007784695709041462,
        0.3224671290700398,
        2.445134137142996,
        3.754408661907416,
        1.0,
    ];
    let poly = |c: &[f64], x: f64| c.iter().fold(0.0, |s, k| s * x + k);
    let mut z = if p < 0.02425 {
        let r = (-2.0 * p.ln()).sqrt();
        poly(&C, r) / poly(&D, r)
    } else {
        let r = p - 0.5;
        r * poly(&A, r * r) / poly(&B, r * r)
    };
    for _ in 0..3 {
        let step = (normal_cdf(z) - p) / normal_pdf(z);
        if !step.is_finite() {
            break;
        }
        z -= step / (1.0 + z * step / 2.0);
    }
    Ok(z)
}

fn norm_dist(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (x, m, s) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    let cumulative = c.truth(&a[3])?;
    require(s > 0.0)?;
    let z = (x - m) / s;
    num(if cumulative {
        normal_cdf(z)
    } else {
        normal_pdf(z) / s
    })
}

fn norm_inv(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (p, m, s) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    require(s > 0.0)?;
    num(m + s * normal_quantile(p)?)
}

fn norm_s_dist(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let z = c.num(&a[0])?;
    num(if c.truth(&a[1])? {
        normal_cdf(z)
    } else {
        normal_pdf(z)
    })
}

fn normsdist(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(normal_cdf(c.num(&a[0])?))
}

fn norm_s_inv(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(normal_quantile(c.num(&a[0])?)?)
}

fn phi(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(normal_pdf(c.num(&a[0])?))
}

fn gauss(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(0.5 * erf(c.num(&a[0])? / SQRT_2))
}

fn lognormal(c: &EvalCtx, a: &[Operand], cumulative: bool) -> FnResult {
    let (x, m, s) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    require(x > 0.0 && s > 0.0)?;
    let z = (x.ln() - m) / s;
    num(if cumulative {
        normal_cdf(z)
    } else {
        normal_pdf(z) / (s * x)
    })
}

fn lognorm_dist(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let cumulative = c.truth(&a[3])?;
    lognormal(c, a, cumulative)
}

fn lognormdist(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    lognormal(c, a, true)
}

fn lognorm_inv(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (p, m, s) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    require(s > 0.0)?;
    num((m + s * normal_quantile(p)?).exp())
}

// ---- other continuous distributions ------------------------------------

fn expon_dist(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (x, rate) = (c.num(&a[0])?, c.num(&a[1])?);
    let cumulative = c.truth(&a[2])?;
    require(x >= 0.0 && rate > 0.0)?;
    num(if cumulative {
        -(-rate * x).exp_m1()
    } else {
        rate * (-rate * x).exp()
    })
}

fn weibull(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (x, shape, scale) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    let cumulative = c.truth(&a[3])?;
    require(x >= 0.0 && shape > 0.0 && scale > 0.0)?;
    let t = x / scale;
    let h = t.powf(shape);
    num(if cumulative {
        -(-h).exp_m1()
    } else {
        shape / scale * t.powf(shape - 1.0) * (-h).exp()
    })
}

fn gamma(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(gamma_of(c.num(&a[0])?)?)
}

fn gammaln(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    require(x > 0.0)?;
    num(ln_gamma(x))
}

/// The density of the unit-scale gamma distribution.
fn gamma_pdf(a: f64, x: f64) -> f64 {
    if x == 0.0 {
        return match a.partial_cmp(&1.0) {
            Some(std::cmp::Ordering::Less) => f64::INFINITY,
            Some(std::cmp::Ordering::Equal) => 1.0,
            _ => 0.0,
        };
    }
    poisson_pmf(a, x) * a / x
}

fn gamma_dist(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (x, shape, scale) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    let cumulative = c.truth(&a[3])?;
    require(x >= 0.0 && shape > 0.0 && scale > 0.0)?;
    let x = x / scale;
    num(if cumulative {
        gamma_tails(shape, x).0
    } else {
        gamma_pdf(shape, x) / scale
    })
}

fn gamma_inv(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (p, shape, scale) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    require((0.0..=1.0).contains(&p) && shape > 0.0 && scale > 0.0)?;
    num(gamma_quantile(p, 1.0 - p, shape) * scale)
}

/// The optional lower and upper bounds of a beta distribution.
fn bounds(c: &EvalCtx, a: &[Operand], i: usize) -> Result<(f64, f64), ErrorKind> {
    let (lo, hi) = (c.num_or(a, i, 0.0)?, c.num_or(a, i + 1, 1.0)?);
    require(lo < hi)?;
    Ok((lo, hi))
}

fn beta(c: &EvalCtx, a: &[Operand], cumulative: bool, bounds_at: usize) -> FnResult {
    let (x, p, q) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    let (lo, hi) = bounds(c, a, bounds_at)?;
    require(p > 0.0 && q > 0.0 && x >= lo && x <= hi)?;
    let width = hi - lo;
    let (t, u) = ((x - lo) / width, (hi - x) / width);
    if cumulative {
        return num(beta_tails(p, q, t, u).0);
    }
    // At an end point only the shape parameter of that end matters.
    let edge = |near: f64, far: f64| match near.partial_cmp(&1.0) {
        Some(std::cmp::Ordering::Less) => f64::INFINITY,
        Some(std::cmp::Ordering::Equal) => far,
        _ => 0.0,
    };
    let density = if t == 0.0 {
        edge(p, q)
    } else if u == 0.0 {
        edge(q, p)
    } else {
        beta_front(p, q, t, u) / t / u
    };
    num(density / width)
}

fn beta_dist(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let cumulative = c.truth(&a[3])?;
    beta(c, a, cumulative, 4)
}

fn betadist(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    beta(c, a, true, 3)
}

fn beta_inv(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (prob, p, q) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    let (lo, hi) = bounds(c, a, 3)?;
    require(prob > 0.0 && prob <= 1.0 && p > 0.0 && q > 0.0)?;
    let x = 1.0 / (1.0 + (-beta_log_odds(prob, 1.0 - prob, p, q)).exp());
    num(lo + (hi - lo) * x)
}

/// Degrees of freedom: a whole number of at least one.
fn degrees(c: &EvalCtx, op: &Operand) -> Num {
    let df = c.num(op)?.trunc();
    require((1.0..=MAX_DF).contains(&df))?;
    Ok(df)
}

/// A probability argument from 0 to 1.
fn probability(c: &EvalCtx, op: &Operand) -> Num {
    let p = c.num(op)?;
    require((0.0..=1.0).contains(&p))?;
    Ok(p)
}

fn chisq_dist(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (x, df) = (c.num(&a[0])?, degrees(c, &a[1])?);
    let cumulative = c.truth(&a[2])?;
    require(x >= 0.0)?;
    num(if cumulative {
        gamma_tails(df / 2.0, x / 2.0).0
    } else {
        gamma_pdf(df / 2.0, x / 2.0) / 2.0
    })
}

fn chisq_dist_rt(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (x, df) = (c.num(&a[0])?, degrees(c, &a[1])?);
    require(x >= 0.0)?;
    num(gamma_tails(df / 2.0, x / 2.0).1)
}

fn chisq_inv(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (p, df) = (probability(c, &a[0])?, degrees(c, &a[1])?);
    num(2.0 * gamma_quantile(p, 1.0 - p, df / 2.0))
}

fn chisq_inv_rt(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (q, df) = (probability(c, &a[0])?, degrees(c, &a[1])?);
    num(2.0 * gamma_quantile(1.0 - q, q, df / 2.0))
}

/// The chance that Student's t is further from zero than `t`, on either side.
fn t_two_tails(t: f64, df: f64) -> f64 {
    let r = t * t / df;
    if r.is_infinite() {
        return 0.0;
    }
    beta_tails(df / 2.0, 0.5, 1.0 / (1.0 + r), r / (1.0 + r)).0
}

/// The chance that Student's t is above `t`.
fn t_upper(t: f64, df: f64) -> f64 {
    let tail = t_two_tails(t, df) / 2.0;
    if t >= 0.0 {
        tail
    } else {
        1.0 - tail
    }
}

fn t_pdf(t: f64, df: f64) -> f64 {
    let half = df / 2.0;
    let e = stirling_error(half + 0.5) - stirling_error(half) - deviance(half, half + 0.5);
    let l = (t * t / df).ln_1p();
    (e - (half + 0.5) * l).exp() / TAU.sqrt()
}

/// The positive t whose two tails together hold `p`; `q` is `1 - p`.
fn t_quantile(p: f64, q: f64, df: f64) -> f64 {
    (df * (-beta_log_odds(p, q, df / 2.0, 0.5)).exp()).sqrt()
}

fn t_dist(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (t, df) = (c.num(&a[0])?, degrees(c, &a[1])?);
    num(if c.truth(&a[2])? {
        t_upper(-t, df)
    } else {
        t_pdf(t, df)
    })
}

fn t_dist_rt(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (t, df) = (c.num(&a[0])?, degrees(c, &a[1])?);
    num(t_upper(t, df))
}

fn t_dist_2t(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (t, df) = (c.num(&a[0])?, degrees(c, &a[1])?);
    require(t >= 0.0)?;
    num(t_two_tails(t, df))
}

fn tdist(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (t, df, tails) = (c.num(&a[0])?, degrees(c, &a[1])?, c.num(&a[2])?.trunc());
    require(t >= 0.0 && (tails == 1.0 || tails == 2.0))?;
    num(t_two_tails(t, df) * tails / 2.0)
}

fn t_inv(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (p, df) = (c.num(&a[0])?, degrees(c, &a[1])?);
    require(p > 0.0 && p < 1.0)?;
    let both = 2.0 * p.min(1.0 - p);
    let t = t_quantile(both, 1.0 - both, df);
    num(if p < 0.5 { -t } else { t })
}

fn t_inv_2t(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (p, df) = (c.num(&a[0])?, degrees(c, &a[1])?);
    require(p > 0.0 && p <= 1.0)?;
    num(t_quantile(p, 1.0 - p, df))
}

/// Where a value of F falls on the matching beta distribution: `x` and `1 - x`.
fn f_to_beta(f: f64, d1: f64, d2: f64) -> (f64, f64) {
    let r = d1 / d2 * f;
    if r.is_infinite() {
        (1.0, 0.0)
    } else {
        (r / (1.0 + r), 1.0 / (1.0 + r))
    }
}

fn f_dist(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (f, d1, d2) = (c.num(&a[0])?, degrees(c, &a[1])?, degrees(c, &a[2])?);
    let cumulative = c.truth(&a[3])?;
    require(f >= 0.0)?;
    let (x, y) = f_to_beta(f, d1, d2);
    if cumulative {
        return num(beta_tails(d1 / 2.0, d2 / 2.0, x, y).0);
    }
    if f == 0.0 {
        return num(if d1 < 2.0 {
            f64::INFINITY
        } else if d1 == 2.0 {
            1.0
        } else {
            0.0
        });
    }
    num(beta_front(d1 / 2.0, d2 / 2.0, x, y) / f)
}

fn f_dist_rt(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (f, d1, d2) = (c.num(&a[0])?, degrees(c, &a[1])?, degrees(c, &a[2])?);
    require(f >= 0.0)?;
    let (x, y) = f_to_beta(f, d1, d2);
    num(beta_tails(d1 / 2.0, d2 / 2.0, x, y).1)
}

fn f_quantile(p: f64, q: f64, d1: f64, d2: f64) -> f64 {
    d2 / d1 * beta_log_odds(p, q, d1 / 2.0, d2 / 2.0).exp()
}

fn f_inv(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (p, d1, d2) = (
        probability(c, &a[0])?,
        degrees(c, &a[1])?,
        degrees(c, &a[2])?,
    );
    num(f_quantile(p, 1.0 - p, d1, d2))
}

fn f_inv_rt(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (q, d1, d2) = (
        probability(c, &a[0])?,
        degrees(c, &a[1])?,
        degrees(c, &a[2])?,
    );
    num(f_quantile(1.0 - q, q, d1, d2))
}

// ---- discrete distributions --------------------------------------------

fn poisson(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (x, m) = (c.num(&a[0])?.trunc(), c.num(&a[1])?);
    let cumulative = c.truth(&a[2])?;
    require(x >= 0.0 && m >= 0.0)?;
    num(if cumulative {
        gamma_tails(x + 1.0, m).1
    } else {
        poisson_pmf(x, m)
    })
}

/// The chance of at most `k` successes in `n` trials.
fn binomial_cdf(k: f64, n: f64, p: f64) -> f64 {
    if k >= n {
        1.0
    } else {
        beta_tails(n - k, k + 1.0, 1.0 - p, p).0
    }
}

fn binom_dist(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (k, n) = (c.num(&a[0])?.trunc(), c.num(&a[1])?.trunc());
    let p = probability(c, &a[2])?;
    let cumulative = c.truth(&a[3])?;
    require(k >= 0.0 && k <= n)?;
    num(if cumulative {
        binomial_cdf(k, n, p)
    } else {
        binomial_pmf(k, n, p, 1.0 - p)
    })
}

fn binom_inv(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let n = c.num(&a[0])?.trunc();
    let (p, alpha) = (probability(c, &a[1])?, probability(c, &a[2])?);
    require(n >= 0.0)?;
    if p == 0.0 || alpha == 0.0 {
        return num(0.0);
    }
    if alpha == 1.0 {
        return num(n);
    }
    // The smallest count that reaches `alpha`, give or take rounding error.
    let goal = alpha * (1.0 - 1e-14);
    let (mut lo, mut hi) = (0.0, n);
    while lo < hi {
        let mid = ((lo + hi) / 2.0f64).floor();
        if binomial_cdf(mid, n, p) >= goal {
            hi = mid;
        } else {
            lo = mid + 1.0;
        }
    }
    num(lo)
}

fn negbinom_dist(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (failures, successes) = (c.num(&a[0])?.trunc(), c.num(&a[1])?.trunc());
    let p = probability(c, &a[2])?;
    let cumulative = c.truth(&a[3])?;
    require(failures >= 0.0 && successes >= 1.0)?;
    if cumulative {
        return num(beta_tails(successes, failures + 1.0, p, 1.0 - p).0);
    }
    let trials = failures + successes;
    num(successes / trials * binomial_pmf(successes, trials, p, 1.0 - p))
}

fn hypgeom_dist(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (x, drawn) = (c.num(&a[0])?.trunc(), c.num(&a[1])?.trunc());
    let (marked, total) = (c.num(&a[2])?.trunc(), c.num(&a[3])?.trunc());
    let cumulative = c.truth(&a[4])?;
    require(drawn > 0.0 && drawn <= total && marked > 0.0 && marked <= total)?;
    let least = (drawn + marked - total).max(0.0);
    let most = drawn.min(marked);
    require(x >= least && x <= most)?;
    let share = drawn / total;
    let rest = (total - drawn) / total;
    let pmf = |k: f64| {
        binomial_pmf(k, marked, share, rest) * binomial_pmf(drawn - k, total - marked, share, rest)
            / binomial_pmf(drawn, total, share, rest)
    };
    if !cumulative {
        return num(pmf(x));
    }
    // Add up the terms on the side of `x` away from the mean, each from
    // its neighbour, until they stop mattering.
    let upper = x > drawn * marked / total;
    let mut k = if upper { x + 1.0 } else { x };
    let mut sum = 0.0;
    if k <= most {
        let mut term = pmf(k);
        while term > sum * EPS {
            sum += term;
            if upper {
                term *=
                    (marked - k) * (drawn - k) / ((k + 1.0) * (total - marked - drawn + k + 1.0));
                k += 1.0;
            } else {
                term *= k * (total - marked - drawn + k) / ((marked - k + 1.0) * (drawn - k + 1.0));
                k -= 1.0;
            }
        }
    }
    num(if upper { 1.0 - sum } else { sum.min(1.0) })
}

// ---- tests and intervals -----------------------------------------------

/// The arguments the confidence intervals share: alpha, spread and size.
fn interval_args(c: &EvalCtx, a: &[Operand]) -> Result<(f64, f64, f64), ErrorKind> {
    let (alpha, sd, size) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?.trunc());
    require(alpha > 0.0 && alpha < 1.0 && sd > 0.0 && size >= 1.0)?;
    Ok((alpha, sd, size))
}

fn confidence_norm(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (alpha, sd, size) = interval_args(c, a)?;
    num(-normal_quantile(alpha / 2.0)? * sd / size.sqrt())
}

fn confidence_t(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (alpha, sd, size) = interval_args(c, a)?;
    if size == 1.0 {
        return Err(ErrorKind::Div0);
    }
    num(t_quantile(alpha, 1.0 - alpha, size - 1.0) * sd / size.sqrt())
}

fn z_test(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let xs = c.numbers(&a[0..1], Agg::Numbers)?;
    let x = c.num(&a[1])?;
    if xs.is_empty() {
        return Err(ErrorKind::NA);
    }
    let sigma = match c.opt(a, 2) {
        Some(op) => {
            let sigma = c.num(op)?;
            require(sigma > 0.0)?;
            sigma
        }
        None => variance(&xs, true)?.sqrt(),
    };
    if sigma == 0.0 {
        return Err(ErrorKind::Div0);
    }
    let z = (mean(&xs)? - x) / (sigma / (xs.len() as f64).sqrt());
    num(normal_cdf(-z))
}

fn prob(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let pairs = number_pairs(c, &a[0], &a[1])?;
    let lower = c.num(&a[2])?;
    let upper = c.num_or(a, 3, lower)?;
    require(pairs.iter().all(|(_, p)| (0.0..=1.0).contains(p)))?;
    require((pairs.iter().map(|(_, p)| p).sum::<f64>() - 1.0).abs() < 1e-9)?;
    num(pairs
        .iter()
        .filter(|(x, _)| *x >= lower && *x <= upper)
        .map(|(_, p)| p)
        .sum())
}

pub(crate) static FUNCS: &[FuncSpec] = &[
    func!(
        "NORM.DIST",
        4,
        4,
        NONE,
        XLFN,
        Statistical,
        norm_dist,
        "NORM.DIST(x, mean, standard_dev, cumulative)",
        "Gives the normal distribution's probability up to a value, or its density there."
    ),
    func!(
        "NORMDIST",
        4,
        4,
        NONE,
        0,
        Statistical,
        norm_dist,
        "NORMDIST(x, mean, standard_dev, cumulative)",
        "Gives the normal distribution's probability up to a value, or its density there."
    ),
    func!(
        "NORM.INV",
        3,
        3,
        NONE,
        XLFN,
        Statistical,
        norm_inv,
        "NORM.INV(probability, mean, standard_dev)",
        "Finds the value below which a normal variable falls with a given probability."
    ),
    func!(
        "NORMINV",
        3,
        3,
        NONE,
        0,
        Statistical,
        norm_inv,
        "NORMINV(probability, mean, standard_dev)",
        "Finds the value below which a normal variable falls with a given probability."
    ),
    func!(
        "NORM.S.DIST",
        2,
        2,
        NONE,
        XLFN,
        Statistical,
        norm_s_dist,
        "NORM.S.DIST(z, cumulative)",
        "Gives the standard normal probability up to z, or the density at z."
    ),
    func!(
        "NORMSDIST",
        1,
        1,
        NONE,
        0,
        Statistical,
        normsdist,
        "NORMSDIST(z)",
        "Gives the standard normal probability up to z."
    ),
    func!(
        "NORM.S.INV",
        1,
        1,
        NONE,
        XLFN,
        Statistical,
        norm_s_inv,
        "NORM.S.INV(probability)",
        "Finds the z-score that has a given probability below it."
    ),
    func!(
        "NORMSINV",
        1,
        1,
        NONE,
        0,
        Statistical,
        norm_s_inv,
        "NORMSINV(probability)",
        "Finds the z-score that has a given probability below it."
    ),
    func!(
        "PHI",
        1,
        1,
        NONE,
        XLFN,
        Statistical,
        phi,
        "PHI(x)",
        "Gives the height of the standard normal curve."
    ),
    func!(
        "GAUSS",
        1,
        1,
        NONE,
        XLFN,
        Statistical,
        gauss,
        "GAUSS(z)",
        "Gives the standard normal probability between the mean and z."
    ),
    func!(
        "LOGNORM.DIST",
        4,
        4,
        NONE,
        XLFN,
        Statistical,
        lognorm_dist,
        "LOGNORM.DIST(x, mean, standard_dev, cumulative)",
        "Gives the probability or density of a variable whose logarithm is normal."
    ),
    func!(
        "LOGNORMDIST",
        3,
        3,
        NONE,
        0,
        Statistical,
        lognormdist,
        "LOGNORMDIST(x, mean, standard_dev)",
        "Gives the probability up to a value for a variable whose logarithm is normal."
    ),
    func!(
        "LOGNORM.INV",
        3,
        3,
        NONE,
        XLFN,
        Statistical,
        lognorm_inv,
        "LOGNORM.INV(probability, mean, standard_dev)",
        "Finds the value a lognormal variable stays below with a given probability."
    ),
    func!(
        "LOGINV",
        3,
        3,
        NONE,
        0,
        Statistical,
        lognorm_inv,
        "LOGINV(probability, mean, standard_dev)",
        "Finds the value a lognormal variable stays below with a given probability."
    ),
    func!(
        "EXPON.DIST",
        3,
        3,
        NONE,
        XLFN,
        Statistical,
        expon_dist,
        "EXPON.DIST(x, lambda, cumulative)",
        "Gives the probability or density of a waiting time with a constant event rate."
    ),
    func!(
        "EXPONDIST",
        3,
        3,
        NONE,
        0,
        Statistical,
        expon_dist,
        "EXPONDIST(x, lambda, cumulative)",
        "Gives the probability or density of a waiting time with a constant event rate."
    ),
    func!(
        "POISSON.DIST",
        3,
        3,
        NONE,
        XLFN,
        Statistical,
        poisson,
        "POISSON.DIST(x, mean, cumulative)",
        "Gives the chance of seeing exactly, or at most, x events when the mean is known."
    ),
    func!(
        "POISSON",
        3,
        3,
        NONE,
        0,
        Statistical,
        poisson,
        "POISSON(x, mean, cumulative)",
        "Gives the chance of seeing exactly, or at most, x events when the mean is known."
    ),
    func!(
        "BINOM.DIST",
        4,
        4,
        NONE,
        XLFN,
        Statistical,
        binom_dist,
        "BINOM.DIST(number_s, trials, probability_s, cumulative)",
        "Gives the chance of exactly, or at most, a number of successes in fixed trials."
    ),
    func!(
        "BINOMDIST",
        4,
        4,
        NONE,
        0,
        Statistical,
        binom_dist,
        "BINOMDIST(number_s, trials, probability_s, cumulative)",
        "Gives the chance of exactly, or at most, a number of successes in fixed trials."
    ),
    func!(
        "BINOM.INV",
        3,
        3,
        NONE,
        XLFN,
        Statistical,
        binom_inv,
        "BINOM.INV(trials, probability_s, alpha)",
        "Finds the fewest successes whose cumulative probability reaches alpha."
    ),
    func!(
        "CRITBINOM",
        3,
        3,
        NONE,
        0,
        Statistical,
        binom_inv,
        "CRITBINOM(trials, probability_s, alpha)",
        "Finds the fewest successes whose cumulative probability reaches alpha."
    ),
    func!(
        "NEGBINOM.DIST",
        4,
        4,
        NONE,
        XLFN,
        Statistical,
        negbinom_dist,
        "NEGBINOM.DIST(number_f, number_s, probability_s, cumulative)",
        "Gives the chance of a number of failures before a set number of successes."
    ),
    func!(
        "HYPGEOM.DIST",
        5,
        5,
        NONE,
        XLFN,
        Statistical,
        hypgeom_dist,
        "HYPGEOM.DIST(sample_s, number_sample, population_s, number_pop, cumulative)",
        "Gives the chance of a number of successes when drawing without replacement."
    ),
    func!(
        "WEIBULL.DIST",
        4,
        4,
        NONE,
        XLFN,
        Statistical,
        weibull,
        "WEIBULL.DIST(x, alpha, beta, cumulative)",
        "Gives the probability or density of the Weibull distribution, often used for lifetimes."
    ),
    func!(
        "WEIBULL",
        4,
        4,
        NONE,
        0,
        Statistical,
        weibull,
        "WEIBULL(x, alpha, beta, cumulative)",
        "Gives the probability or density of the Weibull distribution, often used for lifetimes."
    ),
    func!(
        "GAMMA",
        1,
        1,
        NONE,
        XLFN,
        Statistical,
        gamma,
        "GAMMA(number)",
        "Gives the gamma function, which extends the factorial to all numbers."
    ),
    func!(
        "GAMMALN",
        1,
        1,
        NONE,
        0,
        Statistical,
        gammaln,
        "GAMMALN(x)",
        "Gives the natural logarithm of the gamma function."
    ),
    func!(
        "GAMMALN.PRECISE",
        1,
        1,
        NONE,
        XLFN,
        Statistical,
        gammaln,
        "GAMMALN.PRECISE(x)",
        "Gives the natural logarithm of the gamma function."
    ),
    func!(
        "GAMMA.DIST",
        4,
        4,
        NONE,
        XLFN,
        Statistical,
        gamma_dist,
        "GAMMA.DIST(x, alpha, beta, cumulative)",
        "Gives the probability or density of the gamma distribution."
    ),
    func!(
        "GAMMADIST",
        4,
        4,
        NONE,
        0,
        Statistical,
        gamma_dist,
        "GAMMADIST(x, alpha, beta, cumulative)",
        "Gives the probability or density of the gamma distribution."
    ),
    func!(
        "GAMMA.INV",
        3,
        3,
        NONE,
        XLFN,
        Statistical,
        gamma_inv,
        "GAMMA.INV(probability, alpha, beta)",
        "Finds the value a gamma variable stays below with a given probability."
    ),
    func!(
        "GAMMAINV",
        3,
        3,
        NONE,
        0,
        Statistical,
        gamma_inv,
        "GAMMAINV(probability, alpha, beta)",
        "Finds the value a gamma variable stays below with a given probability."
    ),
    func!(
        "BETA.DIST",
        4,
        6,
        NONE,
        XLFN,
        Statistical,
        beta_dist,
        "BETA.DIST(x, alpha, beta, cumulative, [A], [B])",
        "Gives the probability or density of the beta distribution between two bounds."
    ),
    func!(
        "BETADIST",
        3,
        5,
        NONE,
        0,
        Statistical,
        betadist,
        "BETADIST(x, alpha, beta, [A], [B])",
        "Gives the probability up to a value for the beta distribution between two bounds."
    ),
    func!(
        "BETA.INV",
        3,
        5,
        NONE,
        XLFN,
        Statistical,
        beta_inv,
        "BETA.INV(probability, alpha, beta, [A], [B])",
        "Finds the value a beta variable stays below with a given probability."
    ),
    func!(
        "BETAINV",
        3,
        5,
        NONE,
        0,
        Statistical,
        beta_inv,
        "BETAINV(probability, alpha, beta, [A], [B])",
        "Finds the value a beta variable stays below with a given probability."
    ),
    func!(
        "CHISQ.DIST",
        3,
        3,
        NONE,
        XLFN,
        Statistical,
        chisq_dist,
        "CHISQ.DIST(x, deg_freedom, cumulative)",
        "Gives the lower-tail probability or the density of the chi-squared distribution."
    ),
    func!(
        "CHISQ.DIST.RT",
        2,
        2,
        NONE,
        XLFN,
        Statistical,
        chisq_dist_rt,
        "CHISQ.DIST.RT(x, deg_freedom)",
        "Gives the chance that a chi-squared variable exceeds a value."
    ),
    func!(
        "CHIDIST",
        2,
        2,
        NONE,
        0,
        Statistical,
        chisq_dist_rt,
        "CHIDIST(x, deg_freedom)",
        "Gives the chance that a chi-squared variable exceeds a value."
    ),
    func!(
        "CHISQ.INV",
        2,
        2,
        NONE,
        XLFN,
        Statistical,
        chisq_inv,
        "CHISQ.INV(probability, deg_freedom)",
        "Finds the value a chi-squared variable stays below with a given probability."
    ),
    func!(
        "CHISQ.INV.RT",
        2,
        2,
        NONE,
        XLFN,
        Statistical,
        chisq_inv_rt,
        "CHISQ.INV.RT(probability, deg_freedom)",
        "Finds the value a chi-squared variable exceeds with a given probability."
    ),
    func!(
        "CHIINV",
        2,
        2,
        NONE,
        0,
        Statistical,
        chisq_inv_rt,
        "CHIINV(probability, deg_freedom)",
        "Finds the value a chi-squared variable exceeds with a given probability."
    ),
    func!(
        "T.DIST",
        3,
        3,
        NONE,
        XLFN,
        Statistical,
        t_dist,
        "T.DIST(x, deg_freedom, cumulative)",
        "Gives the lower-tail probability or the density of Student's t-distribution."
    ),
    func!(
        "T.DIST.RT",
        2,
        2,
        NONE,
        XLFN,
        Statistical,
        t_dist_rt,
        "T.DIST.RT(x, deg_freedom)",
        "Gives the chance that Student's t exceeds a value."
    ),
    func!(
        "T.DIST.2T",
        2,
        2,
        NONE,
        XLFN,
        Statistical,
        t_dist_2t,
        "T.DIST.2T(x, deg_freedom)",
        "Gives the chance that Student's t is further from zero than a value."
    ),
    func!(
        "TDIST",
        3,
        3,
        NONE,
        0,
        Statistical,
        tdist,
        "TDIST(x, deg_freedom, tails)",
        "Gives the probability in one or both tails of Student's t-distribution."
    ),
    func!(
        "T.INV",
        2,
        2,
        NONE,
        XLFN,
        Statistical,
        t_inv,
        "T.INV(probability, deg_freedom)",
        "Finds the value Student's t stays below with a given probability."
    ),
    func!(
        "T.INV.2T",
        2,
        2,
        NONE,
        XLFN,
        Statistical,
        t_inv_2t,
        "T.INV.2T(probability, deg_freedom)",
        "Finds the distance from zero that Student's t exceeds with a given probability."
    ),
    func!(
        "TINV",
        2,
        2,
        NONE,
        0,
        Statistical,
        t_inv_2t,
        "TINV(probability, deg_freedom)",
        "Finds the distance from zero that Student's t exceeds with a given probability."
    ),
    func!(
        "F.DIST",
        4,
        4,
        NONE,
        XLFN,
        Statistical,
        f_dist,
        "F.DIST(x, deg_freedom1, deg_freedom2, cumulative)",
        "Gives the lower-tail probability or the density of the F-distribution."
    ),
    func!(
        "F.DIST.RT",
        3,
        3,
        NONE,
        XLFN,
        Statistical,
        f_dist_rt,
        "F.DIST.RT(x, deg_freedom1, deg_freedom2)",
        "Gives the chance that an F variable exceeds a value."
    ),
    func!(
        "FDIST",
        3,
        3,
        NONE,
        0,
        Statistical,
        f_dist_rt,
        "FDIST(x, deg_freedom1, deg_freedom2)",
        "Gives the chance that an F variable exceeds a value."
    ),
    func!(
        "F.INV",
        3,
        3,
        NONE,
        XLFN,
        Statistical,
        f_inv,
        "F.INV(probability, deg_freedom1, deg_freedom2)",
        "Finds the value an F variable stays below with a given probability."
    ),
    func!(
        "F.INV.RT",
        3,
        3,
        NONE,
        XLFN,
        Statistical,
        f_inv_rt,
        "F.INV.RT(probability, deg_freedom1, deg_freedom2)",
        "Finds the value an F variable exceeds with a given probability."
    ),
    func!(
        "FINV",
        3,
        3,
        NONE,
        0,
        Statistical,
        f_inv_rt,
        "FINV(probability, deg_freedom1, deg_freedom2)",
        "Finds the value an F variable exceeds with a given probability."
    ),
    func!(
        "CONFIDENCE",
        3,
        3,
        NONE,
        0,
        Statistical,
        confidence_norm,
        "CONFIDENCE(alpha, standard_dev, size)",
        "Gives the margin of error of a mean when the spread is known."
    ),
    func!(
        "CONFIDENCE.NORM",
        3,
        3,
        NONE,
        XLFN,
        Statistical,
        confidence_norm,
        "CONFIDENCE.NORM(alpha, standard_dev, size)",
        "Gives the margin of error of a mean when the spread is known."
    ),
    func!(
        "CONFIDENCE.T",
        3,
        3,
        NONE,
        XLFN,
        Statistical,
        confidence_t,
        "CONFIDENCE.T(alpha, standard_dev, size)",
        "Gives the margin of error of a mean when the spread is estimated from the sample."
    ),
    func!(
        "Z.TEST",
        2,
        3,
        arg(0),
        XLFN,
        Statistical,
        z_test,
        "Z.TEST(array, x, [sigma])",
        "Gives the chance of a sample mean this high if the true mean were x."
    ),
    func!(
        "ZTEST",
        2,
        3,
        arg(0),
        0,
        Statistical,
        z_test,
        "ZTEST(array, x, [sigma])",
        "Gives the chance of a sample mean this high if the true mean were x."
    ),
    func!(
        "PROB",
        3,
        4,
        arg(0) | arg(1),
        0,
        Statistical,
        prob,
        "PROB(x_range, prob_range, lower_limit, [upper_limit])",
        "Adds the probabilities of the outcomes that lie between two limits."
    ),
];
