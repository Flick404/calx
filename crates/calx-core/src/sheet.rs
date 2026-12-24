//! One sheet of cells.
//!
//! The cells are stored column by column: each column keeps its values in
//! one list, its formulas in another, and so on. A pass down a column —
//! which is what `SUM(B:B)`, a lookup, or the recalculation of a filled-down
//! formula all come to — then reads and writes memory that lies together,
//! and several cores can each fill their own stretch of the same column.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::addr::{Area, SheetId};
use crate::ast::Expr;
use crate::bulk::Groups;
use crate::column::Column;
use crate::style::StyleId;
use crate::util::FxHashMap;
use crate::value::Value;

pub(crate) const DIRTY: u8 = 1;
pub(crate) const IN_PROGRESS: u8 = 2;
pub(crate) const GHOST: u8 = 4;
/// The formula's precedents are in the dependency index (it is not part of a group).
pub(crate) const REG: u8 = 8;

/// Default column width in logical pixels.
pub const DEFAULT_COL_WIDTH: f32 = 88.0;
/// Default row height in logical pixels.
pub const DEFAULT_ROW_HEIGHT: f32 = 22.0;

/// The formula behind a cell.
#[derive(Clone, Debug)]
pub struct Formula {
    pub expr: Expr,
    /// The areas the formula names directly.
    pub(crate) precedents: Box<[Area]>,
    pub(crate) volatile: bool,
    /// Rows and columns the formula's array result currently covers.
    pub(crate) spill: Option<(u32, u32)>,
    /// The block an array result wanted but found occupied.
    pub(crate) watch: Option<Area>,
    /// Whether the last evaluation worked on ranges element by element.
    pub(crate) array: bool,
}

impl Formula {
    /// The size of the block this formula spills into, if it returns an array.
    pub fn spill_size(&self) -> Option<(u32, u32)> {
        self.spill
    }

    /// True when the formula's last evaluation treated a range or array
    /// element by element (`=SUM(A1:A9*2)`, `=SUM(LEN(A1:A9))`), or
    /// returned an array. Such formulas are array formulas in file formats
    /// that make the distinction.
    pub fn uses_arrays(&self) -> bool {
        self.array || self.spill.is_some()
    }
}

/// A single cell, as seen through its sheet: its value, the formula that
/// produced it (if any) and its style.
#[derive(Clone, Copy, Debug)]
pub struct Cell<'a> {
    pub value: &'a Value,
    pub formula: Option<&'a Formula>,
    pub style: StyleId,
    pub(crate) flags: u8,
}

impl Cell<'_> {
    /// True when the cell holds nothing at all: no value, formula or formatting.
    pub fn is_blank(&self) -> bool {
        self.formula.is_none() && self.value.is_empty() && self.style == 0 && self.flags == 0
    }

    /// True when the user put something in the cell (spilled values do not count).
    pub fn has_content(&self) -> bool {
        self.formula.is_some() || (!self.value.is_empty() && self.flags & GHOST == 0)
    }

    /// True when the value was spilled here by an array formula in another cell.
    pub fn is_spilled(&self) -> bool {
        self.flags & GHOST != 0
    }
}

/// One column of a sheet, row 0 first. The four lists are always the same length.
#[derive(Clone, Debug, Default)]
pub(crate) struct Col {
    pub values: Vec<Value>,
    pub formulas: Vec<Option<Box<Formula>>>,
    pub styles: Vec<StyleId>,
    pub flags: Vec<u8>,
}

impl Col {
    pub fn len(&self) -> usize {
        self.values.len()
    }

    fn resize(&mut self, len: usize) {
        self.values.resize(len, Value::Empty);
        self.formulas.resize_with(len, || None);
        self.styles.resize(len, 0);
        self.flags.resize(len, 0);
    }

    fn is_blank(&self, r: usize) -> bool {
        self.formulas[r].is_none()
            && self.values[r].is_empty()
            && self.styles[r] == 0
            && self.flags[r] == 0
    }

