//! Cell values, error codes and two-dimensional arrays.

use std::fmt;
use std::sync::Arc;

/// The error values a formula can produce.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// `#NULL!` – an intersection of two areas that do not intersect.
    Null,
    /// `#DIV/0!` – division by zero.
    Div0,
    /// `#VALUE!` – an argument of the wrong type.
    Value,
    /// `#REF!` – a reference to a cell that does not exist.
    Ref,
    /// `#NAME?` – an unknown function or name.
    Name,
    /// `#NUM!` – a number that is out of range or invalid.
    Num,
    /// `#N/A` – a value that is not available.
    NA,
    /// `#SPILL!` – an array result that has no room to spill.
    Spill,
    /// `#CALC!` – a calculation that cannot be carried out (an empty array, for example).
    Calc,
    /// `#CIRC!` – the cell is part of a circular reference.
    Circ,
}

impl ErrorKind {
    pub const ALL: [ErrorKind; 10] = [
        ErrorKind::Null,
        ErrorKind::Div0,
        ErrorKind::Value,
        ErrorKind::Ref,
        ErrorKind::Name,
        ErrorKind::Num,
        ErrorKind::NA,
        ErrorKind::Spill,
        ErrorKind::Calc,
        ErrorKind::Circ,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ErrorKind::Null => "#NULL!",
            ErrorKind::Div0 => "#DIV/0!",
            ErrorKind::Value => "#VALUE!",
            ErrorKind::Ref => "#REF!",
            ErrorKind::Name => "#NAME?",
            ErrorKind::Num => "#NUM!",
            ErrorKind::NA => "#N/A",
            ErrorKind::Spill => "#SPILL!",
            ErrorKind::Calc => "#CALC!",
            ErrorKind::Circ => "#CIRC!",
        }
    }

    /// Parses an error literal such as `#DIV/0!` (case-insensitive).
    pub fn parse(s: &str) -> Option<ErrorKind> {
        ErrorKind::ALL
            .iter()
            .copied()
            .find(|e| e.as_str().eq_ignore_ascii_case(s))
    }

    /// The number `ERROR.TYPE` reports for this error.
    pub fn type_code(self) -> u8 {
        match self {
            ErrorKind::Null => 1,
            ErrorKind::Div0 => 2,
            ErrorKind::Value => 3,
            ErrorKind::Ref => 4,
            ErrorKind::Name => 5,
            ErrorKind::Num => 6,
            ErrorKind::NA => 7,
            ErrorKind::Spill => 9,
            ErrorKind::Calc => 14,
            ErrorKind::Circ => 15,
        }
    }
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A value held by a cell or produced while evaluating a formula.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Value {
    #[default]
    Empty,
    Number(f64),
    Text(Arc<str>),
    Bool(bool),
    Error(ErrorKind),
    /// Only appears inside formula evaluation; cells always hold scalars.
    Array(Arc<Array>),
}

impl Value {
    pub fn text(s: impl AsRef<str>) -> Value {
        Value::Text(Arc::from(s.as_ref()))
    }

    pub fn is_empty(&self) -> bool {
        matches!(self, Value::Empty)
    }

    pub fn is_error(&self) -> bool {
        matches!(self, Value::Error(_))
    }

    pub fn is_number(&self) -> bool {
        matches!(self, Value::Number(_))
    }

    pub fn is_text(&self) -> bool {
        matches!(self, Value::Text(_))
    }

    /// The number, if this value is a number (no coercion).
    pub fn as_number(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            _ => None,
        }
    }

    /// The text, if this value is text (no coercion).
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_error(&self) -> Option<ErrorKind> {
        match self {
            Value::Error(e) => Some(*e),
            _ => None,
        }
    }

    /// Wraps a float, turning NaN and infinities into `#NUM!`.
    pub fn num(n: f64) -> Value {
        if n.is_finite() {
            Value::Number(n)
        } else {
            Value::Error(ErrorKind::Num)
        }
    }

    /// The top-left element for arrays, the value itself otherwise.
    pub fn scalar(&self) -> &Value {
        match self {
            Value::Array(a) => a.get(0, 0),
            v => v,
        }
    }
}

impl From<f64> for Value {
    fn from(n: f64) -> Self {
        Value::num(n)
    }
}
impl From<i64> for Value {
    fn from(n: i64) -> Self {
        Value::Number(n as f64)
    }
}
impl From<i32> for Value {
    fn from(n: i32) -> Self {
        Value::Number(n as f64)
    }
}
impl From<usize> for Value {
    fn from(n: usize) -> Self {
        Value::Number(n as f64)
    }
}
impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Value::Bool(b)
    }
}
impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Value::Text(Arc::from(s))
    }
}
impl From<String> for Value {
    fn from(s: String) -> Self {
        Value::Text(Arc::from(s))
    }
}
impl From<ErrorKind> for Value {
    fn from(e: ErrorKind) -> Self {
        Value::Error(e)
    }
}
impl From<Array> for Value {
    fn from(a: Array) -> Self {
        Value::Array(Arc::new(a))
    }
}

/// A rectangular block of values, stored row by row.
#[derive(Clone, Debug, PartialEq)]
pub struct Array {
    rows: usize,
    cols: usize,
    data: Vec<Value>,
}

impl Array {
    /// Builds an array from row-major data. `data.len()` must equal `rows * cols`.
    pub fn new(rows: usize, cols: usize, data: Vec<Value>) -> Array {
        assert_eq!(
            data.len(),
            rows * cols,
            "array data does not match its shape"
        );
        Array { rows, cols, data }
    }

    pub fn filled(rows: usize, cols: usize, v: Value) -> Array {
        Array {
            rows,
            cols,
            data: vec![v; rows * cols],
        }
    }

    pub fn single(v: Value) -> Array {
        Array {
            rows: 1,
            cols: 1,
            data: vec![v],
        }
    }

    /// Builds an array from rows; short rows are padded with `#N/A`.
    pub fn from_rows(rows: Vec<Vec<Value>>) -> Array {
        let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
        let n = rows.len();
        let mut data = Vec::with_capacity(n * cols);
        for mut r in rows {
            r.resize(cols, Value::Error(ErrorKind::NA));
            data.extend(r);
        }
        Array {
            rows: n,
            cols,
            data,
        }
    }

    /// A single column holding `values`.
    pub fn column(values: Vec<Value>) -> Array {
        Array {
            rows: values.len(),
            cols: 1,
            data: values,
        }
    }

    /// A single row holding `values`.
    pub fn row_of(values: Vec<Value>) -> Array {
        Array {
            rows: 1,
            cols: values.len(),
            data: values,
        }
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn get(&self, r: usize, c: usize) -> &Value {
        &self.data[r * self.cols + c]
    }

    pub fn set(&mut self, r: usize, c: usize, v: Value) {
        self.data[r * self.cols + c] = v;
    }

    pub fn values(&self) -> &[Value] {
        &self.data
    }

    pub fn into_values(self) -> Vec<Value> {
        self.data
    }

    pub fn row(&self, r: usize) -> &[Value] {
        &self.data[r * self.cols..(r + 1) * self.cols]
    }

    pub fn transpose(&self) -> Array {
        let mut data = Vec::with_capacity(self.data.len());
        for c in 0..self.cols {
            for r in 0..self.rows {
                data.push(self.get(r, c).clone());
            }
        }
        Array {
            rows: self.cols,
            cols: self.rows,
            data,
        }
    }
}
