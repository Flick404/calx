//! The function library.
//!
//! Each family of functions lives in its own module and exports a table
//! of [`FuncSpec`]s. A function receives its arguments already evaluated
//! (as [`Operand`]s) unless it is declared lazy, in which case it receives
//! the argument expressions and decides what to evaluate (`IF`, `IFERROR`…).

use std::collections::HashMap;
use std::fmt;
use std::sync::OnceLock;

use crate::ast::Expr;
pub use crate::eval::{Agg, EvalCtx, FnResult, Operand};
use crate::value::{ErrorKind, Value};

pub(crate) mod criteria;
mod datetime;
mod dynamic;
mod engineering;
mod financial;
pub(crate) mod grid;
mod info;
mod logical;
mod lookup;
mod math;
mod stat;
mod stat_dist;
mod text;

/// The family a function belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Category {
    Math,
    Statistical,
    Logical,
    Text,
    Lookup,
    DateTime,
    Financial,
    Information,
    Engineering,
    Array,
}

impl Category {
    pub const ALL: [Category; 10] = [
        Category::Math,
        Category::Statistical,
        Category::Logical,
        Category::Text,
        Category::Lookup,
        Category::DateTime,
        Category::Financial,
        Category::Information,
        Category::Engineering,
        Category::Array,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::Math => "Math",
            Category::Statistical => "Statistics",
            Category::Logical => "Logic",
            Category::Text => "Text",
            Category::Lookup => "Lookup",
            Category::DateTime => "Date and time",
            Category::Financial => "Finance",
            Category::Information => "Information",
            Category::Engineering => "Engineering",
            Category::Array => "Arrays",
        }
    }
}

/// A function that receives evaluated arguments.
pub type EagerFn = fn(&mut EvalCtx, &[Operand]) -> FnResult;
/// A function that receives its argument expressions and evaluates them itself.
pub type LazyFn = fn(&mut EvalCtx, &[Expr]) -> FnResult;

#[derive(Clone, Copy)]
pub enum Impl {
    Eager(EagerFn),
    Lazy(LazyFn),
}

/// The result can change without any input changing (`NOW`, `RAND`), or
/// the function reads cells it is not handed (`INDIRECT`, `OFFSET`).
pub const VOLATILE: u8 = 1;
/// Written as `_xlfn.NAME` in .xlsx files.
pub const XLFN: u8 = 2;
/// Written as `_xlfn._xlws.NAME` in .xlsx files.
pub const XLWS: u8 = 4;

/// The function works on whole ranges in any kind of formula, so array
/// arithmetic inside its arguments does not make the formula an array formula.
pub const ARRAY_NATIVE: u8 = 8;

/// For `max_args`: any number of arguments.
pub const VAR: u8 = u8::MAX;
/// For `arrays`: every parameter takes ranges and arrays whole.
pub const ALL: u32 = u32::MAX;
/// For `arrays`: every parameter expects a single value.
pub const NONE: u32 = 0;

/// Bit mask for "parameter `i` takes a range or array whole".
pub const fn arg(i: u32) -> u32 {
    1 << i
}

/// Everything Calx knows about one function.
pub struct FuncSpec {
    pub name: &'static str,
    pub min_args: u8,
    pub max_args: u8,
    /// Bit `i` set: parameter `i` takes a range or array as a whole. A
    /// parameter with its bit clear expects one value; given a range it
    /// makes the function run once per cell and return an array. Bit 31
    /// stands for every parameter from the 32nd on.
    pub arrays: u32,
    pub flags: u8,
    pub category: Category,
    pub imp: Impl,
    /// How to call it, e.g. `ROUND(number, digits)`.
    pub signature: &'static str,
    /// One line on what it does.
    pub summary: &'static str,
}

impl FuncSpec {
    pub fn is_volatile(&self) -> bool {
        self.flags & VOLATILE != 0
    }

    /// The prefix the function name carries inside an .xlsx file.
    pub fn xlsx_prefix(&self) -> &'static str {
        if self.flags & XLWS != 0 {
            "_xlfn._xlws."
        } else if self.flags & XLFN != 0 {
            "_xlfn."
        } else {
            ""
        }
    }

    #[inline]
    pub fn accepts_array(&self, i: usize) -> bool {
        (self.arrays >> i.min(31)) & 1 == 1
    }
}