    fn view(&self, r: usize) -> Cell<'_> {
        Cell {
            value: &self.values[r],
            formula: self.formulas[r].as_deref(),
            style: self.styles[r],
            flags: self.flags[r],
        }
    }

    /// Makes room for `count` blank cells before row `at`.
    fn insert_rows(&mut self, at: usize, count: usize) {
        if at >= self.len() {
            return;
        }
        self.values.splice(at..at, (0..count).map(|_| Value::Empty));
        self.formulas.splice(at..at, (0..count).map(|_| None));
        self.styles.splice(at..at, (0..count).map(|_| 0));
        self.flags.splice(at..at, (0..count).map(|_| 0));
    }

    /// Removes `count` cells from row `at` on.
    fn delete_rows(&mut self, at: usize, count: usize) {
        if at >= self.len() {
            return;
        }
        let end = (at + count).min(self.len());
        self.values.drain(at..end);
        self.formulas.drain(at..end);
        self.styles.drain(at..end);
        self.flags.drain(at..end);
    }
}

/// The column mirrors of a sheet (see `column.rs`). They are derived from
/// the cells, so a copy of a sheet starts without any.
#[derive(Default)]
pub(crate) struct Mirrors {
    cols: Mutex<Vec<Option<Arc<Column>>>>,
}

impl Mirrors {
    fn lock(&self) -> MutexGuard<'_, Vec<Option<Arc<Column>>>> {
        self.cols
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn get_mut(&mut self) -> &mut Vec<Option<Arc<Column>>> {
        self.cols
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Clone for Mirrors {
    fn clone(&self) -> Mirrors {
        Mirrors::default()
    }
}

impl std::fmt::Debug for Mirrors {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Mirrors")
    }
}

/// A sheet: a grid of cells stored column by column.
#[derive(Clone, Debug)]
pub struct Sheet {
    pub(crate) id: SheetId,
    pub(crate) name: String,
    pub(crate) cols: Vec<Col>,
    /// The length of the longest column.
    height: u32,
    pub(crate) mirrors: Mirrors,
    /// Runs of filled-down formulas that are recalculated in bulk.
    pub(crate) groups: Groups,
    /// For each column, how many of its formulas are flagged as out of date.
    pub(crate) dirty: Vec<u32>,
    pub(crate) dirty_total: usize,
    /// Spilled cell -> the cell holding the array formula.
    pub(crate) ghosts: FxHashMap<(u32, u32), (u32, u32)>,
    /// Column widths in logical pixels, for columns that differ from the default.
    pub col_widths: BTreeMap<u32, f32>,
    /// Row heights in logical pixels, for rows that differ from the default.
    pub row_heights: BTreeMap<u32, f32>,
    pub frozen_rows: u32,
    pub frozen_cols: u32,
    /// Merged blocks as `(r1, c1, r2, c2)`.
    pub merges: Vec<(u32, u32, u32, u32)>,
    pub show_gridlines: bool,
}

static EMPTY: Value = Value::Empty;

impl Sheet {
    pub(crate) fn new(id: SheetId, name: &str) -> Sheet {
        Sheet {
            id,
            name: name.to_string(),
            cols: Vec::new(),
            height: 0,
            mirrors: Mirrors::default(),
            groups: Groups::default(),
            dirty: Vec::new(),
            dirty_total: 0,
            ghosts: FxHashMap::default(),
            col_widths: BTreeMap::new(),
            row_heights: BTreeMap::new(),
            frozen_rows: 0,
            frozen_cols: 0,
            merges: Vec::new(),
            show_gridlines: true,
        }
    }

    pub fn id(&self) -> SheetId {
        self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The cell at a position, if the sheet stores anything that far out.
    #[inline]
    pub fn cell(&self, row: u32, col: u32) -> Option<Cell<'_>> {
        let c = self.cols.get(col as usize)?;
        ((row as usize) < c.len()).then(|| c.view(row as usize))
    }

    /// True when the sheet stores a cell at this position (blank or not).
    #[inline]
    pub(crate) fn has(&self, row: u32, col: u32) -> bool {
        self.cols
            .get(col as usize)
            .is_some_and(|c| (row as usize) < c.len())
    }

