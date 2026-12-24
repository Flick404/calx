//! Number bases, bit operations, the error function and unit conversion.

use std::f64::consts::PI;

use super::{func, num, text, EvalCtx, FnResult, FuncSpec, Operand, NONE, XLFN};
use crate::value::ErrorKind;

// ---- number bases ------------------------------------------------------

/// Numbers in base 2, 8 and 16 have at most this many digits; a number
/// that uses all of them and has its top bit set is negative.
const DIGITS: u32 = 10;

fn parse_radix(s: &str, radix: u32) -> Result<i64, ErrorKind> {
    let s = s.trim();
    if s.chars().count() > DIGITS as usize {
        return Err(ErrorKind::Num);
    }
    let mut n = 0i64;
    for ch in s.chars() {
        n = n * i64::from(radix) + i64::from(ch.to_digit(radix).ok_or(ErrorKind::Num)?);
    }
    let modulus = i64::from(radix).pow(DIGITS);
    Ok(if n >= modulus / 2 { n - modulus } else { n })
}

fn format_radix(n: i64, radix: u32, places: Option<f64>) -> FnResult {
    let modulus = i64::from(radix).pow(DIGITS);
    if n < -modulus / 2 || n >= modulus / 2 {
        return Err(ErrorKind::Num);
    }
    let width = match places {
        Some(p) if !(1.0..11.0).contains(&p) => return Err(ErrorKind::Num),
        Some(p) => p as usize,
        None => 0,
    };
    let mut rest = if n < 0 { n + modulus } else { n };
    let mut digits = Vec::new();
    loop {
        let d = (rest % i64::from(radix)) as u32;
        digits.push(
            std::char::from_digit(d, radix)
                .unwrap_or('0')
                .to_ascii_uppercase(),
        );
        rest /= i64::from(radix);
        if rest == 0 {
            break;
        }
    }
    // A negative number always shows all its digits, whatever `places` says.
    if n >= 0 && places.is_some() {
        if digits.len() > width {
            return Err(ErrorKind::Num);
        }
        digits.resize(width, '0');
    }
    text(digits.iter().rev().collect::<String>())
}

fn places(c: &EvalCtx, a: &[Operand]) -> Result<Option<f64>, ErrorKind> {
    c.opt(a, 1).map(|op| c.num(op)).transpose()
}

fn to_decimal<const FROM: u32>(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(parse_radix(&c.text(&a[0])?, FROM)? as f64)
}

fn from_decimal<const TO: u32>(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    // Out-of-range numbers saturate in the cast and are then rejected.
    let n = c.num(&a[0])?.trunc() as i64;
    format_radix(n, TO, places(c, a)?)
}

fn change_base<const FROM: u32, const TO: u32>(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let n = parse_radix(&c.text(&a[0])?, FROM)?;
    format_radix(n, TO, places(c, a)?)
}

// ---- bits --------------------------------------------------------------

/// Bit functions work on whole numbers below 2^48.
const BIT_LIMIT: f64 = 281_474_976_710_656.0;

fn bits(c: &EvalCtx, op: &Operand) -> Result<u64, ErrorKind> {
    let x = c.num(op)?;
    if !(0.0..BIT_LIMIT).contains(&x) || x.fract() != 0.0 {
        return Err(ErrorKind::Num);
    }
    Ok(x as u64)
}

fn bitand(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num((bits(c, &a[0])? & bits(c, &a[1])?) as f64)
}

fn bitor(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num((bits(c, &a[0])? | bits(c, &a[1])?) as f64)
}

fn bitxor(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num((bits(c, &a[0])? ^ bits(c, &a[1])?) as f64)
}

/// Shifts left by `by` bits, or right when `by` is negative.
fn shift(n: u64, by: f64) -> FnResult {
    if by.abs() > 53.0 {
        return Err(ErrorKind::Num);
    }
    let r = (n as f64 * by.exp2()).floor();
    if r >= BIT_LIMIT {
        return Err(ErrorKind::Num);
    }
    num(r)
}

fn bitlshift(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    shift(bits(c, &a[0])?, c.num(&a[1])?.trunc())
}

fn bitrshift(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    shift(bits(c, &a[0])?, -c.num(&a[1])?.trunc())
}

