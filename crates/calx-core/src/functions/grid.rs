//! A read-only view of a range or array, used by lookups and the
//! conditional aggregates so that large references are never copied.

use std::sync::Arc;

use crate::addr::Area;
use crate::eval::{EvalCtx, Operand};
use crate::value::{Array, Value};

pub(crate) enum Grid {
    Area(Area),
    Arr(Arc<Array>),
}

static EMPTY: Value = Value::Empty;

impl Grid {
    pub fn new(op: &Operand) -> Grid {
        match op {
            Operand::Ref(a) => Grid::Area(*a),
            Operand::Val(Value::Array(a)) => Grid::Arr(a.clone()),
            Operand::Val(v) => Grid::Arr(Arc::new(Array::single(v.clone()))),
            Operand::Missing => Grid::Arr(Arc::new(Array::single(Value::Empty))),
        }
    }

    /// The full number of rows, counting empty ones.
    pub fn rows(&self) -> usize {
        match self {
            Grid::Area(a) => a.rows() as usize,
            Grid::Arr(a) => a.rows(),
        }
    }

    /// The full number of columns, counting empty ones.
    pub fn cols(&self) -> usize {
        match self {
            Grid::Area(a) => a.cols() as usize,
            Grid::Arr(a) => a.cols(),
        }
    }

    /// Rows that can hold data: a reference is cut off where the sheet's
    /// stored cells end, so `A:A` does not mean a million iterations.
    pub fn data_rows(&self, c: &EvalCtx) -> usize {
        match self {
            Grid::Arr(a) => a.rows(),
            Grid::Area(a) => {
                let stored = c.wb.sheet_by_id(a.sheet).map(|s| s.stored_rows()).unwrap_or(0);
                if a.r1 >= stored {
                    0
                } else {
                    (a.r2.min(stored - 1) - a.r1 + 1) as usize
                }
            }
        }
    }

    /// Columns that can hold data.
    pub fn data_cols(&self, c: &EvalCtx) -> usize {
        match self {
            Grid::Arr(a) => a.cols(),
            Grid::Area(a) => {
                if a.cols() <= 64 {
                    return a.cols() as usize;
                }
                let stored = c.wb.sheet_by_id(a.sheet).map(|s| s.stored_cols()).unwrap_or(0);
                if a.c1 >= stored {
                    0
                } else {
                    (a.c2.min(stored - 1) - a.c1 + 1) as usize
                }
            }
        }
    }

    /// The value at `(r, col)`; empty when the position is outside the grid.
    pub fn get<'s, 'a: 's>(&'s self, c: &EvalCtx<'a>, r: usize, col: usize) -> &'s Value {
        match self {
            Grid::Arr(a) => {
                if r < a.rows() && col < a.cols() {
                    a.get(r, col)
                } else {
                    &EMPTY
                }
            }
            Grid::Area(a) => {
                if r < a.rows() as usize && col < a.cols() as usize {
                    c.get(a.sheet, a.r1 + r as u32, a.c1 + col as u32)
                } else {
                    &EMPTY
                }
            }
        }
    }

    /// The reference this grid views, if it views one.
    pub fn area(&self) -> Option<Area> {
        match self {
            Grid::Area(a) => Some(*a),
            Grid::Arr(_) => None,
        }
    }

    /// True when the grid is a single row or a single column.
    pub fn is_vector(&self) -> bool {
        self.rows() == 1 || self.cols() == 1
    }
}