    /// The column that stores `(row, col)`, grown as far as it has to be.
    pub(crate) fn slot(&mut self, row: u32, col: u32) -> &mut Col {
        let (r, c) = (row as usize, col as usize);
        if self.cols.len() <= c {
            self.cols.resize_with(c + 1, Col::default);
        }
        let column = &mut self.cols[c];
        if column.len() <= r {
            column.resize(r + 1);
            self.height = self.height.max(row + 1);
        }
        column
    }

    #[inline]
    pub(crate) fn flags(&self, row: u32, col: u32) -> u8 {
        match self.cols.get(col as usize) {
            Some(c) => c.flags.get(row as usize).copied().unwrap_or(0),
            None => 0,
        }
    }

    /// The flags of a cell the sheet stores.
    #[inline]
    pub(crate) fn flags_mut(&mut self, row: u32, col: u32) -> Option<&mut u8> {
        self.cols.get_mut(col as usize)?.flags.get_mut(row as usize)
    }

    #[inline]
    pub(crate) fn formula(&self, row: u32, col: u32) -> Option<&Formula> {
        self.cols
            .get(col as usize)?
            .formulas
            .get(row as usize)?
            .as_deref()
    }

    #[inline]
    pub(crate) fn formula_mut(&mut self, row: u32, col: u32) -> Option<&mut Formula> {
        self.cols
            .get_mut(col as usize)?
            .formulas
            .get_mut(row as usize)?
            .as_deref_mut()
    }

    /// Puts a formula in a cell, creating the cell if need be.
    pub(crate) fn set_formula(&mut self, row: u32, col: u32, formula: Box<Formula>) {
        self.slot(row, col).formulas[row as usize] = Some(formula);
    }

    /// Removes the formula of a cell and hands it over.
    pub(crate) fn take_formula(&mut self, row: u32, col: u32) -> Option<Box<Formula>> {
        self.cols
            .get_mut(col as usize)?
            .formulas
            .get_mut(row as usize)?
            .take()
    }

    pub(crate) fn set_style(&mut self, row: u32, col: u32, style: StyleId) {
        self.slot(row, col).styles[row as usize] = style;
    }

    /// Calls `f` with every formula of the sheet, column by column.
    pub(crate) fn each_formula_mut(&mut self, f: &mut dyn FnMut(u32, u32, &mut Formula)) {
        for (c, col) in self.cols.iter_mut().enumerate() {
            for (r, slot) in col.formulas.iter_mut().enumerate() {
                if let Some(formula) = slot {
                    f(r as u32, c as u32, formula);
                }
            }
        }
    }

    /// The positions of the cells for which `wanted` holds, row by row.
    pub(crate) fn positions(&self, wanted: &dyn Fn(Cell<'_>) -> bool) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        for (c, col) in self.cols.iter().enumerate() {
            for r in 0..col.len() {
                if wanted(col.view(r)) {
                    out.push((r as u32, c as u32));
                }
            }
        }
        out.sort_unstable();
        out
    }

    // ---- values and their mirrors ------------------------------------------

    /// Stores a value in a cell, creating the cell if need be. Every change
    /// to a cell's value goes through here, through `write_existing`, or
    /// through the bulk engine (which writes whole stretches of a column
    /// and its mirror together), so that the column mirrors stay true.
    pub(crate) fn write(&mut self, row: u32, col: u32, value: Value) {
        self.mirror(row, col, &value);
        self.slot(row, col).values[row as usize] = value;
    }

    /// Stores a value in a cell that exists already; does nothing otherwise.
    pub(crate) fn write_existing(&mut self, row: u32, col: u32, value: Value) {
        if self.has(row, col) {
            self.mirror(row, col, &value);
            self.cols[col as usize].values[row as usize] = value;
        }
    }

    fn mirror(&mut self, row: u32, col: u32, value: &Value) {
        if let Some(slot) = self.mirrors.get_mut().get_mut(col as usize) {
            if let Some(column) = slot {
                match Arc::get_mut(column) {
                    Some(c) => c.set(row as usize, value),
                    // Somebody still holds the old mirror; start afresh next time.
                    None => *slot = None,
                }
            }
        }
    }