fn delta(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (x, y) = (c.num(&a[0])?, c.num_or(a, 1, 0.0)?);
    num(if x == y { 1.0 } else { 0.0 })
}

fn gestep(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let (x, step) = (c.num(&a[0])?, c.num_or(a, 1, 0.0)?);
    num(if x >= step { 1.0 } else { 0.0 })
}

// ---- error function ----------------------------------------------------

/// Where the series for `erf` hands over to the continued fraction for `erfc`.
const ERF_SPLIT: f64 = 1.5;

/// `erf(x)` by a series whose terms all have the same sign.
fn erf_series(x: f64) -> f64 {
    let (mut term, mut sum, mut n) = (x, x, 1.0);
    while term.abs() > sum.abs() * 1e-17 {
        term *= 2.0 * x * x / (2.0 * n + 1.0);
        sum += term;
        n += 1.0;
    }
    2.0 / PI.sqrt() * (-x * x).exp() * sum
}

/// `erfc(x)` for `x >= ERF_SPLIT`, by a continued fraction evaluated from
/// the inside out.
fn erfc_fraction(x: f64) -> f64 {
    let mut tail = x;
    for k in (1..=200).rev() {
        tail = x + f64::from(k) / 2.0 / tail;
    }
    (-x * x).exp() / (PI.sqrt() * tail)
}

pub(crate) fn erf(x: f64) -> f64 {
    if x.abs() < ERF_SPLIT {
        erf_series(x)
    } else {
        (1.0 - erfc_fraction(x.abs())).copysign(x)
    }
}

pub(crate) fn erfc(x: f64) -> f64 {
    if x >= ERF_SPLIT {
        erfc_fraction(x)
    } else {
        1.0 - erf(x)
    }
}

fn erf_fn(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let lower = c.num(&a[0])?;
    let Some(op) = c.opt(a, 1) else {
        return num(erf(lower));
    };
    let upper = c.num(op)?;
    // Far from zero erf is all but ±1, so subtract the tails instead.
    num(if lower > 0.5 && upper > 0.5 {
        erfc(lower) - erfc(upper)
    } else if lower < -0.5 && upper < -0.5 {
        erfc(-upper) - erfc(-lower)
    } else {
        erf(upper) - erf(lower)
    })
}

fn erfc_fn(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    num(erfc(c.num(&a[0])?))
}

// ---- units -------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Mass,
    Length,
    Time,
    Pressure,
    Force,
    Energy,
    Power,
    Magnetism,
    Temperature,
    Volume,
    Area,
    Speed,
    Information,
}

/// Which prefixes a unit accepts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Prefixes {
    None,
    Metric,
    MetricAndBinary,
}

use Prefixes::{Metric, MetricAndBinary};
const PLAIN: Prefixes = Prefixes::None;

const INCH: f64 = 0.0254;
const FOOT: f64 = 0.3048;
const MILE: f64 = 1609.344;
const SURVEY_FOOT: f64 = 1200.0 / 3937.0;
const POUND: f64 = 453.59237;
const POUND_FORCE: f64 = 4.4482216152605;
const GALLON: f64 = 0.003785411784;
const UK_GALLON: f64 = 0.00454609;

