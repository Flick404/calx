//! One sheet of cells.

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

/// A single cell: its value, the formula that produced it (if any) and its style.
#[derive(Clone, Debug, Default)]
pub struct Cell {
    pub value: Value,
    pub formula: Option<Box<Formula>>,
    pub style: StyleId,
    pub(crate) flags: u8,
}

impl Cell {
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

/// A sheet: a sparse-ish grid stored row by row.
#[derive(Clone, Debug)]
pub struct Sheet {
    pub(crate) id: SheetId,
    pub(crate) name: String,
    pub(crate) rows: Vec<Vec<Cell>>,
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
            rows: Vec::new(),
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

    #[inline]
    pub fn cell(&self, row: u32, col: u32) -> Option<&Cell> {
        self.rows
            .get(row as usize)
            .and_then(|r| r.get(col as usize))
    }

    #[inline]
    pub(crate) fn cell_mut(&mut self, row: u32, col: u32) -> Option<&mut Cell> {
        self.rows
            .get_mut(row as usize)
            .and_then(|r| r.get_mut(col as usize))
    }

    pub(crate) fn cell_or_create(&mut self, row: u32, col: u32) -> &mut Cell {
        let (r, c) = (row as usize, col as usize);
        if self.rows.len() <= r {
            self.rows.resize_with(r + 1, Vec::new);
        }
        let line = &mut self.rows[r];
        if line.len() <= c {
            line.resize_with(c + 1, Cell::default);
        }
        &mut line[c]
    }

    // ---- values and their mirrors ------------------------------------------

    /// Stores a value in a cell, creating the cell if need be. Every change
    /// to a cell's value goes through here or through `write_existing`, so
    /// that the column mirrors stay true.
    pub(crate) fn write(&mut self, row: u32, col: u32, value: Value) {
        self.mirror(row, col, &value);
        self.cell_or_create(row, col).value = value;
    }

    /// Stores a value in a cell that exists already; does nothing otherwise.
    pub(crate) fn write_existing(&mut self, row: u32, col: u32, value: Value) {
        if self.cell(row, col).is_some() {
            self.mirror(row, col, &value);
            if let Some(cell) = self.cell_mut(row, col) {
                cell.value = value;
            }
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
        let c = Arc::new(Column::of(&self.rows, i));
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
        match self.cell_mut(row, col) {
            Some(c) if c.formula.is_some() && c.flags & DIRTY == 0 => {
                c.flags |= DIRTY;
                self.count_dirty(col, 1);
                true
            }
            _ => false,
        }
    }

    /// Clears the flags a cell carries while it waits to be recalculated.
    pub(crate) fn settle_flags(&mut self, row: u32, col: u32) {
        if let Some(c) = self.cell_mut(row, col) {
            let was_dirty = c.flags & DIRTY != 0;
            c.flags &= !(DIRTY | IN_PROGRESS);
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

    /// The value of a cell; empty for cells that were never touched.
    pub fn value(&self, row: u32, col: u32) -> &Value {
        self.cell(row, col).map(|c| &c.value).unwrap_or(&EMPTY)
    }

    /// The number of rows the sheet stores. Rows at or past this index are empty.
    pub fn stored_rows(&self) -> u32 {
        self.rows.len() as u32
    }

    /// The length of the longest stored row. Columns at or past this index are empty.
    pub fn stored_cols(&self) -> u32 {
        self.rows.iter().map(|r| r.len()).max().unwrap_or(0) as u32
    }

    /// `(rows, cols)` just large enough to hold every cell with a value or formula.
    pub fn used_size(&self) -> (u32, u32) {
        let mut rows = 0u32;
        let mut cols = 0u32;
        for (r, line) in self.rows.iter().enumerate() {
            if let Some(c) = line
                .iter()
                .rposition(|c| !c.value.is_empty() || c.formula.is_some())
            {
                rows = r as u32 + 1;
                cols = cols.max(c as u32 + 1);
            }
        }
        (rows, cols)
    }

    /// `(rows, cols)` just large enough to hold every cell that is not blank,
    /// including cells that only carry formatting.
    pub fn extent(&self) -> (u32, u32) {
        let mut rows = 0u32;
        let mut cols = 0u32;
        for (r, line) in self.rows.iter().enumerate() {
            if let Some(c) = line.iter().rposition(|c| !c.is_blank()) {
                rows = r as u32 + 1;
                cols = cols.max(c as u32 + 1);
            }
        }
        (rows, cols)
    }

    /// Every cell that is not blank, row by row.
    pub fn cells(&self) -> impl Iterator<Item = (u32, u32, &Cell)> {
        self.rows.iter().enumerate().flat_map(|(r, line)| {
            line.iter()
                .enumerate()
                .filter(|(_, c)| !c.is_blank())
                .map(move |(c, cell)| (r as u32, c as u32, cell))
        })
    }

    /// Drops blank cells at the ends of rows and blank rows at the end of the sheet.
    pub(crate) fn trim(&mut self) {
        for line in &mut self.rows {
            while line.last().is_some_and(Cell::is_blank) {
                line.pop();
            }
        }
        while self.rows.last().is_some_and(Vec::is_empty) {
            self.rows.pop();
        }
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