impl fmt::Debug for FuncSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FuncSpec({})", self.name)
    }
}

/// Declares a function that receives evaluated arguments.
macro_rules! func {
    ($name:literal, $min:expr, $max:expr, $arrays:expr, $flags:expr, $cat:ident, $imp:expr, $sig:literal, $sum:literal) => {
        $crate::functions::FuncSpec {
            name: $name,
            min_args: $min,
            max_args: $max,
            arrays: $arrays,
            flags: $flags,
            category: $crate::functions::Category::$cat,
            imp: $crate::functions::Impl::Eager($imp),
            signature: $sig,
            summary: $sum,
        }
    };
}

/// Declares a function that evaluates its own arguments.
macro_rules! lazy_func {
    ($name:literal, $min:expr, $max:expr, $flags:expr, $cat:ident, $imp:expr, $sig:literal, $sum:literal) => {
        $crate::functions::FuncSpec {
            name: $name,
            min_args: $min,
            max_args: $max,
            arrays: $crate::functions::ALL,
            flags: $flags,
            category: $crate::functions::Category::$cat,
            imp: $crate::functions::Impl::Lazy($imp),
            signature: $sig,
            summary: $sum,
        }
    };
}

pub(crate) use func;
pub(crate) use lazy_func;

/// A number result; NaN and infinities become `#NUM!`.
pub(crate) fn num(x: f64) -> FnResult {
    if x.is_finite() {
        Ok(Operand::Val(Value::Number(x)))
    } else {
        Err(ErrorKind::Num)
    }
}

pub(crate) fn text(s: impl Into<String>) -> FnResult {
    Ok(Operand::Val(Value::from(s.into())))
}

pub(crate) fn boolean(b: bool) -> FnResult {
    Ok(Operand::Val(Value::Bool(b)))
}

pub(crate) fn val(v: Value) -> FnResult {
    Ok(Operand::Val(v))
}

static TABLES: &[&[FuncSpec]] = &[
    math::FUNCS,
    logical::FUNCS,
    stat::FUNCS,
    stat_dist::FUNCS,
    text::FUNCS,
    lookup::FUNCS,
    datetime::FUNCS,
    financial::FUNCS,
    info::FUNCS,
    engineering::FUNCS,
    dynamic::FUNCS,
];

fn registry() -> &'static HashMap<&'static str, &'static FuncSpec> {
    static MAP: OnceLock<HashMap<&'static str, &'static FuncSpec>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map = HashMap::new();
        for table in TABLES {
            for spec in table.iter() {
                let previous = map.insert(spec.name, spec);
                debug_assert!(
                    previous.is_none(),
                    "function {} is defined twice",
                    spec.name
                );
            }
        }
        map
    })
}

/// Looks a function up by its upper-case name.
pub fn lookup(name: &str) -> Option<&'static FuncSpec> {
    registry().get(name).copied()
}

/// Every function, sorted by name.
pub fn all() -> Vec<&'static FuncSpec> {
    let mut v: Vec<&'static FuncSpec> = registry().values().copied().collect();
    v.sort_by_key(|s| s.name);
    v
}

/// How many functions Calx implements.
pub fn count() -> usize {
    registry().len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_are_well_formed() {
        let specs = all();
        assert!(!specs.is_empty());
        for s in specs {
            assert_eq!(
                s.name,
                s.name.to_uppercase(),
                "{} must be upper case",
                s.name
            );
            assert!(s.min_args <= s.max_args, "{}: min > max", s.name);
            assert!(
                s.signature.starts_with(s.name),
                "{}: signature must start with the name",
                s.name
            );
            assert!(!s.summary.is_empty(), "{}: missing summary", s.name);
            assert!(
                s.summary.ends_with('.'),
                "{}: summary should be a sentence",
                s.name
            );
        }
    }

    #[test]
    fn no_duplicate_names() {
        let total: usize = TABLES.iter().map(|t| t.len()).sum();
        assert_eq!(total, count(), "a function name appears in two tables");
    }
}