/// Symbol, kind, size in the base unit of its kind, accepted prefixes. The
/// base units are the gram, metre, second, pascal, newton, joule, watt,
/// tesla, cubic metre, square metre, metre per second and bit.
/// Temperatures are handled apart, and so are powers of lengths.
static UNITS: &[(&str, Kind, f64, Prefixes)] = &[
    ("g", Kind::Mass, 1.0, Metric),
    ("u", Kind::Mass, 1.66053906892e-24, Metric),
    ("grain", Kind::Mass, POUND / 7000.0, PLAIN),
    ("ozm", Kind::Mass, POUND / 16.0, PLAIN),
    ("lbm", Kind::Mass, POUND, PLAIN),
    ("stone", Kind::Mass, POUND * 14.0, PLAIN),
    ("sg", Kind::Mass, POUND_FORCE / FOOT * 1000.0, PLAIN),
    ("cwt", Kind::Mass, POUND * 100.0, PLAIN),
    ("shweight", Kind::Mass, POUND * 100.0, PLAIN),
    ("uk_cwt", Kind::Mass, POUND * 112.0, PLAIN),
    ("lcwt", Kind::Mass, POUND * 112.0, PLAIN),
    ("hweight", Kind::Mass, POUND * 112.0, PLAIN),
    ("ton", Kind::Mass, POUND * 2000.0, PLAIN),
    ("uk_ton", Kind::Mass, POUND * 2240.0, PLAIN),
    ("LTON", Kind::Mass, POUND * 2240.0, PLAIN),
    ("brton", Kind::Mass, POUND * 2240.0, PLAIN),
    ("m", Kind::Length, 1.0, Metric),
    ("in", Kind::Length, INCH, PLAIN),
    ("ft", Kind::Length, FOOT, PLAIN),
    ("yd", Kind::Length, 0.9144, PLAIN),
    ("mi", Kind::Length, MILE, PLAIN),
    ("Nmi", Kind::Length, 1852.0, PLAIN),
    ("survey_mi", Kind::Length, 5280.0 * SURVEY_FOOT, PLAIN),
    ("ell", Kind::Length, 1.143, PLAIN),
    ("ang", Kind::Length, 1e-10, Metric),
    ("ly", Kind::Length, 9_460_730_472_580_800.0, Metric),
    ("parsec", Kind::Length, 3.085677581491367e16, Metric),
    ("pc", Kind::Length, 3.085677581491367e16, Metric),
    ("Pica", Kind::Length, INCH / 72.0, PLAIN),
    ("Picapt", Kind::Length, INCH / 72.0, PLAIN),
    ("pica", Kind::Length, INCH / 6.0, PLAIN),
    ("s", Kind::Time, 1.0, Metric),
    ("sec", Kind::Time, 1.0, Metric),
    ("mn", Kind::Time, 60.0, PLAIN),
    ("min", Kind::Time, 60.0, PLAIN),
    ("hr", Kind::Time, 3600.0, PLAIN),
    ("d", Kind::Time, 86400.0, PLAIN),
    ("day", Kind::Time, 86400.0, PLAIN),
    ("yr", Kind::Time, 31_557_600.0, PLAIN),
    ("Pa", Kind::Pressure, 1.0, Metric),
    ("p", Kind::Pressure, 1.0, Metric),
    ("atm", Kind::Pressure, 101325.0, Metric),
    ("at", Kind::Pressure, 101325.0, Metric),
    ("mmHg", Kind::Pressure, 133.322387415, Metric),
    ("Torr", Kind::Pressure, 101325.0 / 760.0, PLAIN),
    ("psi", Kind::Pressure, POUND_FORCE / (INCH * INCH), PLAIN),
    ("N", Kind::Force, 1.0, Metric),
    ("dyn", Kind::Force, 1e-5, Metric),
    ("dy", Kind::Force, 1e-5, Metric),
    ("lbf", Kind::Force, POUND_FORCE, PLAIN),
    ("pond", Kind::Force, 9.80665e-3, Metric),
    ("J", Kind::Energy, 1.0, Metric),
    ("e", Kind::Energy, 1e-7, Metric),
    ("c", Kind::Energy, 4.184, Metric),
    ("cal", Kind::Energy, 4.1868, Metric),
    ("eV", Kind::Energy, 1.602176634e-19, Metric),
    ("ev", Kind::Energy, 1.602176634e-19, Metric),
    ("Wh", Kind::Energy, 3600.0, Metric),
    ("wh", Kind::Energy, 3600.0, Metric),
    (
        "HPh",
        Kind::Energy,
        550.0 * FOOT * POUND_FORCE * 3600.0,
        PLAIN,
    ),
    (
        "hh",
        Kind::Energy,
        550.0 * FOOT * POUND_FORCE * 3600.0,
        PLAIN,
    ),
    ("flb", Kind::Energy, FOOT * POUND_FORCE, PLAIN),
    ("BTU", Kind::Energy, 1055.05585262, PLAIN),
    ("btu", Kind::Energy, 1055.05585262, PLAIN),
    ("W", Kind::Power, 1.0, Metric),
    ("w", Kind::Power, 1.0, Metric),
    ("HP", Kind::Power, 550.0 * FOOT * POUND_FORCE, PLAIN),
    ("h", Kind::Power, 550.0 * FOOT * POUND_FORCE, PLAIN),
    ("PS", Kind::Power, 735.49875, PLAIN),
    ("T", Kind::Magnetism, 1.0, Metric),
    ("ga", Kind::Magnetism, 1e-4, Metric),
    ("l", Kind::Volume, 0.001, Metric),
    ("L", Kind::Volume, 0.001, Metric),
    ("lt", Kind::Volume, 0.001, Metric),
    ("tsp", Kind::Volume, GALLON / 768.0, PLAIN),
    ("tspm", Kind::Volume, 5e-6, PLAIN),
    ("tbs", Kind::Volume, GALLON / 256.0, PLAIN),
    ("oz", Kind::Volume, GALLON / 128.0, PLAIN),
    ("cup", Kind::Volume, GALLON / 16.0, PLAIN),
    ("pt", Kind::Volume, GALLON / 8.0, PLAIN),
    ("us_pt", Kind::Volume, GALLON / 8.0, PLAIN),
    ("qt", Kind::Volume, GALLON / 4.0, PLAIN),
    ("gal", Kind::Volume, GALLON, PLAIN),
    ("uk_pt", Kind::Volume, UK_GALLON / 8.0, PLAIN),
    ("uk_qt", Kind::Volume, UK_GALLON / 4.0, PLAIN),
    ("uk_gal", Kind::Volume, UK_GALLON, PLAIN),
    ("barrel", Kind::Volume, GALLON * 42.0, PLAIN),
    ("bushel", Kind::Volume, 0.03523907016688, PLAIN),
    ("GRT", Kind::Volume, 100.0 * FOOT * FOOT * FOOT, PLAIN),
    ("regton", Kind::Volume, 100.0 * FOOT * FOOT * FOOT, PLAIN),
    ("MTON", Kind::Volume, 40.0 * FOOT * FOOT * FOOT, PLAIN),
    ("ar", Kind::Area, 100.0, Metric),
    ("ha", Kind::Area, 10_000.0, PLAIN),
    ("uk_acre", Kind::Area, MILE * MILE / 640.0, PLAIN),
    (
        "us_acre",
        Kind::Area,
        43560.0 * SURVEY_FOOT * SURVEY_FOOT,
        PLAIN,
    ),
    ("Morgen", Kind::Area, 2500.0, PLAIN),
    ("m/s", Kind::Speed, 1.0, Metric),
    ("m/sec", Kind::Speed, 1.0, Metric),
    ("m/h", Kind::Speed, 1.0 / 3600.0, Metric),
    ("m/hr", Kind::Speed, 1.0 / 3600.0, Metric),
    ("mph", Kind::Speed, MILE / 3600.0, PLAIN),
    ("kn", Kind::Speed, 1852.0 / 3600.0, PLAIN),
    ("admkn", Kind::Speed, 6080.0 * FOOT / 3600.0, PLAIN),
    ("bit", Kind::Information, 1.0, MetricAndBinary),
    ("byte", Kind::Information, 8.0, MetricAndBinary),
];

