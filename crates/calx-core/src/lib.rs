//! # calx-core
//!
//! The calculation engine behind Calx, a spreadsheet written in Rust.
//!
//! It has no dependencies and no I/O: it parses formulas, tracks which
//! cells depend on which, recalculates what an edit affects, formats
//! numbers, and keeps an undo history.
//!
//! ```
//! use calx_core::{Value, Workbook};
//!
//! let mut wb = Workbook::new();
//! wb.set_input(0, 0, 0, "1200").unwrap();          // A1
//! wb.set_input(0, 1, 0, "350.5").unwrap();         // A2
//! wb.set_input(0, 2, 0, "=SUM(A1:A2)*1.2").unwrap(); // A3
//! wb.recalc();
//! assert_eq!(wb.value(0, 2, 0), &Value::Number(1860.6));
//!
//! // Change an input: only what depends on it is recalculated.
//! wb.set_input(0, 0, 0, "1000").unwrap();
//! wb.recalc();
//! assert_eq!(wb.value(0, 2, 0), &Value::Number(1620.6));
//! ```

pub mod addr;
pub mod ast;
mod bulk;
mod column;
pub mod date;
mod deps;
mod edit;
pub mod eval;
pub mod functions;
pub mod input;
pub mod numfmt;
pub mod parser;
mod pool;
pub mod sheet;
pub mod style;
pub mod trace;
pub mod util;
pub mod value;
pub mod workbook;

pub use addr::{
    area_name, cell_name, col_index, col_name, parse_area, parse_cell, Area, SheetId, MAX_COLS,
    MAX_ROWS,
};
pub use ast::Expr;
pub use deps::CellKey;
pub use edit::{Clip, Paste};
pub use numfmt::{format_value, FormatKind, Formatted};
pub use parser::ParseError;
pub use sheet::{Cell, Formula, Sheet, DEFAULT_COL_WIDTH, DEFAULT_ROW_HEIGHT};
pub use style::{Border, BorderKind, Borders, HAlign, Rgb, Style, StyleId, VAlign};
pub use value::{Array, ErrorKind, Value};
pub use workbook::{Content, DefinedName, RecalcStats, Workbook};

/// Evaluates a single formula against an empty workbook.
///
/// ```
/// use calx_core::{evaluate, Value};
/// assert_eq!(evaluate("=ROUND(PI()*2, 3)").unwrap(), Value::Number(6.283));
/// assert_eq!(evaluate("=UPPER(\"calx\")&\"!\"").unwrap(), Value::text("CALX!"));
/// ```
pub fn evaluate(formula: &str) -> Result<Value, ParseError> {
    Workbook::new().evaluate(formula, 0)
}
