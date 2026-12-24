//! Loans, investments, depreciation and interest-rate conversions.
//!
//! Money received is positive and money paid out is negative throughout.

use super::{arg, func, num, Agg, EvalCtx, FnResult, FuncSpec, Operand, ALL, NONE, VAR, XLFN};
use crate::numfmt::round_half_away;
use crate::value::ErrorKind;

type Num = Result<f64, ErrorKind>;

/// `(1 + rate)^n - 1`, accurate for small rates too.
fn growth_less_one(rate: f64, n: f64) -> f64 {
    if rate > -1.0 {
        (n * rate.ln_1p()).exp_m1()
    } else {
        (1.0 + rate).powf(n) - 1.0
    }
}

/// The value of one unit paid in each of `n` periods, as of the first
/// period, before allowing for payments at the start of the period.
fn annuity(rate: f64, n: f64) -> f64 {
    if rate == 0.0 {
        n
    } else {
        -growth_less_one(rate, -n) / rate
    }
}

/// 1 when payments fall at the start of each period, otherwise 0.
fn due(c: &EvalCtx, a: &[Operand], i: usize) -> Num {
    Ok(if c.num_or(a, i, 0.0)? != 0.0 {
        1.0
    } else {
        0.0
    })
}

fn fv_of(rate: f64, n: f64, pmt: f64, pv: f64, due: f64) -> f64 {
    if rate == 0.0 {
        return -(pv + pmt * n);
    }
    let m = growth_less_one(rate, n);
    -(pv * (m + 1.0) + pmt * (1.0 + rate * due) * m / rate)
}

fn pv_of(rate: f64, n: f64, pmt: f64, fv: f64, due: f64) -> f64 {
    let discount = growth_less_one(rate, -n) + 1.0;
    -(fv * discount + pmt * (1.0 + rate * due) * annuity(rate, n))
}

fn pmt_of(rate: f64, n: f64, pv: f64, fv: f64, due: f64) -> Num {
    if n == 0.0 {
        return Err(ErrorKind::Num);
    }
    let discount = growth_less_one(rate, -n) + 1.0;
    Ok(-(pv + fv * discount) / ((1.0 + rate * due) * annuity(rate, n)))
}

/// The payment and its interest part for period `per`.
fn split_payment(c: &EvalCtx, a: &[Operand]) -> Result<(f64, f64), ErrorKind> {
    let (rate, per, n, pv) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?, c.num(&a[3])?);
    let (fv, due) = (c.num_or(a, 4, 0.0)?, due(c, a, 5)?);
    if per < 1.0 || per > n {
        return Err(ErrorKind::Num);
    }
    let pmt = pmt_of(rate, n, pv, fv, due)?;
    let interest = if due == 0.0 {
        fv_of(rate, per - 1.0, pmt, pv, 0.0) * rate
    } else if per == 1.0 {
        // The first payment is made before any interest has built up.
        0.0
    } else {
        fv_of(rate, per - 1.0, pmt, pv, 1.0) * rate / (1.0 + rate)
    };
    Ok((pmt, interest))
}

fn pmt(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (rate, n, pv) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    num(pmt_of(rate, n, pv, c.num_or(a, 3, 0.0)?, due(c, a, 4)?)?)
}

fn ipmt(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(split_payment(c, a)?.1)
}

fn ppmt(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (pmt, interest) = split_payment(c, a)?;
    num(pmt - interest)
}

fn fv(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (rate, n, pmt) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    num(fv_of(rate, n, pmt, c.num_or(a, 3, 0.0)?, due(c, a, 4)?))
}

fn pv(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (rate, n, pmt) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    num(pv_of(rate, n, pmt, c.num_or(a, 3, 0.0)?, due(c, a, 4)?))
}

fn nper(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (rate, pmt, pv) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    let (fv, due) = (c.num_or(a, 3, 0.0)?, due(c, a, 4)?);
    if rate == 0.0 {
        return num(-(pv + fv) / pmt);
    }
    if rate <= -1.0 {
        return Err(ErrorKind::Num);
    }
    let perpetual = pmt * (1.0 + rate * due) / rate;
    num(((perpetual - fv) / (perpetual + pv)).ln() / rate.ln_1p())
}

/// A present-value equation at some rate.
struct Residual {
    value: f64,
    slope: f64,
    /// The sum of the magnitudes of the terms, to judge `value` against.
    scale: f64,
}