static METRIC: &[(&str, f64)] = &[
    ("Y", 1e24),
    ("Z", 1e21),
    ("E", 1e18),
    ("P", 1e15),
    ("T", 1e12),
    ("G", 1e9),
    ("M", 1e6),
    ("k", 1e3),
    ("h", 1e2),
    ("da", 1e1),
    ("e", 1e1),
    ("d", 1e-1),
    ("c", 1e-2),
    ("m", 1e-3),
    ("u", 1e-6),
    ("n", 1e-9),
    ("p", 1e-12),
    ("f", 1e-15),
    ("a", 1e-18),
    ("z", 1e-21),
    ("y", 1e-24),
];

/// Binary prefixes, each 1024 times the one before.
static BINARY: &[&str] = &["ki", "Mi", "Gi", "Ti", "Pi", "Ei", "Zi", "Yi"];

struct Unit {
    kind: Kind,
    scale: f64,
    /// The reading in this unit at 0 degrees Celsius; zero except for temperatures.
    zero: f64,
}

/// The symbols of a temperature scale: degrees Celsius per degree and the
/// reading at 0 °C. Only the kelvin takes prefixes.
fn temperature(symbol: &str) -> Option<Unit> {
    let (scale, zero) = match symbol {
        "C" | "cel" => (1.0, 0.0),
        "F" | "fah" => (5.0 / 9.0, 32.0),
        "K" | "kel" => (1.0, 273.15),
        "Rank" => (5.0 / 9.0, 491.67),
        "Reau" => (1.25, 0.0),
        _ => {
            let (_, p) = METRIC.iter().find(|(p, _)| {
                symbol
                    .strip_prefix(p)
                    .is_some_and(|rest| rest == "K" || rest == "kel")
            })?;
            (*p, 273.15 / p)
        }
    };
    Some(Unit {
        kind: Kind::Temperature,
        scale,
        zero,
    })
}