    /// The mirror of a column, built on first use.
    pub(crate) fn column(&self, col: u32) -> Arc<Column> {
        let mut cols = self.mirrors.lock();
        let i = col as usize;
        if cols.len() <= i {
            cols.resize_with(i + 1, || None);
        }
        if let Some(c) = &cols[i] {
            return c.clone();
        }
        let c = Arc::new(match self.cols.get(i) {
            Some(column) => Column::of(&column.values),
            None => Column::default(),
        });
        cols[i] = Some(c.clone());
        c
    }

    /// The mirror of a column if it has been built.
    pub(crate) fn column_if_built(&self, col: u32) -> Option<Arc<Column>> {
        self.mirrors.lock().get(col as usize).cloned().flatten()
    }

    /// Takes a column's mirror out, to change it in bulk. Put it back with `set_column`.
    pub(crate) fn take_column(&mut self, col: u32) -> Option<Column> {
        let slot = self.mirrors.get_mut().get_mut(col as usize)?;
        Arc::try_unwrap(slot.take()?).ok()
    }

    pub(crate) fn set_column(&mut self, col: u32, column: Column) {
        let cols = self.mirrors.get_mut();
        let i = col as usize;
        if cols.len() <= i {
            cols.resize_with(i + 1, || None);
        }
        cols[i] = Some(Arc::new(column));
    }

    /// Forgets every mirror. Called when cells move (rows or columns are
    /// inserted or deleted) or change behind the mirrors' back.
    pub(crate) fn drop_mirrors(&mut self) {
        self.mirrors.get_mut().clear();
    }

    // ---- which formulas are out of date --------------------------------------

    /// Flags a formula cell as out of date. False if it already was, or is not a formula.
    pub(crate) fn flag_dirty(&mut self, row: u32, col: u32) -> bool {
        let Some(column) = self.cols.get_mut(col as usize) else {
            return false;
        };
        let r = row as usize;
        if r < column.len() && column.formulas[r].is_some() && column.flags[r] & DIRTY == 0 {
            column.flags[r] |= DIRTY;
            self.count_dirty(col, 1);
            true
        } else {
            false
        }
    }

    /// Clears the flags a cell carries while it waits to be recalculated.
    pub(crate) fn settle_flags(&mut self, row: u32, col: u32) {
        if let Some(flags) = self.flags_mut(row, col) {
            let was_dirty = *flags & DIRTY != 0;
            *flags &= !(DIRTY | IN_PROGRESS);
            if was_dirty {
                self.count_dirty(col, -1);
            }
        }
    }

    pub(crate) fn count_dirty(&mut self, col: u32, by: i32) {
        let i = col as usize;
        if self.dirty.len() <= i {
            self.dirty.resize(i + 1, 0);
        }
        self.dirty[i] = self.dirty[i].wrapping_add_signed(by);
        self.dirty_total = self.dirty_total.wrapping_add_signed(by as isize);
    }

    /// How many formulas in a column are flagged as out of date.
    pub(crate) fn dirty_in(&self, col: u32) -> u32 {
        self.dirty.get(col as usize).copied().unwrap_or(0)
    }

    /// Clears every flag on the sheet and whatever was spilled into it.
    /// The column mirrors are dropped with it.
    pub(crate) fn reset(&mut self) {
        self.ghosts.clear();
        self.groups.clear();
        self.drop_mirrors();
        self.dirty.clear();
        self.dirty_total = 0;
        for col in &mut self.cols {
            for r in 0..col.len() {
                if col.flags[r] & GHOST != 0 {
                    col.values[r] = Value::Empty;
                }
                col.flags[r] = 0;
                if let Some(f) = col.formulas[r].as_mut() {
                    f.spill = None;
                    f.watch = None;
                }
            }
        }
    }

    // ---- size ------------------------------------------------------------------

    /// The value of a cell; empty for cells that were never touched.
    pub fn value(&self, row: u32, col: u32) -> &Value {
        match self.cols.get(col as usize) {
            Some(c) => c.values.get(row as usize).unwrap_or(&EMPTY),
            None => &EMPTY,
        }
    }

    /// The number of rows the sheet stores. Rows at or past this index are empty.
    pub fn stored_rows(&self) -> u32 {
        self.height
    }