/// Finds a rate above -100% at which `f` is zero: Newton's method from the
/// guess, then a search for a change of sign if that does not settle.
fn solve_rate(guess: f64, f: impl Fn(f64) -> Residual) -> Num {
    if guess <= -1.0 {
        return Err(ErrorKind::Num);
    }
    let mut r = guess;
    for _ in 0..60 {
        let e = f(r);
        let step = e.value / e.slope;
        if e.value == 0.0 && e.scale > 0.0 {
            return Ok(r);
        }
        if !step.is_finite() {
            break;
        }
        let next = if r - step > -1.0 {
            r - step
        } else {
            (r - 1.0) / 2.0
        };
        let moved = (next - r).abs();
        r = next;
        if moved <= 1e-11 * (1.0 + r.abs()) {
            let e = f(r);
            if e.value.abs() <= 1e-8 * e.scale {
                return Ok(r);
            }
            break;
        }
    }
    // Walk outwards from the guess in steps of ln(1 + rate).
    const STEP: f64 = 0.05;
    let at = |u: f64| f(u.exp_m1()).value;
    let start = guess.ln_1p();
    for k in 0..200 {
        let k = f64::from(k);
        for (p, q) in [
            (start + k * STEP, start + (k + 1.0) * STEP),
            (start - (k + 1.0) * STEP, start - k * STEP),
        ] {
            let (fp, fq) = (at(p), at(q));
            if fp.is_finite() && fq.is_finite() && fp * fq <= 0.0 && fp != fq {
                let (mut lo, mut hi) = (p, q);
                for _ in 0..80 {
                    let mid = (lo + hi) / 2.0;
                    if (at(mid) > 0.0) == (fp > 0.0) {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                return Ok(((lo + hi) / 2.0).exp_m1());
            }
        }
    }
    Err(ErrorKind::Num)
}

fn rate(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (n, pmt, pv) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    let (fv, due, guess) = (c.num_or(a, 3, 0.0)?, due(c, a, 4)?, c.num_or(a, 5, 0.1)?);
    if n <= 0.0 {
        return Err(ErrorKind::Num);
    }
    num(solve_rate(guess, |r| {
        let discount = growth_less_one(r, -n) + 1.0;
        let d_discount = -n * discount / (1.0 + r);
        let factor = annuity(r, n);
        let d_factor = if r.abs() < 1e-6 {
            -n * (n + 1.0) / 2.0
        } else {
            (-d_discount - factor) / r
        };
        let paid = pmt * (1.0 + r * due) * factor;
        Residual {
            value: pv + paid + fv * discount,
            slope: pmt * (due * factor + (1.0 + r * due) * d_factor) + fv * d_discount,
            scale: pv.abs() + paid.abs() + (fv * discount).abs(),
        }
    })?)
}

fn npv(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let rate = c.num(&a[0])?;
    if rate == -1.0 {
        return Err(ErrorKind::Div0);
    }
    let (mut total, mut factor) = (0.0, 1.0);
    c.visit_numbers(&a[1..], Agg::Numbers, &mut |x| {
        factor /= 1.0 + rate;
        total += x * factor;
    })?;
    num(total)
}

/// The rate at which cash flows, given as (time in periods, amount), net to zero.
fn internal_rate(flows: &[(f64, f64)], guess: f64) -> FnResult {
    if !flows.iter().any(|f| f.1 > 0.0) || !flows.iter().any(|f| f.1 < 0.0) {
        return Err(ErrorKind::Num);
    }
    num(solve_rate(guess, |r| {
        let mut e = Residual {
            value: 0.0,
            slope: 0.0,
            scale: 0.0,
        };
        for (t, amount) in flows {
            let present = amount * (1.0 + r).powf(-t);
            e.value += present;
            e.slope -= t * present / (1.0 + r);
            e.scale += present.abs();
        }
        e
    })?)
}

fn irr(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let values = c.numbers(&a[0..1], Agg::Numbers)?;
    let guess = c.num_or(a, 1, 0.1)?;
    let flows: Vec<(f64, f64)> = values
        .into_iter()
        .enumerate()
        .map(|(i, v)| (i as f64, v))
        .collect();
    internal_rate(&flows, guess)
}

/// Dated cash flows as (years since the first date, amount).
fn dated_flows(
    c: &EvalCtx,
    values: &Operand,
    dates: &Operand,
) -> Result<Vec<(f64, f64)>, ErrorKind> {
    let values = c.numbers(std::slice::from_ref(values), Agg::Numbers)?;
    let dates = c.numbers(std::slice::from_ref(dates), Agg::Numbers)?;
    if values.is_empty() || values.len() != dates.len() {
        return Err(ErrorKind::Num);
    }
    let first = dates[0].trunc();
    if first < 0.0 || dates.iter().any(|d| d.trunc() < first) {
        return Err(ErrorKind::Num);
    }
    Ok(dates
        .iter()
        .zip(values)
        .map(|(d, v)| ((d.trunc() - first) / 365.0, v))
        .collect())
}

fn xnpv(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let rate = c.num(&a[0])?;
    let flows = dated_flows(c, &a[1], &a[2])?;
    if rate <= -1.0 {
        return Err(ErrorKind::Num);
    }
    num(flows.iter().map(|(t, v)| v * (1.0 + rate).powf(-t)).sum())
}

fn xirr(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let flows = dated_flows(c, &a[0], &a[1])?;
    let guess = c.num_or(a, 2, 0.1)?;
    internal_rate(&flows, guess)
}

fn mirr(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let values = c.numbers(&a[0..1], Agg::Numbers)?;
    let (finance, reinvest) = (c.num(&a[1])?, c.num(&a[2])?);
    let last = values.len() as f64 - 1.0;
    let (mut spent, mut earned) = (0.0, 0.0);
    for (i, v) in values.iter().enumerate() {
        let t = i as f64;
        if *v < 0.0 {
            spent -= v * (1.0 + finance).powf(-t);
        } else {
            earned += v * (1.0 + reinvest).powf(last - t);
        }
    }
    if spent == 0.0 || earned == 0.0 {
        return Err(ErrorKind::Div0);
    }
    num((earned / spent).powf(1.0 / last) - 1.0)
}

fn sln(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (cost, salvage, life) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    if life == 0.0 {
        return Err(ErrorKind::Div0);
    }
    num((cost - salvage) / life)
}

fn syd(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (cost, salvage) = (c.num(&a[0])?, c.num(&a[1])?);
    let (life, per) = (c.num(&a[2])?, c.num(&a[3])?);
    if salvage < 0.0 || life <= 0.0 || per < 1.0 || per > life {
        return Err(ErrorKind::Num);
    }
    num((cost - salvage) * (life - per + 1.0) * 2.0 / (life * (life + 1.0)))
}

fn db(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (cost, salvage) = (c.num(&a[0])?, c.num(&a[1])?);
    let (life, period) = (c.num(&a[2])?, c.num(&a[3])?.trunc());
    let month = c.num_or(a, 4, 12.0)?.trunc();
    // A first year of less than twelve months leaves a remainder for one more year.
    let last = if month < 12.0 { life + 1.0 } else { life };
    if cost < 0.0
        || salvage < 0.0
        || life <= 0.0
        || !(1.0..=12.0).contains(&month)
        || period < 1.0
        || period > last
    {
        return Err(ErrorKind::Num);
    }
    if cost == 0.0 {
        return num(0.0);
    }
    let rate = round_half_away(1.0 - (salvage / cost).powf(1.0 / life), 3);
    let first = cost * rate * month / 12.0;
    if period == 1.0 {
        return num(first);
    }
    let full_year = (cost - first) * (1.0 - rate).powf(period - 2.0) * rate;
    num(if period > life {
        full_year * (12.0 - month) / 12.0
    } else {
        full_year
    })
}

fn ddb(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (cost, salvage) = (c.num(&a[0])?, c.num(&a[1])?);
    let (life, period) = (c.num(&a[2])?, c.num(&a[3])?);
    let factor = c.num_or(a, 4, 2.0)?;
    if cost < 0.0 || salvage < 0.0 || life <= 0.0 || period <= 0.0 || period > life || factor <= 0.0
    {
        return Err(ErrorKind::Num);
    }
    let rate = (factor / life).min(1.0);
    let book = cost * (1.0 - rate).powf((period - 1.0).max(0.0));
    // Never depreciate below the salvage value.
    num((book * rate).min(book - salvage).max(0.0))
}

fn effect(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (nominal, n) = (c.num(&a[0])?, c.num(&a[1])?.trunc());
    if nominal <= 0.0 || n < 1.0 {
        return Err(ErrorKind::Num);
    }
    num(growth_less_one(nominal / n, n))
}

fn nominal(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (effective, n) = (c.num(&a[0])?, c.num(&a[1])?.trunc());
    if effective <= 0.0 || n < 1.0 {
        return Err(ErrorKind::Num);
    }
    num(n * growth_less_one(effective, 1.0 / n))
}

/// Interest and principal paid over a run of periods.
fn cumulative(c: &EvalCtx, a: &[Operand]) -> Result<(f64, f64), ErrorKind> {
    let (rate, n, pv) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    let (start, end) = (c.num(&a[3])?.trunc(), c.num(&a[4])?.trunc());
    let due = c.num(&a[5])?.trunc();
    if rate <= 0.0
        || n <= 0.0
        || pv <= 0.0
        || start < 1.0
        || end < start
        || end > n
        || !(due == 0.0 || due == 1.0)
    {
        return Err(ErrorKind::Num);
    }
    // For payments at the end of the period, principal is the fall in the balance.
    let pmt = pmt_of(rate, n, pv, 0.0, 0.0)?;
    let interest = |from: f64| {
        if from > end {
            return 0.0;
        }
        let principal = fv_of(rate, from - 1.0, pmt, pv, 0.0) - fv_of(rate, end, pmt, pv, 0.0);
        (end - from + 1.0) * pmt - principal
    };
    // Paying at the start instead scales every payment and interest amount
    // down by one period's growth, and makes the first payment interest-free.
    let (payment, interest) = if due == 0.0 {
        (pmt, interest(start))
    } else {
        (pmt / (1.0 + rate), interest(start.max(2.0)) / (1.0 + rate))
    };
    Ok((interest, (end - start + 1.0) * payment - interest))
}

fn cumipmt(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(cumulative(c, a)?.0)
}

fn cumprinc(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(cumulative(c, a)?.1)
}

fn pduration(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (rate, pv, fv) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    if rate <= 0.0 || pv <= 0.0 || fv <= 0.0 {
        return Err(ErrorKind::Num);
    }
    num((fv / pv).ln() / rate.ln_1p())
}

fn rri(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (n, pv, fv) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?);
    if n <= 0.0 || pv == 0.0 {
        return Err(ErrorKind::Num);
    }
    num((fv / pv).powf(1.0 / n) - 1.0)
}

/// The denominator of a fractional price and the power of ten that makes
/// room for its numerator after the decimal point.
fn price_fraction(c: &EvalCtx, op: &Operand) -> Result<(f64, f64), ErrorKind> {
    let fraction = c.num(op)?.trunc();
    if fraction < 0.0 {
        return Err(ErrorKind::Num);
    }
    if fraction == 0.0 {
        return Err(ErrorKind::Div0);
    }
    let mut room = 1.0;
    while room < fraction {
        room *= 10.0;
    }
    Ok((fraction, room))
}

fn dollarde(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    let (fraction, room) = price_fraction(c, &a[1])?;
    let whole = x.trunc();
    num(whole + (x - whole) * room / fraction)
}

fn dollarfr(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    let (fraction, room) = price_fraction(c, &a[1])?;
    let whole = x.trunc();
    num(whole + (x - whole) * fraction / room)
}

fn fvschedule(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let mut total = c.num(&a[0])?;
    c.visit_numbers(&a[1..2], Agg::Numbers, &mut |r| total *= 1.0 + r)?;
    num(total)
}

fn ispmt(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (rate, per, n, pv) = (c.num(&a[0])?, c.num(&a[1])?, c.num(&a[2])?, c.num(&a[3])?);
    if n == 0.0 {
        return Err(ErrorKind::Div0);
    }
    num(pv * rate * (per / n - 1.0))
}

pub(crate) static FUNCS: &[FuncSpec] = &[
    func!("PMT", 3, 5, NONE, 0, Financial, pmt, "PMT(rate, nper, pv, [fv], [type])", "Gives the level payment that settles a loan or reaches a savings goal."),
    func!("IPMT", 4, 6, NONE, 0, Financial, ipmt, "IPMT(rate, per, nper, pv, [fv], [type])", "Gives the interest part of one loan payment."),
    func!("PPMT", 4, 6, NONE, 0, Financial, ppmt, "PPMT(rate, per, nper, pv, [fv], [type])", "Gives the part of one loan payment that reduces the debt."),
    func!("FV", 3, 5, NONE, 0, Financial, fv, "FV(rate, nper, pmt, [pv], [type])", "Gives what a balance and regular payments grow to."),
    func!("PV", 3, 5, NONE, 0, Financial, pv, "PV(rate, nper, pmt, [fv], [type])", "Gives what a series of future payments is worth today."),
    func!("NPER", 3, 5, NONE, 0, Financial, nper, "NPER(rate, pmt, pv, [fv], [type])", "Gives how many periods it takes to pay off a loan or reach a goal."),
    func!("RATE", 3, 6, NONE, 0, Financial, rate, "RATE(nper, pmt, pv, [fv], [type], [guess])", "Finds the interest rate per period of a loan or savings plan."),
    func!("NPV", 2, VAR, ALL ^ arg(0), 0, Financial, npv, "NPV(rate, value1, [value2], ...)", "Discounts evenly spaced cash flows, the first one period from now."),
    func!("IRR", 1, 2, arg(0), 0, Financial, irr, "IRR(values, [guess])", "Finds the rate at which evenly spaced cash flows break even."),
    func!("XNPV", 3, 3, arg(1) | arg(2), 0, Financial, xnpv, "XNPV(rate, values, dates)", "Discounts cash flows that fall on given dates."),
    func!("XIRR", 2, 3, arg(0) | arg(1), 0, Financial, xirr, "XIRR(values, dates, [guess])", "Finds the yearly rate at which dated cash flows break even."),
    func!("MIRR", 3, 3, arg(0), 0, Financial, mirr, "MIRR(values, finance_rate, reinvest_rate)", "Gives the rate of return when borrowing and reinvesting have their own rates."),
    func!("SLN", 3, 3, NONE, 0, Financial, sln, "SLN(cost, salvage, life)", "Gives one period's depreciation when the loss of value is spread evenly."),
    func!("SYD", 4, 4, NONE, 0, Financial, syd, "SYD(cost, salvage, life, per)", "Gives one period's depreciation by the sum-of-years'-digits method."),
    func!("DB", 4, 5, NONE, 0, Financial, db, "DB(cost, salvage, life, period, [month])", "Gives one year's depreciation at a fixed percentage of the remaining value."),
    func!("DDB", 4, 5, NONE, 0, Financial, ddb, "DDB(cost, salvage, life, period, [factor])", "Gives one period's depreciation at double, or another multiple of, the straight-line rate."),
    func!("EFFECT", 2, 2, NONE, 0, Financial, effect, "EFFECT(nominal_rate, npery)", "Turns a nominal yearly rate into the rate earned after compounding."),
    func!("NOMINAL", 2, 2, NONE, 0, Financial, nominal, "NOMINAL(effect_rate, npery)", "Turns an effective yearly rate into the nominal rate behind it."),
    func!("CUMIPMT", 6, 6, NONE, 0, Financial, cumipmt, "CUMIPMT(rate, nper, pv, start_period, end_period, type)", "Adds up the loan interest paid over a run of periods."),
    func!("CUMPRINC", 6, 6, NONE, 0, Financial, cumprinc, "CUMPRINC(rate, nper, pv, start_period, end_period, type)", "Adds up the loan principal repaid over a run of periods."),
    func!("PDURATION", 3, 3, NONE, XLFN, Financial, pduration, "PDURATION(rate, pv, fv)", "Gives how many periods an investment needs to grow to a target."),
    func!("RRI", 3, 3, NONE, XLFN, Financial, rri, "RRI(nper, pv, fv)", "Gives the steady growth rate that links two values."),
    func!("DOLLARDE", 2, 2, NONE, 0, Financial, dollarde, "DOLLARDE(fractional_dollar, fraction)", "Turns a price quoted in fractions, such as 1.02 for 1 2/16, into a decimal price."),
    func!("DOLLARFR", 2, 2, NONE, 0, Financial, dollarfr, "DOLLARFR(decimal_dollar, fraction)", "Turns a decimal price into one quoted in fractions."),
    func!("FVSCHEDULE", 2, 2, arg(1), 0, Financial, fvschedule, "FVSCHEDULE(principal, schedule)", "Grows an amount through a series of different interest rates."),
    func!("ISPMT", 4, 4, NONE, 0, Financial, ispmt, "ISPMT(rate, per, nper, pv)", "Gives one period's interest on a loan repaid in equal parts of principal."),
];