/// A unit from the table, with or without a prefix.
fn table_unit(symbol: &str) -> Option<(Kind, f64)> {
    if let Some((_, kind, scale, _)) = UNITS.iter().find(|u| u.0 == symbol) {
        return Some((*kind, *scale));
    }
    for (name, kind, scale, prefixes) in UNITS {
        let Some(prefix) = symbol.strip_suffix(name) else {
            continue;
        };
        if *prefixes != PLAIN {
            if let Some((_, p)) = METRIC.iter().find(|(p, _)| *p == prefix) {
                return Some((*kind, scale * p));
            }
        }
        if *prefixes == MetricAndBinary {
            if let Some(i) = BINARY.iter().position(|p| *p == prefix) {
                return Some((*kind, scale * 1024f64.powi(i as i32 + 1)));
            }
        }
    }
    None
}

fn find_unit(symbol: &str) -> Option<Unit> {
    if let Some((kind, scale)) = table_unit(symbol) {
        return Some(Unit {
            kind,
            scale,
            zero: 0.0,
        });
    }
    // Any length can be squared or cubed: `ft2`, `km^2`, `cm3`.
    for (suffix, kind, power) in [("2", Kind::Area, 2), ("3", Kind::Volume, 3)] {
        if let Some(base) = symbol.strip_suffix(suffix) {
            let (base_kind, scale) = table_unit(base.strip_suffix('^').unwrap_or(base))?;
            return (base_kind == Kind::Length).then(|| Unit {
                kind,
                scale: scale.powi(power),
                zero: 0.0,
            });
        }
    }
    temperature(symbol)
}

fn convert(c: &mut EvalCtx, a: &[Operand]) -> FnResult {
    let x = c.num(&a[0])?;
    let (from, to) = (c.text(&a[1])?, c.text(&a[2])?);
    let from_unit = find_unit(&from).ok_or(ErrorKind::NA)?;
    let to_unit = find_unit(&to).ok_or(ErrorKind::NA)?;
    if from_unit.kind != to_unit.kind {
        return Err(ErrorKind::NA);
    }
    if from == to {
        return num(x);
    }
    num((x - from_unit.zero) * from_unit.scale / to_unit.scale + to_unit.zero)
}