    /// The number of columns the sheet stores. Columns at or past this index are empty.
    pub fn stored_cols(&self) -> u32 {
        self.cols.len() as u32
    }

    fn size_where(&self, counts: impl Fn(&Col, usize) -> bool) -> (u32, u32) {
        let mut rows = 0u32;
        let mut cols = 0u32;
        for (c, col) in self.cols.iter().enumerate() {
            if let Some(r) = (0..col.len()).rev().find(|r| counts(col, *r)) {
                rows = rows.max(r as u32 + 1);
                cols = c as u32 + 1;
            }
        }
        (rows, cols)
    }

    /// `(rows, cols)` just large enough to hold every cell with a value or formula.
    pub fn used_size(&self) -> (u32, u32) {
        self.size_where(|col, r| !col.values[r].is_empty() || col.formulas[r].is_some())
    }

    /// `(rows, cols)` just large enough to hold every cell that is not blank,
    /// including cells that only carry formatting.
    pub fn extent(&self) -> (u32, u32) {
        self.size_where(|col, r| !col.is_blank(r))
    }

    /// Every cell that is not blank, row by row.
    pub fn cells(&self) -> impl Iterator<Item = (u32, u32, Cell<'_>)> {
        (0..self.height as usize).flat_map(move |r| {
            self.cols
                .iter()
                .enumerate()
                .filter(move |(_, col)| r < col.len() && !col.is_blank(r))
                .map(move |(c, col)| (r as u32, c as u32, col.view(r)))
        })
    }

    /// Drops blank cells at the ends of columns and blank columns at the end of the sheet.
    pub(crate) fn trim(&mut self) {
        for col in &mut self.cols {
            let mut len = col.len();
            while len > 0 && col.is_blank(len - 1) {
                len -= 1;
            }
            col.resize(len);
        }
        while self.cols.last().is_some_and(|c| c.len() == 0) {
            self.cols.pop();
        }
        self.height = self.cols.iter().map(Col::len).max().unwrap_or(0) as u32;
    }

    // ---- inserting and deleting rows and columns --------------------------------

    /// Makes room for `count` blank rows before row `at`. Cells only move
    /// here; references are the workbook's business.
    pub(crate) fn insert_rows(&mut self, at: u32, count: u32) {
        for col in &mut self.cols {
            col.insert_rows(at as usize, count as usize);
        }
        self.height = self.cols.iter().map(Col::len).max().unwrap_or(0) as u32;
    }

    pub(crate) fn delete_rows(&mut self, at: u32, count: u32) {
        for col in &mut self.cols {
            col.delete_rows(at as usize, count as usize);
        }
        self.height = self.cols.iter().map(Col::len).max().unwrap_or(0) as u32;
    }

    pub(crate) fn insert_cols(&mut self, at: u32, count: u32) {
        let a = at as usize;
        if a < self.cols.len() {
            self.cols.splice(a..a, (0..count).map(|_| Col::default()));
        }
    }

    pub(crate) fn delete_cols(&mut self, at: u32, count: u32) {
        let a = at as usize;
        if a < self.cols.len() {
            let end = (a + count as usize).min(self.cols.len());
            self.cols.drain(a..end);
        }
        self.height = self.cols.iter().map(Col::len).max().unwrap_or(0) as u32;
    }

    pub fn col_width(&self, col: u32) -> f32 {
        self.col_widths
            .get(&col)
            .copied()
            .unwrap_or(DEFAULT_COL_WIDTH)
    }

    pub fn row_height(&self, row: u32) -> f32 {
        self.row_heights
            .get(&row)
            .copied()
            .unwrap_or(DEFAULT_ROW_HEIGHT)
    }

    /// The merged block that covers a cell, if any.
    pub fn merge_at(&self, row: u32, col: u32) -> Option<(u32, u32, u32, u32)> {
        self.merges
            .iter()
            .copied()
            .find(|&(r1, c1, r2, c2)| row >= r1 && row <= r2 && col >= c1 && col <= c2)
    }

    /// The cell holding the array formula whose result spilled into `(row, col)`.
    pub fn spill_anchor(&self, row: u32, col: u32) -> Option<(u32, u32)> {
        self.ghosts.get(&(row, col)).copied()
    }
}