pub(crate) static FUNCS: &[FuncSpec] = &[
    func!(
        "BIN2DEC",
        1,
        1,
        NONE,
        0,
        Engineering,
        to_decimal::<2>,
        "BIN2DEC(number)",
        "Turns a binary number into a decimal one."
    ),
    func!(
        "BIN2HEX",
        1,
        2,
        NONE,
        0,
        Engineering,
        change_base::<2, 16>,
        "BIN2HEX(number, [places])",
        "Turns a binary number into a hexadecimal one."
    ),
    func!(
        "BIN2OCT",
        1,
        2,
        NONE,
        0,
        Engineering,
        change_base::<2, 8>,
        "BIN2OCT(number, [places])",
        "Turns a binary number into an octal one."
    ),
    func!(
        "DEC2BIN",
        1,
        2,
        NONE,
        0,
        Engineering,
        from_decimal::<2>,
        "DEC2BIN(number, [places])",
        "Writes a whole number from -512 to 511 in binary."
    ),
    func!(
        "DEC2HEX",
        1,
        2,
        NONE,
        0,
        Engineering,
        from_decimal::<16>,
        "DEC2HEX(number, [places])",
        "Writes a whole number in hexadecimal."
    ),
    func!(
        "DEC2OCT",
        1,
        2,
        NONE,
        0,
        Engineering,
        from_decimal::<8>,
        "DEC2OCT(number, [places])",
        "Writes a whole number in octal."
    ),
    func!(
        "HEX2BIN",
        1,
        2,
        NONE,
        0,
        Engineering,
        change_base::<16, 2>,
        "HEX2BIN(number, [places])",
        "Turns a hexadecimal number into a binary one."
    ),
    func!(
        "HEX2DEC",
        1,
        1,
        NONE,
        0,
        Engineering,
        to_decimal::<16>,
        "HEX2DEC(number)",
        "Turns a hexadecimal number into a decimal one."
    ),
    func!(
        "HEX2OCT",
        1,
        2,
        NONE,
        0,
        Engineering,
        change_base::<16, 8>,
        "HEX2OCT(number, [places])",
        "Turns a hexadecimal number into an octal one."
    ),
    func!(
        "OCT2BIN",
        1,
        2,
        NONE,
        0,
        Engineering,
        change_base::<8, 2>,
        "OCT2BIN(number, [places])",
        "Turns an octal number into a binary one."
    ),
    func!(
        "OCT2DEC",
        1,
        1,
        NONE,
        0,
        Engineering,
        to_decimal::<8>,
        "OCT2DEC(number)",
        "Turns an octal number into a decimal one."
    ),
    func!(
        "OCT2HEX",
        1,
        2,
        NONE,
        0,
        Engineering,
        change_base::<8, 16>,
        "OCT2HEX(number, [places])",
        "Turns an octal number into a hexadecimal one."
    ),
    func!(
        "BITAND",
        2,
        2,
        NONE,
        XLFN,
        Engineering,
        bitand,
        "BITAND(number1, number2)",
        "Keeps the bits that are set in both numbers."
    ),
    func!(
        "BITOR",
        2,
        2,
        NONE,
        XLFN,
        Engineering,
        bitor,
        "BITOR(number1, number2)",
        "Keeps the bits that are set in either number."
    ),
    func!(
        "BITXOR",
        2,
        2,
        NONE,
        XLFN,
        Engineering,
        bitxor,
        "BITXOR(number1, number2)",
        "Keeps the bits that are set in exactly one of two numbers."
    ),
    func!(
        "BITLSHIFT",
        2,
        2,
        NONE,
        XLFN,
        Engineering,
        bitlshift,
        "BITLSHIFT(number, shift_amount)",
        "Moves the bits of a number to the left."
    ),
    func!(
        "BITRSHIFT",
        2,
        2,
        NONE,
        XLFN,
        Engineering,
        bitrshift,
        "BITRSHIFT(number, shift_amount)",
        "Moves the bits of a number to the right."
    ),
    func!(
        "DELTA",
        1,
        2,
        NONE,
        0,
        Engineering,
        delta,
        "DELTA(number1, [number2])",
        "Gives 1 when two numbers are equal and 0 otherwise."
    ),
    func!(
        "GESTEP",
        1,
        2,
        NONE,
        0,
        Engineering,
        gestep,
        "GESTEP(number, [step])",
        "Gives 1 when a number reaches a threshold and 0 otherwise."
    ),
    func!(
        "ERF",
        1,
        2,
        NONE,
        0,
        Engineering,
        erf_fn,
        "ERF(lower_limit, [upper_limit])",
        "Gives the error function up to one limit or between two."
    ),
    func!(
        "ERF.PRECISE",
        1,
        1,
        NONE,
        XLFN,
        Engineering,
        erf_fn,
        "ERF.PRECISE(x)",
        "Gives the error function from zero to a limit."
    ),
    func!(
        "ERFC",
        1,
        1,
        NONE,
        0,
        Engineering,
        erfc_fn,
        "ERFC(x)",
        "Gives one minus the error function."
    ),
    func!(
        "ERFC.PRECISE",
        1,
        1,
        NONE,
        XLFN,
        Engineering,
        erfc_fn,
        "ERFC.PRECISE(x)",
        "Gives one minus the error function."
    ),
    func!(
        "CONVERT",
        3,
        3,
        NONE,
        0,
        Engineering,
        convert,
        "CONVERT(number, from_unit, to_unit)",
        "Turns a measurement in one unit into another unit."
    ),
];
