//! The workbook: sheets, editing, recalculation and undo.
//!
//! # How recalculation works
//!
//! Every edit records the cells it touched. `recalc` walks the dependency
//! index outwards from those cells and flags every formula downstream as
//! dirty. It then evaluates the dirty formulas one at a time. If a formula
//! turns out to read a cell that is itself still dirty, its evaluation is
//! set aside, the cell it was waiting for is evaluated first, and it is
//! tried again. An explicit stack does the bookkeeping, so long chains of
//! formulas never recurse, and a formula that ends up waiting for itself
//! is a circular reference.
//!
//! Because the order is discovered while evaluating, formulas that read
//! cells they do not name (`INDIRECT`, `OFFSET`, spilled arrays) need no
//! special treatment.

use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};

use crate::addr::{Area, SheetId, MAX_COLS, MAX_ROWS};
use crate::ast::{Expr, Printer, SheetRef, StructuralEdit};
use crate::bulk;
use crate::column::{Column, BLOCK};
use crate::deps::{CellKey, Deps};
use crate::eval::EvalCtx;
use crate::input::parse_literal;
use crate::numfmt::{self, FormatKind, Formatted};
use crate::parser::{parse_formula, ParseContext, ParseError};
use crate::sheet::{Cell, Formula, Sheet, DIRTY, GHOST, IN_PROGRESS, REG};
use crate::style::{Style, StyleId, StylePool};
use crate::util::{next_random, FxHashMap, FxHashSet};
use crate::value::{ErrorKind, Value};

/// A named formula, usually a named range.
#[derive(Clone, Debug)]
pub struct DefinedName {
    pub name: String,
    pub expr: Expr,
}

/// What a cell holds, as far as editing is concerned.
#[derive(Clone, Debug)]
pub enum Content {
    Empty,
    Value(Value),
    Formula(Expr),
}

#[derive(Clone, Debug)]
pub(crate) struct CellSnap {
    pub content: Content,
    pub style: StyleId,
}

#[derive(Debug)]
struct State {
    sheets: Vec<Sheet>,
    id_index: Vec<u32>,
    names: Vec<DefinedName>,
}

#[derive(Debug)]
enum Change {
    Cell {
        sheet: SheetId,
        row: u32,
        col: u32,
        before: CellSnap,
        after: CellSnap,
    },
    ColWidth {
        sheet: SheetId,
        col: u32,
        before: Option<f32>,
        after: Option<f32>,
    },
    RowHeight {
        sheet: SheetId,
        row: u32,
        before: Option<f32>,
        after: Option<f32>,
    },
    /// A whole-workbook snapshot, used for structural edits.
    Snapshot {
        before: Option<Box<State>>,
        after: Option<Box<State>>,
    },
}

#[derive(Default)]
struct History {
    undo: Vec<Vec<Change>>,
    redo: Vec<Vec<Change>>,
    open: Vec<Change>,
    depth: u32,
}

/// Figures from the most recent recalculation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecalcStats {
    /// Formulas that needed recalculating.
    pub dirty: usize,
    /// Evaluations performed (retries after a deferral count again).
    pub evaluated: usize,
    /// Whether every formula in the workbook was recalculated.
    pub full: bool,
}

const UNDO_LIMIT: usize = 200;
const SNAPSHOT_LIMIT: usize = 12;
/// The largest block an array formula may spill into.
const MAX_SPILL: usize = 2_000_000;
/// Work allowed while tracing dependents before falling back to a full recalculation.
const TRACE_BUDGET: usize = 30_000_000;
/// A group with at least this many rows to recalculate uses all cores.
const PARALLEL_ROWS: usize = 4096;
/// The shortest run of filled-down formulas that is recalculated in bulk.
const GROUP_MIN: u32 = 8;

/// Results of a group that are not in its cells yet. The cells of several
/// groups are written in one pass over the rows, which is far cheaper than
/// one pass for each.
struct Unstored {
    si: usize,
    col: u32,
    /// `(first row, rows)` of each block.
    spans: Vec<(usize, usize)>,
    blocks: Vec<bulk::Block>,
}

/// A group of filled-down formulas that reads a column, `drow` rows from
/// each formula's own row.
#[derive(Clone, Copy, Debug)]
struct Reader {
    sheet: SheetId,
    group: usize,
    drow: i32,
}

/// A group that is ready to run.
struct Ready {
    col: u32,
    prog: Arc<bulk::Program>,
    lo: u32,
    hi: u32,
    /// The value of each row-independent part of the formula.
    fixed: Vec<Value>,
}

enum Prepared {
    Ready(Ready),
    /// What has to be recalculated first.
    Waits(Vec<CellKey>),
    /// The formula needs something a program cannot do.
    Unfit,
    /// The group has nothing waiting.
    Idle,
}

/// Groups that are ready to run, each with its number in its sheet.
type Team = Vec<(usize, Ready)>;

/// A group's column, out of its sheet for the length of a run.
struct Lifted {
    g: usize,
    ready: Ready,
    values: Vec<Value>,
    mirror: Option<Column>,
    /// The mirrors behind the columns the program reads.
    cols: Vec<Arc<Column>>,
    /// Spans `(first row, rows)` whose results are in the mirror but not in
    /// the cells yet.
    late: Vec<(usize, usize)>,
    /// Whether every row of the group is being recalculated.
    whole: bool,
}

/// Works out a lifted group's rows from the top down, on this thread.
fn fill_chain(
    run: &bulk::Run,
    lifted: &mut Lifted,
    guesses: &[Mutex<Option<bulk::Ahead>>],
) -> Result<bool, bulk::Bail> {
    let Lifted {
        ready,
        values,
        mirror,
        late,
        ..
    } = lifted;
    let own = mirror.as_mut().ok_or(bulk::Bail)?;
    let lo = ready.lo as usize;
    // What another core has added up for the block that starts at a row.
    let ahead = |first: usize| {
        guesses
            .get(first / BLOCK - lo / BLOCK)?
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
    };
    bulk::compute_chain(run, lo, ready.hi as usize, own, values, late, &ahead)
}

/// Blocks of a running total for another core to add up, ahead of the
/// thread that works down the column (see `bulk::sum_ahead`).
struct AheadItem<'p> {
    run: &'p bulk::Run<'p>,
    slots: &'p [Mutex<Option<bulk::Ahead>>],
    blocks: AheadBatch,
}

/// Blocks to add up ahead: for each, `(slot, first row, rows, the total
/// taken to stand above it)`.
type AheadBatch = Vec<(usize, usize, usize, f64)>;

/// For a running total that is recalculated from its first row to its
/// last: the blocks other cores can add up ahead, each with what the row
/// above it holds now, in batches of a few.
fn plan_ahead(lifted: &Lifted) -> Vec<AheadBatch> {
    let (lo, hi) = (lifted.ready.lo as usize, lifted.ready.hi as usize);
    let Some(mirror) = lifted.mirror.as_ref() else {
        return Vec::new();
    };
    if !lifted.whole
        || !lifted.ready.prog.adds_up()
        || hi - lo + 1 < PARALLEL_ROWS
        || crate::pool::width() < 2
    {
        return Vec::new();
    }
    let mut blocks = Vec::new();
    for (slot, (first, n)) in bulk::blocks(lo, hi).into_iter().enumerate() {
        let start = match first.checked_sub(1).map(|r| mirror.kind(r)) {
            Some(crate::column::NUM) => mirror.nums[first - 1],
            Some(crate::column::EMPTY) | None => 0.0,
            _ => continue,
        };
        blocks.push((slot, first, n, start));
    }
    let per = blocks.len().div_ceil(16).max(1);
    blocks.chunks(per).map(|batch| batch.to_vec()).collect()
}

/// Writes into the cells the numbers that a run from the top down left in
/// the mirror only, on all cores.
fn write_late(lifted: &mut Lifted) {
    let Some(mirror) = lifted.mirror.as_ref() else {
        return;
    };
    let late = std::mem::take(&mut lifted.late);
    let mut items: Vec<(&mut [Value], &[f64])> = Vec::with_capacity(late.len());
    let mut rest: &mut [Value] = &mut lifted.values[..];
    let (mut at, mut rows) = (0usize, 0usize);
    // The spans come in order and do not overlap.
    for (first, n) in late {
        let (_, tail) = rest.split_at_mut(first - at);
        let (mine, tail) = tail.split_at_mut(n);
        rest = tail;
        at = first + n;
        rows += n;
        items.push((mine, &mirror.nums[first..first + n]));
    }
    let write = |(cells, nums): (&mut [Value], &[f64])| {
        for (cell, x) in cells.iter_mut().zip(nums) {
            if !matches!(cell, Value::Number(old) if old.to_bits() == x.to_bits()) {
                *cell = Value::Number(*x);
            }
        }
    };
    if rows >= PARALLEL_ROWS {
        crate::pool::for_each(items, write);
    } else {
        items.into_iter().for_each(write);
    }
}

/// What a single formula evaluated away from the main loop came to: its
/// value, what it read that was still waiting, and whether it used arrays.
type Evaluated = (Value, Vec<CellKey>, bool);

/// Works out the rows of several lifted groups a piece at a time on all
/// cores, each core writing its own stretch of a column and of its mirror,
/// and evaluates the single formulas `singles` beside them. The calling
/// thread does `meanwhile` first and then joins in. For each group,
/// returns whether every result was a number; for each single formula,
/// what it came to.
fn fill_blocks(
    wb: &Workbook,
    sid: SheetId,
    lifted: &mut [Lifted],
    singles: &[CellKey],
    ahead: Vec<AheadItem<'_>>,
    meanwhile: impl FnOnce(),
) -> (Vec<Result<bool, bulk::Bail>>, Vec<Option<Evaluated>>) {
    type Slot = Option<Result<bool, bulk::Bail>>;
    enum Work<'p> {
        Piece {
            slot: &'p mut Slot,
            which: usize,
            first: usize,
            cells: &'p mut [Value],
            mirror: Option<(&'p mut [f64], &'p mut [u8])>,
        },
        Single(&'p mut Option<Evaluated>, CellKey),
        Ahead(AheadItem<'p>),
    }
    let spans: Vec<Vec<(usize, usize)>> = lifted
        .iter()
        .map(|l| {
            bulk::pieces(
                l.ready.lo as usize,
                l.ready.hi as usize,
                l.ready.prog.piece_rows(),
            )
        })
        .collect();
    let mut slots: Vec<Vec<Slot>> = spans
        .iter()
        .map(|s| (0..s.len()).map(|_| None).collect())
        .collect();
    let mut found: Vec<Option<Evaluated>> = (0..singles.len()).map(|_| None).collect();
    let mut runs: Vec<bulk::Run> = Vec::with_capacity(lifted.len());
    let mut items: Vec<Work<'_>> = Vec::new();
    // First what the calling thread is waiting for, then the single
    // formulas, each of which is one large item.
    let urgent = ahead.len() + singles.len();
    items.extend(ahead.into_iter().map(Work::Ahead));
    for (slot, key) in found.iter_mut().zip(singles) {
        items.push(Work::Single(slot, *key));
    }
    let mut rows = 0usize;
    for (which, ((l, spans), slots)) in lifted
        .iter_mut()
        .zip(&spans)
        .zip(slots.iter_mut())
        .enumerate()
    {
        let Lifted {
            ready,
            values,
            mirror,
            cols,
            ..
        } = l;
        let (lo, hi) = (ready.lo as usize, ready.hi as usize);
        rows += hi - lo + 1;
        let fixed = std::mem::take(&mut ready.fixed);
        runs.push(bulk::Run {
            wb,
            prog: &ready.prog,
            sheet: sid,
            col: ready.col,
            cols: std::mem::take(cols),
            fixed,
        });
        let mut cells = &mut values[lo..=hi];
        let mut parts = mirror
            .as_mut()
            .map(|m| (&mut m.nums[lo..=hi], &mut m.kinds[lo..=hi]));
        for (slot, &(first, n)) in slots.iter_mut().zip(spans) {
            let (c, c_rest) = cells.split_at_mut(n);
            cells = c_rest;
            let mine = parts.take().map(|(x, k)| {
                let (x, x_rest) = x.split_at_mut(n);
                let (k, k_rest) = k.split_at_mut(n);
                parts = Some((x_rest, k_rest));
                (x, k)
            });
            items.push(Work::Piece {
                slot,
                which,
                first,
                cells: c,
                mirror: mine,
            });
        }
    }
    let work = |item: Work<'_>| match item {
        Work::Piece {
            slot,
            which,
            first,
            cells,
            mirror,
        } => {
            *slot = Some(
                bulk::compute_block(&runs[which], first, cells.len())
                    .map(|block| bulk::write_block(block, cells, mirror)),
            );
        }
        Work::Single(slot, key) => *slot = Some(wb.eval_cell(key)),
        Work::Ahead(item) => {
            for (slot, first, n, start) in item.blocks {
                if let Some(sums) = bulk::sum_ahead(item.run, first, n, start) {
                    *item.slots[slot].lock().unwrap_or_else(|p| p.into_inner()) = Some(sums);
                }
            }
        }
    };
    if rows >= PARALLEL_ROWS || urgent > 0 {
        crate::pool::for_each_with(urgent, items, work, meanwhile);
    } else {
        meanwhile();
        items.into_iter().for_each(work);
    }
    let outcomes = slots
        .into_iter()
        .map(|slots| {
            let mut all_numbers = true;
            for slot in slots {
                all_numbers &= slot.unwrap_or(Err(bulk::Bail))?;
            }
            Ok(all_numbers)
        })
        .collect();
    (outcomes, found)
}

/// A spreadsheet document.
pub struct Workbook {
    sheets: Vec<Sheet>,
    /// Sheet id -> position in `sheets`; `u32::MAX` once the sheet is gone.
    id_index: Vec<u32>,
    styles: StylePool,
    names: Vec<DefinedName>,
    deps: Deps,
    volatile: FxHashSet<CellKey>,
    /// Cells changed since the last recalculation.
    seeds: Vec<CellKey>,
    all_dirty: bool,
    /// For each column, the groups whose rows read it.
    readers: FxHashMap<(SheetId, u32), Vec<Reader>>,
    /// For each column, the groups (sheet and group) whose programs contain
    /// the formula of a group in that column.
    inliners: FxHashMap<(SheetId, u32), Vec<(SheetId, usize)>>,
    /// Formulas put since the last recalculation. They are neither in the
    /// dependency index nor in a group until `regroup` settles them.
    pending: Vec<CellKey>,
    /// Every formula in the workbook is to be settled afresh.
    all_pending: bool,
    group_min: u32,
    /// Results of groups recalculated so far that `flush` has yet to put in the cells.
    unstored: Vec<Unstored>,
    /// During a recalculation: the single formulas waiting that each read a
    /// great many cells.
    weighty: Vec<CellKey>,
    /// The formulas registered one by one, listed when a full recalculation needs them.
    scalars: Option<Vec<CellKey>>,
    clock: Option<f64>,
    rng: AtomicU64,
    history: History,
    recording: bool,
    stats: RecalcStats,
}

impl Default for Workbook {
    fn default() -> Workbook {
        Workbook::new()
    }
}

impl ParseContext for Workbook {
    fn sheet_id(&self, name: &str) -> Option<SheetId> {
        self.sheets
            .iter()
            .find(|s| crate::util::eq_text(&s.name, name))
            .map(|s| s.id)
    }
}

fn content_of(c: Cell<'_>) -> Content {
    if let Some(f) = c.formula {
        Content::Formula(f.expr.clone())
    } else if c.flags & GHOST != 0 || c.value.is_empty() {
        Content::Empty
    } else {
        Content::Value(c.value.clone())
    }
}

/// What a spilled or computed value looks like once it sits in a cell.
fn settle(v: &Value) -> Value {
    match v {
        Value::Empty => Value::Number(0.0),
        Value::Array(a) => {
            if a.is_empty() {
                Value::Error(ErrorKind::Calc)
            } else {
                settle(a.get(0, 0))
            }
        }
        other => other.clone(),
    }
}

impl Workbook {
    /// A workbook with one empty sheet.
    pub fn new() -> Workbook {
        let mut wb = Workbook::empty();
        wb.add_sheet("Sheet1")
            .expect("a fresh workbook accepts its first sheet");
        wb.clear_history();
        wb
    }

    /// A workbook with no sheets at all. File loaders start from this.
    pub fn empty() -> Workbook {
        Workbook {
            sheets: Vec::new(),
            id_index: Vec::new(),
            styles: StylePool::default(),
            names: Vec::new(),
            deps: Deps::default(),
            volatile: FxHashSet::default(),
            seeds: Vec::new(),
            all_dirty: false,
            readers: FxHashMap::default(),
            inliners: FxHashMap::default(),
            pending: Vec::new(),
            all_pending: false,
            group_min: GROUP_MIN,
            unstored: Vec::new(),
            weighty: Vec::new(),
            scalars: None,
            clock: None,
            rng: AtomicU64::new(0x2545_F491_4F6C_DD1D),
            history: History::default(),
            recording: true,
            stats: RecalcStats::default(),
        }
    }

    // ---- sheets --------------------------------------------------------

    pub fn sheet_count(&self) -> usize {
        self.sheets.len()
    }

    pub fn sheets(&self) -> &[Sheet] {
        &self.sheets
    }

    pub fn sheet(&self, index: usize) -> &Sheet {
        &self.sheets[index]
    }

    /// Mutable access for layout properties (widths, frozen panes, merges).
    /// Cell contents are changed through the workbook so that formulas stay consistent.
    pub fn sheet_mut(&mut self, index: usize) -> &mut Sheet {
        &mut self.sheets[index]
    }

    #[inline]
    pub fn sheet_by_id(&self, id: SheetId) -> Option<&Sheet> {
        match self.id_index.get(id as usize) {
            Some(&i) if i != u32::MAX => self.sheets.get(i as usize),
            _ => None,
        }
    }

    /// The position of the sheet with this id.
    pub fn index_of(&self, id: SheetId) -> Option<usize> {
        match self.id_index.get(id as usize) {
            Some(&i) if i != u32::MAX => Some(i as usize),
            _ => None,
        }
    }

    /// The position of the sheet with this name (case-insensitive).
    pub fn sheet_index(&self, name: &str) -> Option<usize> {
        self.sheets
            .iter()
            .position(|s| crate::util::eq_text(&s.name, name))
    }

    fn reindex(&mut self) {
        self.id_index.fill(u32::MAX);
        for (i, s) in self.sheets.iter().enumerate() {
            self.id_index[s.id as usize] = i as u32;
        }
    }

    /// Checks a sheet name: 1–31 characters, none of `[ ] : * ? / \`, not
    /// already in use. `ignore` is the sheet being renamed.
    pub fn validate_sheet_name(&self, name: &str, ignore: Option<usize>) -> Result<(), String> {
        if name.trim().is_empty() {
            return Err("A sheet name cannot be empty.".into());
        }
        if name.chars().count() > 31 {
            return Err("A sheet name can be at most 31 characters long.".into());
        }
        if name.contains(['[', ']', ':', '*', '?', '/', '\\']) {
            return Err("A sheet name cannot contain [ ] : * ? / or \\.".into());
        }
        if name.starts_with('\'') || name.ends_with('\'') {
            return Err("A sheet name cannot begin or end with an apostrophe.".into());
        }
        if let Some(i) = self.sheet_index(name) {
            if Some(i) != ignore {
                return Err(format!("There is already a sheet called \"{name}\"."));
            }
        }
        Ok(())
    }

    /// A name such as `Sheet3` that no sheet uses yet.
    pub fn unique_sheet_name(&self) -> String {
        let mut n = self.sheets.len() + 1;
        loop {
            let name = format!("Sheet{n}");
            if self.sheet_index(&name).is_none() {
                return name;
            }
            n += 1;
        }
    }

    /// Adds a sheet at the end and returns its position.
    pub fn add_sheet(&mut self, name: &str) -> Result<usize, String> {
        self.validate_sheet_name(name, None)?;
        self.begin_group();
        self.snapshot();
        let id = self.id_index.len() as SheetId;
        self.sheets.push(Sheet::new(id, name));
        self.id_index.push((self.sheets.len() - 1) as u32);
        self.resolve_missing_sheets();
        self.end_group();
        Ok(self.sheets.len() - 1)
    }

    /// Removes a sheet. Formulas that referred to it show `#REF!`.
    pub fn remove_sheet(&mut self, index: usize) -> Result<(), String> {
        if self.sheets.len() <= 1 {
            return Err("A workbook needs at least one sheet.".into());
        }
        if index >= self.sheets.len() {
            return Err("There is no such sheet.".into());
        }
        self.begin_group();
        self.snapshot();
        self.sheets.remove(index);
        self.reindex();
        self.rebuild();
        self.end_group();
        Ok(())
    }

    pub fn rename_sheet(&mut self, index: usize, name: &str) -> Result<(), String> {
        self.validate_sheet_name(name, Some(index))?;
        self.begin_group();
        self.snapshot();
        self.sheets[index].name = name.to_string();
        self.resolve_missing_sheets();
        self.all_dirty = true;
        self.end_group();
        Ok(())
    }

    /// Moves a sheet tab to another position.
    pub fn move_sheet(&mut self, from: usize, to: usize) {
        if from >= self.sheets.len() || to >= self.sheets.len() || from == to {
            return;
        }
        self.begin_group();
        self.snapshot();
        let s = self.sheets.remove(from);
        self.sheets.insert(to, s);
        self.reindex();
        self.all_dirty = true;
        self.end_group();
    }

    /// Points formulas at sheets that did not exist when they were typed.
    fn resolve_missing_sheets(&mut self) {
        let names: Vec<(String, SheetId)> =
            self.sheets.iter().map(|s| (s.name.clone(), s.id)).collect();
        let lookup = |n: &str| {
            names
                .iter()
                .find(|(name, _)| crate::util::eq_text(name, n))
                .map(|(_, id)| *id)
        };
        let mut changed = false;
        for s in &mut self.sheets {
            s.each_formula_mut(&mut |_, _, f| changed |= f.expr.resolve_sheets(&lookup));
        }
        for n in &mut self.names {
            changed |= n.expr.resolve_sheets(&lookup);
        }
        if changed {
            self.rebuild();
        }
    }

    // ---- reading cells -------------------------------------------------

    pub fn cell(&self, sheet: usize, row: u32, col: u32) -> Option<Cell<'_>> {
        self.sheets.get(sheet).and_then(|s| s.cell(row, col))
    }

    /// The current value of a cell.
    pub fn value(&self, sheet: usize, row: u32, col: u32) -> &Value {
        self.sheets[sheet].value(row, col)
    }

    pub fn styles(&self) -> &StylePool {
        &self.styles
    }

    pub fn intern_style(&mut self, style: Style) -> StyleId {
        self.styles.intern(style)
    }

    pub fn style_id(&self, sheet: usize, row: u32, col: u32) -> StyleId {
        self.cell(sheet, row, col).map(|c| c.style).unwrap_or(0)
    }

    pub fn style(&self, sheet: usize, row: u32, col: u32) -> &Style {
        self.styles.get(self.style_id(sheet, row, col))
    }

    /// Formula text for an expression, without the leading `=`.
    pub fn print_expr(&self, expr: &Expr, xlsx: bool) -> String {
        let lookup = |id: SheetId| self.sheet_by_id(id).map(|s| s.name.clone());
        Printer {
            sheet_name: &lookup,
            xlsx,
        }
        .print(expr)
    }

    /// The cell's formula with its leading `=`, if it has one.
    pub fn formula_text(&self, sheet: usize, row: u32, col: u32) -> Option<String> {
        let f = self.cell(sheet, row, col)?.formula?;
        Some(format!("={}", self.print_expr(&f.expr, false)))
    }

    /// The text to show when the cell is edited: the formula, or the
    /// constant in a form that reads back as the same value.
    pub fn input_text(&self, sheet: usize, row: u32, col: u32) -> String {
        let Some(cell) = self.cell(sheet, row, col) else {
            return String::new();
        };
        if let Some(f) = &cell.formula {
            return format!("={}", self.print_expr(&f.expr, false));
        }
        if cell.flags & GHOST != 0 {
            return String::new();
        }
        match &cell.value {
            Value::Empty => String::new(),
            Value::Bool(b) => if *b { "TRUE" } else { "FALSE" }.to_string(),
            Value::Error(e) => e.as_str().to_string(),
            Value::Array(_) => String::new(),
            Value::Number(n) => {
                let code = &self.styles.get(cell.style).num_fmt;
                match numfmt::format_kind(code) {
                    FormatKind::Date | FormatKind::DateTime
                        if (0.0..=crate::date::MAX_SERIAL).contains(n) =>
                    {
                        if n.fract() == 0.0 {
                            numfmt::format_number(*n, "yyyy-mm-dd").text
                        } else {
                            numfmt::format_number(*n, "yyyy-mm-dd hh:mm:ss").text
                        }
                    }
                    FormatKind::Time if (0.0..1.0).contains(n) => {
                        numfmt::format_number(*n, "hh:mm:ss").text
                    }
                    FormatKind::Percent => format!("{}%", numfmt::number_to_text(*n * 100.0)),
                    _ => numfmt::number_to_text(*n),
                }
            }
            Value::Text(s) => {
                // Text that would read back as something else gets an apostrophe.
                let reads_back = matches!(&parse_literal(s).value, Value::Text(t) if **t == **s);
                if !reads_back || s.starts_with('=') {
                    format!("'{s}")
                } else {
                    s.to_string()
                }
            }
        }
    }

    /// The cell's value formatted with its number format.
    pub fn formatted(&self, sheet: usize, row: u32, col: u32) -> Formatted {
        match self.cell(sheet, row, col) {
            None => Formatted {
                text: String::new(),
                color: None,
            },
            Some(c) => numfmt::format_value(c.value, &self.styles.get(c.style).num_fmt),
        }
    }

    /// The text the cell shows.
    pub fn display_text(&self, sheet: usize, row: u32, col: u32) -> String {
        self.formatted(sheet, row, col).text
    }

    // ---- parsing -------------------------------------------------------

    /// Parses a formula in the context of this workbook.
    pub fn parse(&self, text: &str) -> Result<Expr, ParseError> {
        parse_formula(text, self)
    }

    /// Evaluates a formula as if it sat in cell A1 of a sheet, without
    /// storing it. Useful for one-off calculations.
    pub fn evaluate(&self, formula: &str, sheet: usize) -> Result<Value, ParseError> {
        let expr = self.parse(formula)?;
        let mut ctx = EvalCtx::new(self, self.sheets[sheet].id, 0, 0);
        let op = ctx.eval(&expr);
        Ok(ctx.finish(op))
    }

    /// The area a piece of reference text such as `Sheet2!B2:C5` names.
    pub fn resolve_reference(&self, text: &str, own_sheet: SheetId) -> Option<Area> {
        let expr = self.parse(text).ok()?;
        self.expr_area(&expr, own_sheet, 0)
    }

    fn expr_area(&self, expr: &Expr, own: SheetId, depth: u32) -> Option<Area> {
        let sheet_of = |s: &Option<SheetRef>| match s {
            None => Some(own),
            Some(SheetRef::Id(id)) => self.sheet_by_id(*id).map(|_| *id),
            Some(SheetRef::Missing(_)) => None,
        };
        match expr {
            Expr::Cell { sheet, at } => Some(Area::cell(sheet_of(sheet)?, at.row, at.col)),
            Expr::Range { sheet, a, b, .. } => {
                Some(Area::new(sheet_of(sheet)?, a.row, a.col, b.row, b.col))
            }
            Expr::Paren(x) => self.expr_area(x, own, depth),
            Expr::Name(n) if depth < 8 => self.expr_area(self.defined_name(n)?, own, depth + 1),
            _ => None,
        }
    }

    // ---- names ---------------------------------------------------------

    pub fn names(&self) -> &[DefinedName] {
        &self.names
    }

    pub fn defined_name(&self, name: &str) -> Option<&Expr> {
        self.names
            .iter()
            .find(|n| n.name.eq_ignore_ascii_case(name))
            .map(|n| &n.expr)
    }

    /// Defines or redefines a name, e.g. `define_name("Rate", "Sheet1!$B$1")`.
    pub fn define_name(&mut self, name: &str, formula: &str) -> Result<(), ParseError> {
        let valid = name
            .chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
            && crate::addr::parse_cell(name).is_none();
        if !valid {
            return Err(ParseError {
                message: format!("\"{name}\" is not a valid name."),
                pos: 0,
            });
        }
        let expr = self.parse(formula)?;
        self.set_name_expr(name, expr);
        Ok(())
    }

    /// Defines a name from an expression that is already parsed.
    pub fn set_name_expr(&mut self, name: &str, expr: Expr) {
        self.begin_group();
        self.snapshot();
        match self
            .names
            .iter_mut()
            .find(|n| n.name.eq_ignore_ascii_case(name))
        {
            Some(n) => n.expr = expr,
            None => self.names.push(DefinedName {
                name: name.to_string(),
                expr,
            }),
        }
        self.rebuild();
        self.end_group();
    }

    pub fn remove_name(&mut self, name: &str) -> bool {
        let Some(p) = self
            .names
            .iter()
            .position(|n| n.name.eq_ignore_ascii_case(name))
        else {
            return false;
        };
        self.begin_group();
        self.snapshot();
        self.names.remove(p);
        self.rebuild();
        self.end_group();
        true
    }

    // ---- editing cells -------------------------------------------------

    /// Sets a cell from what a user typed: `=…` is a formula, anything
    /// else is interpreted as a number, date, TRUE/FALSE or text.
    pub fn set_input(
        &mut self,
        sheet: usize,
        row: u32,
        col: u32,
        text: &str,
    ) -> Result<(), ParseError> {
        if text.starts_with('=') && text.len() > 1 {
            let expr = self.parse(text)?;
            self.set_content(sheet, row, col, Content::Formula(expr));
            return Ok(());
        }
        let lit = parse_literal(text);
        self.begin_group();
        let style = match lit.format {
            Some(code) if self.style(sheet, row, col).is_general() => {
                let mut s = self.style(sheet, row, col).clone();
                s.num_fmt = Arc::from(code.as_str());
                Some(self.styles.intern(s))
            }
            _ => None,
        };
        let content = if lit.value.is_empty() {
            Content::Empty
        } else {
            Content::Value(lit.value)
        };
        self.put(sheet, row, col, Some(content), style);
        self.end_group();
        Ok(())
    }

    pub fn set_value(&mut self, sheet: usize, row: u32, col: u32, value: Value) {
        let content = match value {
            Value::Empty => Content::Empty,
            Value::Array(a) => Content::Value(a.get(0, 0).clone()),
            v => Content::Value(v),
        };
        self.set_content(sheet, row, col, content);
    }

    pub fn set_formula(
        &mut self,
        sheet: usize,
        row: u32,
        col: u32,
        text: &str,
    ) -> Result<(), ParseError> {
        let expr = self.parse(text)?;
        self.set_content(sheet, row, col, Content::Formula(expr));
        Ok(())
    }

    /// Like `set_formula`, but text that cannot be parsed is kept verbatim
    /// (it evaluates to `#NAME?`). File loaders use this so that nothing is lost.
    /// Returns whether the formula parsed.
    pub fn set_formula_lenient(&mut self, sheet: usize, row: u32, col: u32, text: &str) -> bool {
        let body = text.strip_prefix('=').unwrap_or(text);
        match self.parse(body) {
            Ok(expr) => {
                self.set_content(sheet, row, col, Content::Formula(expr));
                true
            }
            Err(_) => {
                self.set_content(
                    sheet,
                    row,
                    col,
                    Content::Formula(Expr::Raw(Arc::from(body))),
                );
                false
            }
        }
    }

    pub fn set_content(&mut self, sheet: usize, row: u32, col: u32, content: Content) {
        self.begin_group();
        self.put(sheet, row, col, Some(content), None);
        self.end_group();
    }

    pub fn set_style(&mut self, sheet: usize, row: u32, col: u32, style: Style) {
        let id = self.styles.intern(style);
        self.set_style_id(sheet, row, col, id);
    }

    pub fn set_style_id(&mut self, sheet: usize, row: u32, col: u32, style: StyleId) {
        self.begin_group();
        self.put(sheet, row, col, None, Some(style));
        self.end_group();
    }

    /// The block `(r1, c1, r2, c2)` cut down to where a whole-row or
    /// whole-column selection can sensibly be applied cell by cell.
    fn practical(&self, sheet: usize, area: (u32, u32, u32, u32)) -> (u32, u32, u32, u32) {
        let (rows, cols) = self.sheets[sheet].extent();
        let (r1, c1, r2, c2) = area;
        (
            r1,
            c1,
            r2.min(rows.max(200).max(r1 + 1) - 1),
            c2.min(cols.max(52).max(c1 + 1) - 1),
        )
    }

    /// Changes the style of every cell in a block.
    pub fn update_styles(
        &mut self,
        sheet: usize,
        area: (u32, u32, u32, u32),
        f: &dyn Fn(&mut Style),
    ) {
        let (r1, c1, r2, c2) = self.practical(sheet, area);
        let mut cache: std::collections::HashMap<StyleId, StyleId> =
            std::collections::HashMap::new();
        self.begin_group();
        for r in r1..=r2 {
            for c in c1..=c2 {
                let old = self.style_id(sheet, r, c);
                let new = match cache.get(&old) {
                    Some(&id) => id,
                    None => {
                        let mut s = self.styles.get(old).clone();
                        f(&mut s);
                        let id = self.styles.intern(s);
                        cache.insert(old, id);
                        id
                    }
                };
                if new != old {
                    self.put(sheet, r, c, None, Some(new));
                }
            }
        }
        self.end_group();
    }

    /// Clears the contents and/or the formatting of a block.
    pub fn clear(
        &mut self,
        sheet: usize,
        area: (u32, u32, u32, u32),
        contents: bool,
        formats: bool,
    ) {
        let (r1, c1, r2, c2) = area;
        let stored = self.sheets[sheet].stored_rows();
        if stored == 0 || r1 >= stored {
            return;
        }
        let cols = self.sheets[sheet].stored_cols();
        if cols == 0 || c1 >= cols {
            return;
        }
        self.begin_group();
        for r in r1..=r2.min(stored - 1) {
            for c in c1..=c2.min(cols - 1) {
                if !self.sheets[sheet].has(r, c) {
                    continue;
                }
                self.put(
                    sheet,
                    r,
                    c,
                    if contents { Some(Content::Empty) } else { None },
                    if formats { Some(0) } else { None },
                );
            }
        }
        self.end_group();
    }

    pub fn set_col_width(&mut self, sheet: usize, col: u32, width: Option<f32>) {
        let before = self.sheets[sheet].col_widths.get(&col).copied();
        match width {
            Some(w) => self.sheets[sheet].col_widths.insert(col, w),
            None => self.sheets[sheet].col_widths.remove(&col),
        };
        if self.recording {
            self.begin_group();
            let id = self.sheets[sheet].id;
            self.history.open.push(Change::ColWidth {
                sheet: id,
                col,
                before,
                after: width,
            });
            self.end_group();
        }
    }

    pub fn set_row_height(&mut self, sheet: usize, row: u32, height: Option<f32>) {
        let before = self.sheets[sheet].row_heights.get(&row).copied();
        match height {
            Some(h) => self.sheets[sheet].row_heights.insert(row, h),
            None => self.sheets[sheet].row_heights.remove(&row),
        };
        if self.recording {
            self.begin_group();
            let id = self.sheets[sheet].id;
            self.history.open.push(Change::RowHeight {
                sheet: id,
                row,
                before,
                after: height,
            });
            self.end_group();
        }
    }

    pub(crate) fn snap(&self, si: usize, row: u32, col: u32) -> CellSnap {
        match self.sheets[si].cell(row, col) {
            None => CellSnap {
                content: Content::Empty,
                style: 0,
            },
            Some(c) => CellSnap {
                content: content_of(c),
                style: c.style,
            },
        }
    }

    /// The single place cell contents and styles change.
    pub(crate) fn put(
        &mut self,
        si: usize,
        row: u32,
        col: u32,
        content: Option<Content>,
        style: Option<StyleId>,
    ) {
        if row >= MAX_ROWS || col >= MAX_COLS || si >= self.sheets.len() {
            return;
        }
        let sid = self.sheets[si].id;
        let key = (sid, row, col);
        let exists = self.sheets[si].has(row, col);
        if !exists
            && matches!(
                content,
                None | Some(Content::Empty) | Some(Content::Value(Value::Empty))
            )
            && matches!(style, None | Some(0))
        {
            return;
        }
        let record = self.recording && self.history.depth > 0;
        let before = if record {
            Some(self.snap(si, row, col))
        } else {
            None
        };

        if let Some(content) = content {
            self.detach(si, row, col);
            match content {
                Content::Empty | Content::Value(Value::Empty) => {
                    self.sheets[si].write_existing(row, col, Value::Empty);
                }
                Content::Value(v) => {
                    let v = match v {
                        Value::Array(a) => a.get(0, 0).clone(),
                        v => v,
                    };
                    self.sheets[si].write(row, col, v);
                }
                Content::Formula(expr) => {
                    // What it reads is worked out when it is next recalculated.
                    self.sheets[si].set_formula(
                        row,
                        col,
                        Box::new(Formula {
                            expr,
                            precedents: Box::new([]),
                            volatile: false,
                            spill: None,
                            watch: None,
                            array: false,
                        }),
                    );
                    self.pending.push(key);
                }
            }
            self.seeds.push(key);
        }
        if let Some(s) = style {
            if exists || s != 0 || self.sheets[si].has(row, col) {
                self.sheets[si].set_style(row, col, s);
            }
        }
        if let Some(before) = before {
            let after = self.snap(si, row, col);
            self.history.open.push(Change::Cell {
                sheet: sid,
                row,
                col,
                before,
                after,
            });
        }
    }

    /// Removes whatever ties a cell to the rest of the workbook: its
    /// formula's dependencies, the block it spilled into, or its place in
    /// another formula's spill.
    fn detach(&mut self, si: usize, row: u32, col: u32) {
        let sid = self.sheets[si].id;
        let key = (sid, row, col);
        let registered;
        let (was_ghost, formula) = {
            let sheet = &mut self.sheets[si];
            if !sheet.has(row, col) {
                return;
            }
            let flags = sheet.flags(row, col);
            let ghost = flags & GHOST != 0;
            let was_dirty = flags & DIRTY != 0;
            registered = flags & REG != 0;
            if let Some(f) = sheet.flags_mut(row, col) {
                *f = 0;
            }
            let formula = sheet.take_formula(row, col);
            if was_dirty {
                sheet.count_dirty(col, -1);
            }
            if ghost {
                sheet.write_existing(row, col, Value::Empty);
            }
            (ghost, formula)
        };
        if formula.is_some() && !registered {
            // Part of a group: the group is undone and its other cells are
            // settled again at the next recalculation.
            if let Some(g) = self.sheets[si].groups.at(row, col) {
                if let Some(group) = self.remove_group(si, g) {
                    self.pending
                        .extend((group.r0..=group.r1).map(|r| (sid, r, group.col)));
                }
            }
            return;
        }
        if formula.is_some() {
            self.scalars = None;
        }
        if was_ghost {
            if let Some((ar, ac)) = self.sheets[si].ghosts.remove(&(row, col)) {
                // The array formula that owned this cell must notice the obstacle.
                self.seeds.push((sid, ar, ac));
            }
        }
        if let Some(f) = formula {
            for a in f.precedents.iter() {
                self.deps.remove(a, key);
            }
            if let Some(w) = &f.watch {
                self.deps.remove(w, key);
            }
            if f.volatile {
                self.volatile.remove(&key);
            }
            if let Some((rows, cols)) = f.spill {
                for i in 0..rows {
                    for j in 0..cols {
                        if i == 0 && j == 0 {
                            continue;
                        }
                        let (r, c) = (row + i, col + j);
                        if self.sheets[si].ghosts.get(&(r, c)) == Some(&(row, col)) {
                            self.sheets[si].ghosts.remove(&(r, c));
                            self.sheets[si].write_existing(r, c, Value::Empty);
                            if let Some(f) = self.sheets[si].flags_mut(r, c) {
                                *f &= !GHOST;
                            }
                            self.seeds.push((sid, r, c));
                        }
                    }
                }
            }
        }
    }

    pub(crate) fn precedents_of(&self, expr: &Expr, own: SheetId) -> Box<[Area]> {
        let mut out: Vec<Area> = Vec::new();
        self.collect_precedents(expr, own, &mut out, 0);
        out.sort_unstable_by_key(|a| (a.sheet, a.r1, a.c1, a.r2, a.c2));
        out.dedup();
        out.into_boxed_slice()
    }

    /// A short SUMIF or AVERAGEIF target also reads cells outside its written bounds.
    pub(crate) fn implicit_target(&self, name: &str, args: &[Expr], own: SheetId) -> Option<Area> {
        if !matches!(name, "SUMIF" | "AVERAGEIF") || args.len() != 3 {
            return None;
        }
        let range = self.expr_area(&args[0], own, 0)?;
        let target = self.expr_area(&args[2], own, 0)?;
        (range.rows() > target.rows() || range.cols() > target.cols())
            .then(|| target.sized_like(range))
    }

    fn collect_precedents(&self, expr: &Expr, own: SheetId, out: &mut Vec<Area>, depth: u32) {
        expr.walk(&mut |e| {
            let sheet_of = |s: &Option<SheetRef>| match s {
                None => Some(own),
                Some(SheetRef::Id(id)) => Some(*id),
                Some(SheetRef::Missing(_)) => None,
            };
            match e {
                Expr::Func(spec, args) => {
                    if let Some(area) = self.implicit_target(spec.name, args, own) {
                        out.push(area);
                    }
                }
                Expr::Cell { sheet, at } => {
                    if let Some(sid) = sheet_of(sheet) {
                        out.push(Area::cell(sid, at.row, at.col));
                    }
                }
                Expr::Range { sheet, a, b, .. } => {
                    if let Some(sid) = sheet_of(sheet) {
                        out.push(Area::new(sid, a.row, a.col, b.row, b.col));
                    }
                }
                Expr::Name(n) if depth < 8 => {
                    if let Some(def) = self.defined_name(n) {
                        self.collect_precedents(def, own, out, depth + 1);
                    }
                }
                _ => {}
            }
        });
    }

    fn is_volatile(&self, expr: &Expr, depth: u32) -> bool {
        if expr.is_volatile() {
            return true;
        }
        let mut found = false;
        expr.walk(&mut |e| {
            if let Expr::Name(n) = e {
                if depth < 8 {
                    if let Some(def) = self.defined_name(n) {
                        found |= self.is_volatile(def, depth + 1);
                    }
                }
            }
        });
        found
    }

    /// Recomputes everything derived from the formulas: the dependency
    /// index, the volatile set and all spilled values. Schedules a full
    /// recalculation.
    pub(crate) fn rebuild(&mut self) {
        self.deps.clear();
        self.volatile.clear();
        self.readers.clear();
        self.inliners.clear();
        self.seeds.clear();
        self.pending.clear();
        self.scalars = None;
        for sheet in &mut self.sheets {
            // Spilled values are derived data; drop them and let the recalculation restore them.
            sheet.reset();
        }
        self.all_pending = true;
        self.all_dirty = true;
    }

    // ---- recalculation -------------------------------------------------

    fn cell_at(&self, key: CellKey) -> Option<Cell<'_>> {
        self.sheet_by_id(key.0).and_then(|s| s.cell(key.1, key.2))
    }

    fn flags_at_mut(&mut self, key: CellKey) -> Option<&mut u8> {
        let si = self.index_of(key.0)?;
        self.sheets[si].flags_mut(key.1, key.2)
    }

    fn formula_at_mut(&mut self, key: CellKey) -> Option<&mut Formula> {
        let si = self.index_of(key.0)?;
        self.sheets[si].formula_mut(key.1, key.2)
    }

    /// The group a cell belongs to, as (position of its sheet, group).
    fn group_of(&self, key: CellKey) -> Option<(usize, usize)> {
        let si = self.index_of(key.0)?;
        self.sheets[si].groups.at(key.1, key.2).map(|g| (si, g))
    }

    /// True when the two cells are recalculated as one: the same cell, or
    /// two cells of one group.
    fn same_node(&self, a: CellKey, b: CellKey) -> bool {
        a == b
            || (a.0 == b.0
                && a.2 == b.2
                && self
                    .group_of(a)
                    .is_some_and(|g| Some(g) == self.group_of(b)))
    }

    fn is_dirty(&self, key: CellKey) -> bool {
        let Some(s) = self.sheet_by_id(key.0) else {
            return false;
        };
        s.cell(key.1, key.2).is_some_and(|c| c.flags & DIRTY != 0)
            || (!s.groups.waiting.is_empty() && s.groups.is_waiting(key.1, key.2))
    }

    fn in_progress(&self, key: CellKey) -> bool {
        let Some(s) = self.sheet_by_id(key.0) else {
            return false;
        };
        s.cell(key.1, key.2)
            .is_some_and(|c| c.flags & IN_PROGRESS != 0)
            || s.groups
                .at(key.1, key.2)
                .and_then(|g| s.groups.get(g))
                .is_some_and(|g| g.in_progress)
    }

    /// Flags a formula cell as dirty. Returns false if it already was, or is not a formula.
    fn flag_dirty(&mut self, key: CellKey) -> bool {
        match self.index_of(key.0) {
            Some(si) => self.sheets[si].flag_dirty(key.1, key.2),
            None => false,
        }
    }

    // ---- formulas, registered one by one or gathered into groups -------------

    /// True for a formula that is neither registered on its own nor part of
    /// a group: one that was put since the last recalculation.
    fn is_unsettled(&self, si: usize, row: u32, col: u32) -> bool {
        let s = &self.sheets[si];
        match s.cell(row, col) {
            Some(c) => c.formula.is_some() && c.flags & REG == 0 && s.groups.at(row, col).is_none(),
            None => false,
        }
    }

    /// Enters a formula in the dependency index as a cell of its own.
    fn register(&mut self, si: usize, row: u32, col: u32) {
        let sid = self.sheets[si].id;
        let key = (sid, row, col);
        let Some(f) = self.sheets[si].formula(row, col) else {
            return;
        };
        let precedents = self.precedents_of(&f.expr, sid);
        let volatile = self.is_volatile(&f.expr, 0);
        for a in precedents.iter() {
            self.deps.add(a, key);
        }
        if volatile {
            self.volatile.insert(key);
        }
        let sheet = &mut self.sheets[si];
        if let Some(flags) = sheet.flags_mut(row, col) {
            *flags |= REG;
        }
        if let Some(f) = sheet.formula_mut(row, col) {
            f.precedents = precedents;
            f.volatile = volatile;
        }
        self.scalars = None;
    }

    /// Takes a formula registered on its own out of the dependency index.
    fn deregister(&mut self, si: usize, row: u32, col: u32) {
        let key = (self.sheets[si].id, row, col);
        let sheet = &mut self.sheets[si];
        let Some(flags) = sheet.flags_mut(row, col) else {
            return;
        };
        if *flags & REG == 0 {
            return;
        }
        *flags &= !REG;
        let Some(f) = sheet.formula_mut(row, col) else {
            return;
        };
        let precedents = std::mem::take(&mut f.precedents);
        let volatile = std::mem::replace(&mut f.volatile, false);
        for a in precedents.iter() {
            self.deps.remove(a, key);
        }
        if volatile {
            self.volatile.remove(&key);
        }
        self.scalars = None;
    }

    /// The run of cells around `(row, col)` whose formulas are one formula filled down.
    fn run_of(&self, si: usize, row: u32, col: u32) -> (u32, u32) {
        let s = &self.sheets[si];
        let expr = |r: u32| s.formula(r, col).map(|f| &f.expr);
        let (mut top, mut bottom) = (row, row);
        while top > 0 {
            match (expr(top - 1), expr(top)) {
                (Some(a), Some(b)) if bulk::same_shape(a, top - 1, b, top) => {
                    // A group above is the same formula all the way up.
                    top = match s.groups.at(top - 1, col).and_then(|g| s.groups.get(g)) {
                        Some(g) => g.r0,
                        None => top - 1,
                    };
                }
                _ => break,
            }
        }
        while let (Some(a), Some(b)) = (expr(bottom), expr(bottom + 1)) {
            if !bulk::same_shape(a, bottom, b, bottom + 1) {
                break;
            }
            bottom = match s.groups.at(bottom + 1, col).and_then(|g| s.groups.get(g)) {
                Some(g) => g.r1,
                None => bottom + 1,
            };
        }
        (top, bottom)
    }

    /// Makes rows `top..=bottom` of a column into a group that runs `prog`.
    fn form_group(
        &mut self,
        si: usize,
        col: u32,
        top: u32,
        bottom: u32,
        prog: bulk::Program,
    ) -> bool {
        let sid = self.sheets[si].id;
        // A formula that spills, or wants to, is not part of any group.
        for r in top..=bottom {
            let spills = self.sheets[si]
                .formula(r, col)
                .is_none_or(|f| f.spill.is_some() || f.watch.is_some());
            if spills {
                return false;
            }
        }
        // Take the cells over from the groups they are in and from the index.
        for id in self.sheets[si].groups.in_rows(col, top, bottom) {
            self.remove_group(si, id);
        }
        for r in top..=bottom {
            self.deregister(si, r, col);
        }
        let prog = Arc::new(prog);
        for a in &prog.fixed_areas {
            self.deps.add(a, (sid, top, col));
        }
        let id = self.sheets[si].groups.add(bulk::Group {
            col,
            r0: top,
            r1: bottom,
            prog: prog.clone(),
            dirty: None,
            in_progress: false,
            queued: false,
        });
        for s in &prog.reads {
            self.readers
                .entry((s.sheet, s.col))
                .or_default()
                .push(Reader {
                    sheet: sid,
                    group: id,
                    drow: s.drow,
                });
        }
        for column in &prog.inlined {
            self.inliners.entry(*column).or_default().push((sid, id));
        }
        true
    }

    /// Forgets a group and takes it out of every index. Its cells are left
    /// as formulas that are neither registered nor grouped. Returned with
    /// it are the groups that wrote this group's formula out inside their
    /// own programs: they no longer say what the cells say, and the caller
    /// has to do away with them too.
    fn unlink_group(
        &mut self,
        si: usize,
        id: usize,
    ) -> Option<(bulk::Group, Vec<(SheetId, usize)>)> {
        let sid = self.sheets[si].id;
        let group = self.sheets[si].groups.remove(id)?;
        for a in &group.prog.fixed_areas {
            self.deps.remove(a, (sid, group.r0, group.col));
        }
        for s in &group.prog.reads {
            if let Some(list) = self.readers.get_mut(&(s.sheet, s.col)) {
                list.retain(|r| !(r.sheet == sid && r.group == id));
                if list.is_empty() {
                    self.readers.remove(&(s.sheet, s.col));
                }
            }
        }
        for column in &group.prog.inlined {
            if let Some(list) = self.inliners.get_mut(column) {
                list.retain(|d| *d != (sid, id));
                if list.is_empty() {
                    self.inliners.remove(column);
                }
            }
        }
        let dependents = self.inliners.remove(&(sid, group.col)).unwrap_or_default();
        Some((group, dependents))
    }

    /// Forgets a group, and with it the groups whose programs contain its
    /// formula. The cells of those are settled afresh at the next
    /// recalculation (their values stand: only the grouping is redone).
    fn remove_group(&mut self, si: usize, id: usize) -> Option<bulk::Group> {
        let (group, dependents) = self.unlink_group(si, id)?;
        for (sheet, dependent) in dependents {
            if let Some(sj) = self.index_of(sheet) {
                if let Some(theirs) = self.remove_group(sj, dependent) {
                    self.pending
                        .extend((theirs.r0..=theirs.r1).map(|r| (sheet, r, theirs.col)));
                }
            }
        }
        Some(group)
    }

    /// Turns a group back into single formulas, in the middle of a
    /// recalculation. The rows that were waiting to be recalculated are
    /// flagged and appended to `order`. Groups whose programs contain this
    /// group's formula go the same way.
    fn dissolve_group(&mut self, si: usize, id: usize, order: &mut Vec<CellKey>) {
        let sid = self.sheets[si].id;
        let Some((group, dependents)) = self.unlink_group(si, id) else {
            return;
        };
        for r in group.r0..=group.r1 {
            self.register(si, r, group.col);
        }
        if let Some((lo, hi)) = group.dirty {
            for r in lo..=hi {
                let key = (sid, r, group.col);
                if self.flag_dirty(key) {
                    order.push(key);
                }
            }
        }
        for (sheet, dependent) in dependents {
            if let Some(sj) = self.index_of(sheet) {
                self.dissolve_group(sj, dependent, order);
            }
        }
    }

    /// Settles the formulas put since the last recalculation: runs of
    /// filled-down formulas become groups, the rest are registered singly.
    fn regroup(&mut self) {
        let mut keys: Vec<CellKey> = if self.all_pending {
            self.pending.clear();
            let mut all = Vec::new();
            for s in &self.sheets {
                for (r, c) in s.positions(&|cell| cell.formula.is_some()) {
                    all.push((s.id, r, c));
                }
            }
            all
        } else {
            std::mem::take(&mut self.pending)
        };
        self.all_pending = false;
        // Forming a group can undo others (those that contain the formula
        // of the cells it takes over), whose cells then wait in turn.
        while !keys.is_empty() {
            for (sid, row, col) in keys {
                let Some(si) = self.index_of(sid) else {
                    continue;
                };
                if !self.is_unsettled(si, row, col) {
                    continue;
                }
                let compiles = self.group_min > 0
                    && self.sheets[si].formula(row, col).is_some_and(|f| {
                        bulk::compile(self, &f.expr, sid, row, col, (row, row)).is_some()
                    });
                if !compiles {
                    self.register(si, row, col);
                    continue;
                }
                let (top, bottom) = self.run_of(si, row, col);
                if bottom - top + 1 >= self.group_min {
                    // Compiled for the whole run this time: only now is it
                    // known which other columns' formulas it can contain.
                    let prog = self.sheets[si]
                        .formula(top, col)
                        .and_then(|f| bulk::compile(self, &f.expr, sid, top, col, (top, bottom)));
                    if let Some(prog) = prog {
                        if self.form_group(si, col, top, bottom, prog) {
                            continue;
                        }
                    }
                }
                // Too short a run: settle all of it now, so that it is not
                // walked again for each of its cells.
                for r in top..=bottom {
                    if self.is_unsettled(si, r, col) {
                        self.register(si, r, col);
                    }
                }
            }
            keys = std::mem::take(&mut self.pending);
        }
    }

    // ---- finding what an edit affects -----------------------------------------

    /// A formula found to read something that changed: a single formula is
    /// flagged and queued so that its own readers are found in turn; a
    /// group, which is entered in the index for what all its rows read,
    /// waits as a whole.
    fn reach(
        &mut self,
        d: CellKey,
        order: &mut Vec<CellKey>,
        queue: &mut Vec<CellKey>,
        groups: &mut Vec<(usize, usize)>,
    ) {
        if let Some((si, g)) = self.group_of(d) {
            self.widen(si, g, 0, u32::MAX, groups);
        } else if self.flag_dirty(d) {
            order.push(d);
            queue.push(d);
        }
    }

    /// Adds rows to those of a group that wait to be recalculated, and
    /// queues the group if that changed anything.
    fn widen(&mut self, si: usize, g: usize, lo: u32, hi: u32, groups: &mut Vec<(usize, usize)>) {
        let all = &mut self.sheets[si].groups;
        if all.mark(g, lo, hi) {
            if let Some(group) = all.get_mut(g) {
                if !group.queued {
                    group.queued = true;
                    groups.push((si, g));
                }
            }
        }
    }

    fn mark_all_dirty(&mut self, order: &mut Vec<CellKey>) {
        if self.scalars.is_none() {
            let mut list = Vec::new();
            for s in &self.sheets {
                for (r, c) in s.positions(&|cell| cell.flags & REG != 0) {
                    list.push((s.id, r, c));
                }
            }
            self.scalars = Some(list);
        }
        let list = self.scalars.take().unwrap_or_default();
        for &key in &list {
            self.flag_dirty(key);
            if let Some(flags) = self.flags_at_mut(key) {
                *flags &= !IN_PROGRESS;
            }
            order.push(key);
        }
        self.scalars = Some(list);
        for s in &mut self.sheets {
            let ids: Vec<usize> = (0..).take_while(|i| *i < s.groups.count()).collect();
            for id in ids {
                s.groups.mark(id, 0, u32::MAX);
            }
        }
    }

    /// Flags every formula downstream of `seeds`: single formulas are
    /// flagged and appended to `order` breadth-first, groups get a span of
    /// waiting rows. Returns false if the trace was abandoned.
    fn mark_dirty(&mut self, seeds: &[CellKey], order: &mut Vec<CellKey>) -> bool {
        let mut queue: Vec<CellKey> = Vec::with_capacity(seeds.len());
        let mut groups: Vec<(usize, usize)> = Vec::new();
        let mut done = vec![false; self.deps.range_count()];
        for &k in seeds {
            if let Some((si, g)) = self.group_of(k) {
                // One of the group's own cells was put: that row.
                self.widen(si, g, k.1, k.1, &mut groups);
            } else if self.flag_dirty(k) {
                order.push(k);
            }
            queue.push(k);
        }
        let per_lookup = self.deps.range_count().max(1);
        let mut work = 0usize;
        let mut head = 0usize;
        let mut found: Vec<CellKey> = Vec::new();
        let mut rows: Vec<(SheetId, usize, u32, u32)> = Vec::new();
        loop {
            while head < queue.len() {
                let k = queue[head];
                head += 1;
                work += per_lookup;
                if work > TRACE_BUDGET {
                    return false;
                }
                self.deps
                    .for_each_dependent(k, &mut done, &mut |d| found.push(d));
                // The cells an array formula spills into change when it does.
                if let Some((rows, cols)) = self
                    .cell_at(k)
                    .and_then(|c| c.formula)
                    .and_then(|f| f.spill)
                {
                    for i in 0..rows {
                        for j in 0..cols {
                            if i != 0 || j != 0 {
                                queue.push((k.0, k.1 + i, k.2 + j));
                            }
                        }
                    }
                }
                // The groups whose rows read this cell.
                if let Some(readers) = self.readers.get(&(k.0, k.2)) {
                    for r in readers {
                        let row = k.1 as i64 - r.drow as i64;
                        if row >= 0 {
                            rows.push((r.sheet, r.group, row as u32, row as u32));
                        }
                    }
                }
                for (sheet, g, lo, hi) in rows.drain(..) {
                    if let Some(si) = self.index_of(sheet) {
                        self.widen(si, g, lo, hi, &mut groups);
                    }
                }
                for d in found.drain(..) {
                    self.reach(d, order, &mut queue, &mut groups);
                }
            }
            // A group whose waiting rows grew: whatever reads those rows.
            let Some((si, g)) = groups.pop() else {
                break;
            };
            let sid = self.sheets[si].id;
            let Some(group) = self.sheets[si].groups.get_mut(g) else {
                continue;
            };
            group.queued = false;
            let Some((lo, hi)) = group.dirty else {
                continue;
            };
            let col = group.col;
            work += per_lookup + (hi - lo) as usize / 16;
            if work > TRACE_BUDGET {
                return false;
            }
            if let Some(readers) = self.readers.get(&(sid, col)) {
                for r in readers {
                    let (a, b) = (lo as i64 - r.drow as i64, hi as i64 - r.drow as i64);
                    if b >= 0 {
                        rows.push((r.sheet, r.group, a.max(0) as u32, b as u32));
                    }
                }
            }
            for (sheet, reader, a, b) in rows.drain(..) {
                if let Some(sj) = self.index_of(sheet) {
                    self.widen(sj, reader, a, b, &mut groups);
                }
            }
            self.deps
                .for_each_dependent_in(sid, col, lo, hi, &mut done, &mut |d| found.push(d));
            for d in found.drain(..) {
                self.reach(d, order, &mut queue, &mut groups);
            }
        }
        true
    }

    /// Brings every formula up to date with the edits made since the last call.
    pub fn recalc(&mut self) {
        let _all = crate::trace::span(|| "recalc".to_string());
        {
            let _t = crate::trace::span(|| "settle new formulas".to_string());
            self.regroup();
        }
        let _mark = crate::trace::span(|| "find what is out of date".to_string());
        let mut order: Vec<CellKey> = Vec::new();
        let mut full = self.all_dirty;
        if !full {
            let mut seeds = std::mem::take(&mut self.seeds);
            seeds.extend(self.volatile.iter().copied());
            if !self.mark_dirty(&seeds, &mut order) {
                full = true;
            }
        }
        if full {
            order.clear();
            self.mark_all_dirty(&mut order);
        }
        self.all_dirty = false;
        self.seeds.clear();
        // Groups go first: they are quick, and other formulas tend to read them.
        let mut first: Vec<CellKey> = Vec::new();
        let mut rows = 0usize;
        for s in &self.sheets {
            for &g in &s.groups.waiting {
                if let Some((group, (lo, hi))) =
                    s.groups.get(g).and_then(|g| g.dirty.map(|d| (g, d)))
                {
                    first.push((s.id, lo, group.col));
                    rows += (hi - lo) as usize + 1;
                }
            }
        }
        let dirty = order.len() + rows;
        first.append(&mut order);
        drop(_mark);
        let evaluated = self.run(first);
        self.stats = RecalcStats {
            dirty,
            evaluated,
            full,
        };
    }

    /// Recalculates every formula in the workbook.
    pub fn recalc_all(&mut self) {
        self.all_dirty = true;
        self.recalc();
    }

    /// Figures from the most recent recalculation.
    pub fn stats(&self) -> RecalcStats {
        self.stats
    }

    /// The shortest run of filled-down formulas that is recalculated in
    /// bulk rather than cell by cell; 0 turns bulk recalculation off. The
    /// results are the same either way.
    pub fn set_group_min(&mut self, rows: u32) {
        if rows != self.group_min {
            self.group_min = rows;
            self.rebuild();
        }
    }

    /// How many formulas are part of a group that is recalculated in bulk.
    pub fn grouped_formulas(&mut self) -> usize {
        self.regroup();
        self.sheets.iter().map(|s| s.groups.rows()).sum()
    }

    fn eval_cell(&self, key: CellKey) -> (Value, Vec<CellKey>, bool) {
        let (sid, row, col) = key;
        let Some(expr) = self.cell_at(key).and_then(|c| c.formula).map(|f| &f.expr) else {
            return (Value::Empty, Vec::new(), false);
        };
        let mut ctx = EvalCtx::new(self, sid, row, col);
        let op = ctx.eval(expr);
        let value = ctx.finish(op);
        let array = ctx.array_used.get();
        (value, ctx.blocked.into_inner(), array)
    }

    /// Lists what in a block of cells still waits to be recalculated: single
    /// formulas, spilled values whose formula waits, and groups other than
    /// `except`.
    #[allow(clippy::too_many_arguments)]
    fn waiting_cells(
        &self,
        sheet: SheetId,
        r1: u32,
        c1: u32,
        r2: u32,
        c2: u32,
        except: (usize, usize),
        out: &mut Vec<CellKey>,
    ) {
        let Some(sj) = self.index_of(sheet) else {
            return;
        };
        let s = &self.sheets[sj];
        if s.dirty_total != 0 {
            let last_row = r2.min(s.stored_rows().saturating_sub(1));
            for c in c1..=c2.min((s.dirty.len() as u32).saturating_sub(1)) {
                if s.dirty_in(c) == 0 {
                    continue;
                }
                for r in r1..=last_row {
                    if s.cell(r, c).is_some_and(|cell| cell.flags & DIRTY != 0) {
                        out.push((sheet, r, c));
                    }
                }
            }
            for (&(r, c), &(ar, ac)) in &s.ghosts {
                if r >= r1
                    && r <= r2
                    && c >= c1
                    && c <= c2
                    && s.cell(ar, ac).is_some_and(|a| a.flags & DIRTY != 0)
                {
                    out.push((sheet, ar, ac));
                }
            }
        }
        for &g in &s.groups.waiting {
            if (sj, g) == except {
                continue;
            }
            if let Some((group, (lo, hi))) = s.groups.get(g).and_then(|g| g.dirty.map(|d| (g, d))) {
                if group.col >= c1 && group.col <= c2 && lo <= r2 && r1 <= hi {
                    out.push((sheet, lo.max(r1), group.col));
                }
            }
        }
    }

    /// Checks that a group can run: nothing it reads is still waiting, and
    /// the parts of its formula that are the same for every row work out
    /// to plain values.
    fn prepare_group(&mut self, si: usize, g: usize) -> Prepared {
        let sid = self.sheets[si].id;
        let Some((col, r0, prog, (lo, hi))) = self.sheets[si].groups.get(g).and_then(|group| {
            group
                .dirty
                .map(|d| (group.col, group.r0, group.prog.clone(), d))
        }) else {
            return Prepared::Idle;
        };
        // Whatever the rows read has to be up to date first.
        let mut blocked = Vec::new();
        for s in &prog.reads {
            let (a, mut b) = (lo as i64 + s.drow as i64, hi as i64 + s.drow as i64);
            if s.sheet == sid && s.col == col {
                // The group's own rows are written as the run goes; only
                // what lies above the group has to be ready.
                b = b.min(r0 as i64 - 1);
            }
            let a = a.max(0);
            if a <= b {
                self.waiting_cells(
                    s.sheet,
                    a as u32,
                    s.col,
                    b as u32,
                    s.col,
                    (si, g),
                    &mut blocked,
                );
            }
        }
        for a in &prog.fixed_areas {
            self.waiting_cells(a.sheet, a.r1, a.c1, a.r2, a.c2, (si, g), &mut blocked);
        }
        if !blocked.is_empty() {
            return Prepared::Waits(blocked);
        }
        // Anything that reads cells rather than mirrors needs the results of
        // the groups before this one to be in their cells.
        if !self.unstored.is_empty()
            && (!prog.fixed.is_empty()
                || prog.reads_cells
                || prog.sources.iter().any(|s| {
                    self.sheet_by_id(s.sheet)
                        .is_some_and(|sheet| sheet.column_if_built(s.col).is_none())
                }))
        {
            self.flush();
        }
        // The parts of the formula that are the same for every row.
        let mut fixed = Vec::with_capacity(prog.fixed.len());
        let mut plain = true;
        {
            let mut ctx = EvalCtx::new(self, sid, lo, col);
            for e in &prog.fixed {
                let v = ctx.eval_value(e);
                plain &= !matches!(v, Value::Array(_));
                fixed.push(v);
            }
            plain &= !ctx.array_used.get();
            blocked = ctx.blocked.into_inner();
        }
        blocked.retain(|b| self.is_dirty(*b));
        if !blocked.is_empty() {
            return Prepared::Waits(blocked);
        }
        if !plain {
            return Prepared::Unfit;
        }
        Prepared::Ready(Ready {
            col,
            prog,
            lo,
            hi,
            fixed,
        })
    }

    /// The mirrors behind the columns a group's program reads.
    fn source_mirrors(&self, sid: SheetId, ready: &Ready) -> Vec<Arc<Column>> {
        ready
            .prog
            .sources
            .iter()
            .map(|s| match self.sheet_by_id(s.sheet) {
                // A group's own column is read from the mirror it is writing.
                Some(sheet) if !(s.sheet == sid && s.col == ready.col) => sheet.column(s.col),
                _ => Arc::new(Column::default()),
            })
            .collect()
    }

    /// Takes a ready group's column of values, and the mirror of it, out
    /// of the sheet for the length of a run: the rest of the workbook is
    /// then only read, and each core can fill its own stretch of both.
    fn lift(&mut self, si: usize, g: usize, ready: Ready) -> Lifted {
        let _t = crate::trace::span(|| "  - take columns out".to_string());
        let sid = self.sheets[si].id;
        let cols = self.source_mirrors(sid, &ready);
        let values = std::mem::take(&mut self.sheets[si].cols[ready.col as usize].values);
        let mut mirror = self.sheets[si].take_column(ready.col);
        if ready.prog.chain && mirror.is_none() {
            // A chain reads its earlier rows from the mirror it writes.
            mirror = Some(Column::of(&values));
        }
        if let Some(m) = mirror.as_mut() {
            m.reserve_rows(ready.hi as usize + 1);
        }
        let whole = self.sheets[si]
            .groups
            .get(g)
            .is_some_and(|group| group.r0 == ready.lo && group.r1 == ready.hi);
        Lifted {
            g,
            ready,
            values,
            mirror,
            cols,
            late: Vec::new(),
            whole,
        }
    }

    /// Puts a lifted column back. A run that went through settles its
    /// group; one that gave up turns the group back into single formulas.
    /// Returns the rows recalculated.
    fn land(
        &mut self,
        si: usize,
        lifted: Lifted,
        outcome: Result<bool, bulk::Bail>,
        order: &mut Vec<CellKey>,
    ) -> usize {
        let _t = crate::trace::span(|| "  - put columns back".to_string());
        let mut lifted = lifted;
        if outcome.is_ok() && !lifted.late.is_empty() {
            write_late(&mut lifted);
        }
        let Lifted {
            g,
            ready,
            values,
            mirror,
            ..
        } = lifted;
        self.sheets[si].cols[ready.col as usize].values = values;
        match outcome {
            Ok(numbers) => {
                // A chain keeps its mirror up row by row; otherwise only a
                // column of numbers has been mirrored.
                if let Some(mut m) = mirror {
                    if numbers {
                        m.recount_numbers(ready.lo as usize, ready.hi as usize);
                        self.sheets[si].set_column(ready.col, m);
                    } else if ready.prog.chain {
                        m.recount(ready.lo as usize, ready.hi as usize);
                        self.sheets[si].set_column(ready.col, m);
                    }
                }
                self.sheets[si].groups.settle(g);
                (ready.hi - ready.lo) as usize + 1
            }
            Err(bulk::Bail) => {
                self.dissolve_group(si, g, order);
                0
            }
        }
    }

    /// The other groups of the sheet that are ready to run and have nothing
    /// to do with the group `ready` or with one another: they can all be
    /// worked out in the same go. Returned apart are those that go block
    /// by block on all cores, like `ready`, and those that go from the top
    /// down, which the calling thread works out meanwhile.
    fn teammates(
        &mut self,
        si: usize,
        g: usize,
        ready: &Ready,
        order: &mut Vec<CellKey>,
    ) -> (Team, Team) {
        let sid = self.sheets[si].id;
        let reads = |prog: &bulk::Program, col: u32| {
            prog.reads.iter().any(|s| s.sheet == sid && s.col == col)
                || prog
                    .fixed_areas
                    .iter()
                    .any(|a| a.sheet == sid && a.c1 <= col && col <= a.c2)
        };
        let mut chosen: Vec<(u32, Arc<bulk::Program>)> = vec![(ready.col, ready.prog.clone())];
        let (mut blocks, mut chains) = (Vec::new(), Vec::new());
        for other in self.sheets[si].groups.waiting.clone() {
            if other == g || blocks.len() >= 16 {
                continue;
            }
            let Some((col, prog)) = self.sheets[si]
                .groups
                .get(other)
                .map(|group| (group.col, group.prog.clone()))
            else {
                continue;
            };
            if (prog.reads_cells && !prog.chain) || (prog.chain && chains.len() >= 4) {
                continue;
            }
            // All of these columns are out of the sheet while they run, so
            // none may read another.
            if chosen
                .iter()
                .any(|(c, p)| *c == col || reads(&prog, *c) || reads(p, col))
            {
                continue;
            }
            let mut prepared = self.prepare_group(si, other);
            if let Prepared::Waits(blockers) = &prepared {
                // A few single formulas stand in its way (the first cell
                // of a running total, typically): they are worked out now
                // if they are ready themselves.
                let single =
                    blockers.len() <= 8 && blockers.iter().all(|b| self.group_of(*b).is_none());
                if single
                    && blockers
                        .clone()
                        .into_iter()
                        .all(|b| self.eval_now(b, order))
                {
                    prepared = self.prepare_group(si, other);
                }
            }
            if let Prepared::Ready(theirs) = prepared {
                chosen.push((col, prog.clone()));
                if prog.chain {
                    chains.push((other, theirs));
                } else {
                    blocks.push((other, theirs));
                }
            }
        }
        (blocks, chains)
    }

    /// Evaluates a single formula on the spot if everything it reads is up
    /// to date, and stores the result. False if it has to wait.
    fn eval_now(&mut self, key: CellKey, order: &mut Vec<CellKey>) -> bool {
        if !self.is_dirty(key) {
            return true;
        }
        self.flush();
        let (value, blocked, array) = self.eval_cell(key);
        if !blocked.is_empty() {
            return false;
        }
        if let Some(f) = self.formula_at_mut(key) {
            f.array = array;
        }
        self.store(key, value, order);
        true
    }

    /// Which of the groups about to run something else is waiting for: a
    /// group that is not ready yet, or a single formula that reads a great
    /// many cells. Those go first, so that what waits for them can then
    /// run beside the rest.
    fn wanted(
        &self,
        si: usize,
        members: &[(usize, Ready)],
        chains: &[(usize, Ready)],
    ) -> Vec<bool> {
        let sid = self.sheets[si].id;
        let mut wanted = vec![false; members.len()];
        for &other in &self.sheets[si].groups.waiting {
            if members.iter().chain(chains).any(|(g, _)| *g == other) {
                continue;
            }
            let Some(prog) = self.sheets[si].groups.get(other).map(|group| &group.prog) else {
                continue;
            };
            if prog.reads_cells && !prog.chain {
                // It runs on its own whenever it runs.
                continue;
            }
            for (k, (_, ready)) in members.iter().enumerate() {
                let col = ready.col;
                wanted[k] |= prog.reads.iter().any(|s| s.sheet == sid && s.col == col)
                    || prog
                        .fixed_areas
                        .iter()
                        .any(|a| a.sheet == sid && a.c1 <= col && col <= a.c2);
            }
        }
        for &key in &self.weighty {
            if !self.is_weighty(key) {
                continue;
            }
            let Some(f) = self.cell_at(key).and_then(|c| c.formula) else {
                continue;
            };
            for (k, (_, ready)) in members.iter().enumerate() {
                let col = ready.col;
                wanted[k] |= f
                    .precedents
                    .iter()
                    .any(|a| a.sheet == sid && a.c1 <= col && col <= a.c2);
            }
        }
        wanted
    }

    /// The single formulas that read a great many cells and can be
    /// evaluated right now, beside the groups about to run: everything
    /// they read is up to date, and none of it is in a column that is out
    /// of the sheet during the run (`out`).
    fn ready_singles(&self, si: usize, out: &[u32]) -> Vec<CellKey> {
        let sid = self.sheets[si].id;
        let mut keys = Vec::new();
        for &key in &self.weighty {
            if keys.len() >= 16 {
                break;
            }
            if !self.is_weighty(key) {
                continue;
            }
            let Some(f) = self.cell_at(key).and_then(|c| c.formula) else {
                continue;
            };
            let reads_out = f
                .precedents
                .iter()
                .any(|a| a.sheet == sid && out.iter().any(|c| a.c1 <= *c && *c <= a.c2));
            if reads_out {
                continue;
            }
            let mut waiting = Vec::new();
            for a in &f.precedents {
                self.waiting_cells(
                    a.sheet,
                    a.r1,
                    a.c1,
                    a.r2,
                    a.c2,
                    (usize::MAX, usize::MAX),
                    &mut waiting,
                );
                if !waiting.is_empty() {
                    break;
                }
            }
            if waiting.is_empty() {
                keys.push(key);
            }
        }
        keys
    }

    /// Stores what single formulas evaluated side by side came to. A
    /// result is kept only if its formula read nothing that was still
    /// waiting; the others stay as they were, for the main loop. Returns
    /// how many were kept.
    fn keep_singles(
        &mut self,
        keys: &[CellKey],
        found: Vec<Option<Evaluated>>,
        order: &mut Vec<CellKey>,
    ) -> usize {
        let mut kept = 0;
        for (key, slot) in keys.iter().zip(found) {
            let Some((value, blocked, array)) = slot else {
                break;
            };
            if matches!(value, Value::Array(_)) {
                // It would spill, which changes cells the others may have read.
                break;
            }
            if !blocked.is_empty() {
                continue;
            }
            kept += 1;
            if let Some(f) = self.formula_at_mut(*key) {
                f.array = array;
            }
            self.store(*key, value, order);
        }
        kept
    }

    /// Recalculates the waiting rows of a group in bulk, together with
    /// whatever else is ready and independent of it: other groups of its
    /// sheet, a column worked out from the top down (on the calling
    /// thread, while the other cores work), single formulas that read a
    /// great many cells. If something is waiting for only some of these
    /// groups, those alone are run, and the caller comes back for the
    /// rest: what was waiting can then run beside it. `Err` lists what has
    /// to be recalculated first. A group whose formula turns out to need
    /// something a program cannot do is dissolved into single formulas,
    /// which the caller then finds waiting. Returns the formulas done.
    fn run_group(
        &mut self,
        si: usize,
        g: usize,
        order: &mut Vec<CellKey>,
    ) -> Result<usize, Vec<CellKey>> {
        let prepared = {
            let _t = crate::trace::span(|| "  - check what a group reads".to_string());
            self.prepare_group(si, g)
        };
        let ready = match prepared {
            Prepared::Ready(ready) => ready,
            Prepared::Waits(blocked) => return Err(blocked),
            Prepared::Unfit => {
                self.dissolve_group(si, g, order);
                return Ok(0);
            }
            Prepared::Idle => return Ok(0),
        };
        let sid = self.sheets[si].id;
        let rows = (ready.hi - ready.lo) as usize + 1;
        if ready.prog.reads_cells && !ready.prog.chain {
            let _t = crate::trace::span(|| {
                format!("column {}: {rows} rows", crate::addr::col_name(ready.col))
            });
            return Ok(self.run_buffered(si, g, ready, order));
        }
        let large = rows >= PARALLEL_ROWS;
        let (members, chains) = if ready.prog.chain {
            // From the top down, on this thread; the other cores can only
            // take single formulas along.
            (Vec::new(), vec![(g, ready)])
        } else {
            let (team, chains) = if large {
                let _t = crate::trace::span(|| "  - find groups to run together".to_string());
                self.teammates(si, g, &ready, order)
            } else {
                (Vec::new(), Vec::new())
            };
            let mut members = vec![(g, ready)];
            members.extend(team);
            (members, chains)
        };
        let wanted = if large {
            self.wanted(si, &members, &chains)
        } else {
            Vec::new()
        };
        let (members, chains, singles) = if wanted.iter().any(|w| *w) && !wanted.iter().all(|w| *w)
        {
            // Only what something is waiting for, this time.
            let first: Vec<(usize, Ready)> = members
                .into_iter()
                .zip(&wanted)
                .filter(|(_, wanted)| **wanted)
                .map(|(member, _)| member)
                .collect();
            (first, Vec::new(), Vec::new())
        } else {
            let out: Vec<u32> = members
                .iter()
                .chain(&chains)
                .map(|(_, ready)| ready.col)
                .collect();
            let singles = if large {
                self.ready_singles(si, &out)
            } else {
                Vec::new()
            };
            (members, chains, singles)
        };
        if !singles.is_empty() {
            // A single formula reads cells: the results so far go there first.
            self.flush();
        }
        let mut blocks: Vec<Lifted> = Vec::with_capacity(members.len());
        for (member, theirs) in members {
            blocks.push(self.lift(si, member, theirs));
        }
        let mut chained: Vec<Lifted> = Vec::with_capacity(chains.len());
        for (other, theirs) in chains {
            chained.push(self.lift(si, other, theirs));
        }
        let _t = crate::trace::span(|| {
            let names: Vec<String> = blocks
                .iter()
                .map(|l| crate::addr::col_name(l.ready.col))
                .collect();
            let also = match (chained.len(), singles.len()) {
                (0, 0) => "",
                (_, 0) => ", a top-down column alongside",
                (0, _) => ", single formulas alongside",
                _ => ", a top-down column and single formulas alongside",
            };
            if names.is_empty() {
                return match singles.len() {
                    0 => "a top-down column".to_string(),
                    _ => "a top-down column, single formulas alongside".to_string(),
                };
            }
            format!("columns {}{also}", names.join(", "))
        });
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let wb: &Workbook = self;
            // What each column that goes from the top down needs to run,
            // apart from the column itself.
            let progs: Vec<Arc<bulk::Program>> =
                chained.iter().map(|l| l.ready.prog.clone()).collect();
            let runs: Vec<bulk::Run> = chained
                .iter_mut()
                .zip(&progs)
                .map(|(l, prog)| bulk::Run {
                    wb,
                    prog,
                    sheet: sid,
                    col: l.ready.col,
                    cols: std::mem::take(&mut l.cols),
                    fixed: std::mem::take(&mut l.ready.fixed),
                })
                .collect();
            // And what the other cores can add up ahead of this thread.
            let plans: Vec<Vec<AheadBatch>> = chained.iter().map(plan_ahead).collect();
            let guesses: Vec<Vec<Mutex<Option<bulk::Ahead>>>> = plans
                .iter()
                .map(|plan| {
                    let blocks = plan.iter().map(|batch| batch.len()).sum::<usize>();
                    let slots = plan
                        .iter()
                        .flatten()
                        .map(|(slot, ..)| slot + 1)
                        .max()
                        .unwrap_or(0);
                    (0..slots.max(blocks)).map(|_| Mutex::new(None)).collect()
                })
                .collect();
            let mut ahead: Vec<AheadItem<'_>> = Vec::new();
            for ((plan, run), slots) in plans.into_iter().zip(&runs).zip(&guesses) {
                for blocks in plan {
                    ahead.push(AheadItem { run, slots, blocks });
                }
            }
            let mut alongside: Vec<Result<bool, bulk::Bail>> = Vec::new();
            let (mine, found) = fill_blocks(wb, sid, &mut blocks, &singles, ahead, || {
                for ((lifted, run), slots) in chained.iter_mut().zip(&runs).zip(&guesses) {
                    let _t = crate::trace::span(|| {
                        format!(
                            "  - column {} (top-down), meanwhile",
                            crate::addr::col_name(lifted.ready.col)
                        )
                    });
                    alongside.push(fill_chain(run, lifted, slots));
                }
            });
            (mine, alongside, found)
        }));
        match outcome {
            Ok((mine, alongside, found)) => {
                let mut done = 0;
                for (lifted, outcome) in blocks.into_iter().zip(mine) {
                    done += self.land(si, lifted, outcome, order);
                }
                let mut alongside = alongside.into_iter();
                for lifted in chained {
                    let outcome = alongside.next().unwrap_or(Err(bulk::Bail));
                    done += self.land(si, lifted, outcome, order);
                }
                done += self.keep_singles(&singles, found, order);
                Ok(done)
            }
            Err(panic) => {
                // The columns go back where they belong before the panic goes on.
                for lifted in blocks.into_iter().chain(chained) {
                    self.sheets[si].cols[lifted.ready.col as usize].values = lifted.values;
                }
                std::panic::resume_unwind(panic)
            }
        }
    }

    /// Runs a group whose program hands references to functions, which
    /// follow them to the cells: the column stays where it is and the
    /// results are written once the run is over. Returns the rows done.
    fn run_buffered(
        &mut self,
        si: usize,
        g: usize,
        ready: Ready,
        order: &mut Vec<CellKey>,
    ) -> usize {
        let sid = self.sheets[si].id;
        let (lo_u, hi_u) = (ready.lo as usize, ready.hi as usize);
        let rows = hi_u - lo_u + 1;
        let col = ready.col;
        let prog = ready.prog.clone();
        let share = rows
            .div_ceil(4 * crate::pool::width())
            .next_power_of_two()
            .min(crate::column::BLOCK);
        let spans = if prog.heavy {
            bulk::pieces(lo_u, hi_u, share)
        } else {
            bulk::blocks(lo_u, hi_u)
        };
        let results: Result<Vec<bulk::Block>, bulk::Bail> = {
            let run = bulk::Run {
                wb: self,
                prog: &prog,
                sheet: sid,
                col,
                cols: self.source_mirrors(sid, &ready),
                fixed: ready.fixed,
            };
            let mut slots: Vec<Option<Result<bulk::Block, bulk::Bail>>> =
                (0..spans.len()).map(|_| None).collect();
            let work = |(slot, (first, n)): (
                &mut Option<Result<bulk::Block, bulk::Bail>>,
                (usize, usize),
            )| {
                *slot = Some(bulk::compute_block(&run, first, n));
            };
            let items: Vec<_> = slots.iter_mut().zip(spans.iter().copied()).collect();
            if rows >= PARALLEL_ROWS || (prog.heavy && rows >= 16) {
                crate::pool::for_each(items, work);
            } else {
                items.into_iter().for_each(work);
            }
            slots
                .into_iter()
                .map(|s| s.unwrap_or(Err(bulk::Bail)))
                .collect()
        };
        let Ok(blocks) = results else {
            self.dissolve_group(si, g, order);
            return 0;
        };
        // The mirror now, for the groups that read this one; the cells later.
        let sheet = &mut self.sheets[si];
        if let Some(mut mirror) = sheet.take_column(col) {
            if blocks.iter().all(|b| matches!(b, bulk::Block::Num(_))) {
                mirror.reserve_rows(hi_u + 1);
                for (&(first, _), b) in spans.iter().zip(&blocks) {
                    if let bulk::Block::Num(v) = b {
                        mirror.set_numbers(first, v);
                    }
                }
                sheet.set_column(col, mirror);
            }
            // A mirror of text is not kept up: the next reader builds a new one.
        }
        sheet.groups.settle(g);
        self.unstored.push(Unstored {
            si,
            col,
            spans,
            blocks,
        });
        rows
    }

    /// True for a single formula that reads a great many cells (a total
    /// over a whole column, say) and waits to be recalculated: one worth
    /// evaluating on a core of its own.
    fn is_weighty(&self, key: CellKey) -> bool {
        let Some(c) = self.cell_at(key) else {
            return false;
        };
        if c.flags & (DIRTY | REG) != (DIRTY | REG) {
            return false;
        }
        c.formula.is_some_and(|f| {
            !f.volatile
                && f.spill.is_none()
                && f.watch.is_none()
                && f.precedents.iter().map(|a| a.cell_count()).sum::<u64>() >= 20_000
        })
    }

    /// Puts the results of the groups recalculated so far into their cells:
    /// each block of rows of a column on one thread.
    fn flush(&mut self) {
        let pending = std::mem::take(&mut self.unstored);
        if pending.is_empty() {
            return;
        }
        let _t = crate::trace::span(|| "write results into cells".to_string());
        for u in pending {
            let (Some(&(first, _)), Some(&(last, n))) = (u.spans.first(), u.spans.last()) else {
                continue;
            };
            let Some(column) = self.sheets[u.si].cols.get_mut(u.col as usize) else {
                continue;
            };
            let Some(mut rest) = column.values.get_mut(first..last + n) else {
                continue;
            };
            let mut items: Vec<(&mut [Value], bulk::Block)> = Vec::with_capacity(u.blocks.len());
            for block in u.blocks {
                let (mine, tail) = rest.split_at_mut(block.len());
                rest = tail;
                items.push((mine, block));
            }
            let write = |(cells, block): (&mut [Value], bulk::Block)| match block {
                bulk::Block::Num(v) => {
                    for (cell, x) in cells.iter_mut().zip(v) {
                        // A cell that already shows the number is left alone.
                        if !matches!(cell, Value::Number(old) if old.to_bits() == x.to_bits()) {
                            *cell = Value::Number(x);
                        }
                    }
                }
                bulk::Block::Any(v) => {
                    for (cell, x) in cells.iter_mut().zip(v) {
                        *cell = x;
                    }
                }
                bulk::Block::Text(t) => {
                    for (i, cell) in cells.iter_mut().enumerate() {
                        let s = t.get(i);
                        // Text that did not change keeps the string it has.
                        if !matches!(&*cell, Value::Text(old) if **old == *s) {
                            *cell = Value::text(s);
                        }
                    }
                }
            };
            if last + n - first >= PARALLEL_ROWS {
                crate::pool::for_each(items, write);
            } else {
                items.into_iter().for_each(write);
            }
        }
    }

    fn run(&mut self, mut order: Vec<CellKey>) -> usize {
        // The single formulas worth a core of their own, for the groups to
        // take along when they run.
        self.weighty = order
            .iter()
            .take(512)
            .copied()
            .filter(|k| self.is_weighty(*k))
            .collect();
        let mut evaluated = 0usize;
        let mut steps = 0usize;
        let limit = order.len().saturating_mul(40).saturating_add(100_000);
        let mut stack: Vec<CellKey> = Vec::new();
        let mut i = 0usize;
        'outer: while i < order.len() {
            let root = order[i];
            i += 1;
            if !self.is_dirty(root) {
                continue;
            }
            stack.push(root);
            while let Some(&key) = stack.last() {
                if !self.is_dirty(key) {
                    stack.pop();
                    continue;
                }
                steps += 1;
                if steps > limit {
                    break 'outer;
                }
                let blocked = if let Some((si, g)) = self.group_of(key) {
                    match self.run_group(si, g, &mut order) {
                        Ok(rows) => {
                            evaluated += rows;
                            continue;
                        }
                        Err(mut blocked) => {
                            blocked.retain(|b| self.is_dirty(*b));
                            if blocked.is_empty() {
                                continue;
                            }
                            if let Some(group) = self.sheets[si].groups.get_mut(g) {
                                group.in_progress = true;
                            }
                            blocked
                        }
                    }
                } else {
                    // A single formula reads cells: put the groups' results there first.
                    self.flush();
                    // Formulas that each read a great many cells and wait one
                    // after another are evaluated side by side. A result is
                    // only kept if the formula read nothing that was still
                    // waiting; the rest are evaluated the ordinary way.
                    if stack.len() == 1 && self.is_weighty(key) {
                        let mut batch = vec![key];
                        for k in order[i..].iter().take(64) {
                            if !batch.contains(k) && self.is_weighty(*k) {
                                batch.push(*k);
                            }
                        }
                        if batch.len() > 1 {
                            let _t =
                                crate::trace::span(|| "single formulas, side by side".to_string());
                            let mut found: Vec<Option<Evaluated>> =
                                (0..batch.len()).map(|_| None).collect();
                            {
                                let wb: &Workbook = self;
                                let items: Vec<_> =
                                    found.iter_mut().zip(batch.iter().copied()).collect();
                                crate::pool::for_each(
                                    items,
                                    |(slot, k): (&mut Option<Evaluated>, CellKey)| {
                                        *slot = Some(wb.eval_cell(k));
                                    },
                                );
                            }
                            evaluated += self.keep_singles(&batch, found, &mut order);
                            if !self.is_dirty(key) {
                                continue;
                            }
                        }
                    }
                    evaluated += 1;
                    let _t = crate::trace::span(|| "single formulas".to_string());
                    let (value, mut blocked, array) = self.eval_cell(key);
                    blocked.retain(|b| self.is_dirty(*b));
                    if blocked.is_empty() {
                        stack.pop();
                        if let Some(f) = self.formula_at_mut(key) {
                            f.array = array;
                        }
                        self.store(key, value, &mut order);
                        continue;
                    }
                    if let Some(flags) = self.flags_at_mut(key) {
                        *flags |= IN_PROGRESS;
                    }
                    blocked
                };
                let cycle = blocked
                    .iter()
                    .copied()
                    .find(|b| self.same_node(*b, key) || self.in_progress(*b));
                match cycle {
                    Some(start) => {
                        // Everything from `start` up to here is waiting on itself.
                        let pos = stack
                            .iter()
                            .rposition(|k| self.same_node(*k, start))
                            .unwrap_or(stack.len() - 1);
                        let tail: Vec<CellKey> = stack.drain(pos..).collect();
                        let grouped = tail.iter().any(|k| self.group_of(*k).is_some());
                        for k in tail {
                            if let Some((si, g)) = self.group_of(k) {
                                // A group waits on itself as a whole even
                                // where its cells, taken singly, do not.
                                self.dissolve_group(si, g, &mut order);
                            } else if self.in_progress(k) {
                                if grouped {
                                    // Tried again once the groups in the loop are single cells.
                                    if let Some(flags) = self.flags_at_mut(k) {
                                        *flags &= !IN_PROGRESS;
                                    }
                                    order.push(k);
                                } else {
                                    self.store(k, Value::Error(ErrorKind::Circ), &mut order);
                                }
                            }
                        }
                    }
                    None => {
                        let mut blocked = blocked;
                        blocked.sort_unstable();
                        blocked.dedup();
                        stack.extend(blocked);
                    }
                }
            }
        }
        self.flush();
        self.weighty.clear();
        // Only reached with cells still dirty if the safety limit tripped.
        if steps > limit {
            let leftovers: Vec<CellKey> = order
                .iter()
                .chain(stack.iter())
                .copied()
                .filter(|k| self.is_dirty(*k))
                .collect();
            for k in leftovers {
                if let Some((si, g)) = self.group_of(k) {
                    self.dissolve_group(si, g, &mut order);
                }
            }
            let leftovers: Vec<CellKey> = order
                .iter()
                .copied()
                .filter(|k| self.is_dirty(*k))
                .collect();
            for k in leftovers {
                if let Some(si) = self.index_of(k.0) {
                    self.sheets[si].write_existing(k.1, k.2, Value::Error(ErrorKind::Circ));
                    self.sheets[si].settle_flags(k.1, k.2);
                }
            }
        }
        evaluated
    }

    fn spill_is_free(&self, si: usize, row: u32, col: u32, rows: u32, cols: u32) -> bool {
        let sheet = &self.sheets[si];
        for i in 0..rows {
            for j in 0..cols {
                if i == 0 && j == 0 {
                    continue;
                }
                let (r, c) = (row + i, col + j);
                if let Some(cell) = sheet.cell(r, c) {
                    if cell.formula.is_some() {
                        return false;
                    }
                    if cell.flags & GHOST != 0 {
                        if sheet.ghosts.get(&(r, c)) != Some(&(row, col)) {
                            return false;
                        }
                    } else if !cell.value.is_empty() {
                        return false;
                    }
                }
                if sheet.merge_at(r, c).is_some() {
                    return false;
                }
            }
        }
        true
    }

    /// Stores a freshly computed result, spilling arrays into the cells
    /// below and to the right. Anything that reads a cell whose spilled
    /// value changed is queued again.
    fn store(&mut self, key: CellKey, value: Value, order: &mut Vec<CellKey>) {
        let (sid, row, col) = key;
        let Some(si) = self.index_of(sid) else {
            return;
        };
        let (old_spill, old_watch) = match self.sheets[si].formula(row, col) {
            Some(f) => (f.spill, f.watch),
            None => (None, None),
        };
        let mut changed: Vec<CellKey> = Vec::new();
        let mut new_spill = None;
        let mut new_watch = None;
        let scalar = match &value {
            Value::Array(arr) if arr.len() > 1 => {
                let (rows, cols) = (arr.rows() as u32, arr.cols() as u32);
                let fits = row as u64 + rows as u64 <= MAX_ROWS as u64
                    && col as u64 + cols as u64 <= MAX_COLS as u64
                    && arr.len() <= MAX_SPILL;
                if fits && self.spill_is_free(si, row, col, rows, cols) {
                    for i in 0..rows {
                        for j in 0..cols {
                            if i == 0 && j == 0 {
                                continue;
                            }
                            let v = settle(arr.get(i as usize, j as usize));
                            let (r, c) = (row + i, col + j);
                            let column = self.sheets[si].slot(r, c);
                            let was_ghost = column.flags[r as usize] & GHOST != 0;
                            column.flags[r as usize] |= GHOST;
                            if !was_ghost || column.values[r as usize] != v {
                                self.sheets[si].write(r, c, v);
                                changed.push((sid, r, c));
                            }
                            if !was_ghost {
                                self.sheets[si].ghosts.insert((r, c), (row, col));
                            }
                        }
                    }
                    new_spill = Some((rows, cols));
                    settle(arr.get(0, 0))
                } else {
                    if fits {
                        new_watch = Some(Area::new(sid, row, col, row + rows - 1, col + cols - 1));
                    }
                    Value::Error(ErrorKind::Spill)
                }
            }
            other => settle(other),
        };
        // Release the cells of the previous spill that are no longer covered.
        if let Some((orows, ocols)) = old_spill {
            let (nrows, ncols) = new_spill.unwrap_or((1, 1));
            for i in 0..orows {
                for j in 0..ocols {
                    if i < nrows && j < ncols {
                        continue;
                    }
                    let (r, c) = (row + i, col + j);
                    if self.sheets[si].ghosts.get(&(r, c)) == Some(&(row, col)) {
                        self.sheets[si].ghosts.remove(&(r, c));
                        self.sheets[si].write_existing(r, c, Value::Empty);
                        if let Some(flags) = self.sheets[si].flags_mut(r, c) {
                            *flags &= !GHOST;
                        }
                        changed.push((sid, r, c));
                    }
                }
            }
        }
        if old_watch != new_watch {
            if let Some(w) = old_watch {
                self.deps.remove(&w, key);
            }
            if let Some(w) = new_watch {
                self.deps.add(&w, key);
            }
        }
        let sheet = &mut self.sheets[si];
        sheet.write_existing(row, col, scalar);
        sheet.settle_flags(row, col);
        if let Some(f) = sheet.formula_mut(row, col) {
            f.spill = new_spill;
            f.watch = new_watch;
        }
        if !changed.is_empty() {
            self.mark_dirty(&changed, order);
        }
    }

    // ---- clock and randomness ------------------------------------------

    /// The serial date and time `NOW()` reports.
    pub fn now(&self) -> f64 {
        self.clock.unwrap_or_else(crate::date::now_utc)
    }

    /// Fixes the clock (`Some`) or returns to the system clock in UTC
    /// (`None`). Hosts that know the local time zone set this before a
    /// recalculation; tests use it to stay deterministic.
    pub fn set_clock(&mut self, serial: Option<f64>) {
        self.clock = serial;
    }

    pub(crate) fn random(&self) -> f64 {
        next_random(&self.rng)
    }

    /// Seeds the generator behind `RAND`.
    pub fn seed_random(&mut self, seed: u64) {
        self.rng
            .store(seed | 1, std::sync::atomic::Ordering::Relaxed);
    }

    // ---- inserting and deleting rows and columns -------------------------

    pub fn insert_rows(&mut self, sheet: usize, at: u32, count: u32) -> Result<(), String> {
        self.structural(sheet, true, at, count, true)
    }

    pub fn delete_rows(&mut self, sheet: usize, at: u32, count: u32) -> Result<(), String> {
        self.structural(sheet, true, at, count, false)
    }

    pub fn insert_cols(&mut self, sheet: usize, at: u32, count: u32) -> Result<(), String> {
        self.structural(sheet, false, at, count, true)
    }

    pub fn delete_cols(&mut self, sheet: usize, at: u32, count: u32) -> Result<(), String> {
        self.structural(sheet, false, at, count, false)
    }

    fn structural(
        &mut self,
        si: usize,
        rows: bool,
        at: u32,
        count: u32,
        insert: bool,
    ) -> Result<(), String> {
        if count == 0 || si >= self.sheets.len() {
            return Ok(());
        }
        let max = if rows { MAX_ROWS } else { MAX_COLS };
        if at >= max {
            return Ok(());
        }
        if insert {
            let (used_rows, used_cols) = self.sheets[si].extent();
            let used = if rows { used_rows } else { used_cols };
            if used > at && used as u64 + count as u64 > max as u64 {
                return Err("There is no room: cells would be pushed off the sheet.".into());
            }
        }
        let edit = StructuralEdit {
            sheet: self.sheets[si].id,
            rows,
            at,
            count,
            insert,
        };
        self.begin_group();
        self.snapshot();

        let sheet = &mut self.sheets[si];
        sheet.trim();
        sheet.drop_mirrors();
        match (rows, insert) {
            (true, true) => sheet.insert_rows(at, count),
            (true, false) => sheet.delete_rows(at, count),
            (false, true) => sheet.insert_cols(at, count),
            (false, false) => sheet.delete_cols(at, count),
        }
        // Sizes and merged blocks move with their rows and columns.
        let sizes = if rows {
            &mut sheet.row_heights
        } else {
            &mut sheet.col_widths
        };
        *sizes = std::mem::take(sizes)
            .into_iter()
            .filter_map(|(k, v)| edit.map(k).map(|k| (k, v)))
            .collect();
        sheet.merges = std::mem::take(&mut sheet.merges)
            .into_iter()
            .filter_map(|(r1, c1, r2, c2)| {
                if rows {
                    edit.map_span(r1, r2).map(|(a, b)| (a, c1, b, c2))
                } else {
                    edit.map_span(c1, c2).map(|(a, b)| (r1, a, r2, b))
                }
            })
            .collect();

        for s in &mut self.sheets {
            let own = s.id;
            s.each_formula_mut(&mut |_, _, f| {
                f.expr.adjust(own, &edit);
            });
        }
        for n in &mut self.names {
            n.expr.adjust(u32::MAX, &edit);
        }
        self.rebuild();
        self.end_group();
        Ok(())
    }

    // ---- undo and redo -------------------------------------------------

    /// Starts a group of edits that undo as one step. Groups nest.
    pub fn begin_group(&mut self) {
        self.history.depth += 1;
    }

    /// Ends a group started with `begin_group`.
    pub fn end_group(&mut self) {
        if self.history.depth == 0 {
            return;
        }
        self.history.depth -= 1;
        if self.history.depth == 0 && !self.history.open.is_empty() {
            let group = std::mem::take(&mut self.history.open);
            self.history.undo.push(group);
            self.history.redo.clear();
            if self.history.undo.len() > UNDO_LIMIT {
                self.history.undo.remove(0);
            }
            // Snapshots are heavy; keep only the most recent few.
            let is_snapshot =
                |g: &Vec<Change>| g.iter().any(|c| matches!(c, Change::Snapshot { .. }));
            let snapshots = self.history.undo.iter().filter(|g| is_snapshot(g)).count();
            if snapshots > SNAPSHOT_LIMIT {
                if let Some(oldest) = self.history.undo.iter().position(is_snapshot) {
                    // Everything up to and including it can no longer be undone.
                    self.history.undo.drain(..=oldest);
                }
            }
        }
    }

    /// Turns recording of undo history on or off. Loaders turn it off.
    pub fn set_recording(&mut self, on: bool) {
        self.recording = on;
    }

    pub fn clear_history(&mut self) {
        self.history.undo.clear();
        self.history.redo.clear();
        self.history.open.clear();
    }

    pub fn can_undo(&self) -> bool {
        !self.history.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.history.redo.is_empty()
    }

    fn snapshot(&mut self) {
        if self.recording && self.history.depth > 0 {
            let state = State {
                sheets: self.sheets.clone(),
                id_index: self.id_index.clone(),
                names: self.names.clone(),
            };
            self.history.open.push(Change::Snapshot {
                before: Some(Box::new(state)),
                after: None,
            });
        }
    }

    #[allow(clippy::boxed_local)]
    fn swap_state(&mut self, incoming: Box<State>) -> Box<State> {
        let State {
            sheets,
            id_index,
            names,
        } = *incoming;
        let outgoing = State {
            sheets: std::mem::replace(&mut self.sheets, sheets),
            id_index: std::mem::replace(&mut self.id_index, id_index),
            names: std::mem::replace(&mut self.names, names),
        };
        self.rebuild();
        Box::new(outgoing)
    }

    fn apply(&mut self, change: &mut Change, undo: bool) {
        match change {
            Change::Cell {
                sheet,
                row,
                col,
                before,
                after,
            } => {
                if let Some(si) = self.index_of(*sheet) {
                    let s = if undo { before } else { after };
                    self.put(si, *row, *col, Some(s.content.clone()), Some(s.style));
                }
            }
            Change::ColWidth {
                sheet,
                col,
                before,
                after,
            } => {
                if let Some(si) = self.index_of(*sheet) {
                    match if undo { *before } else { *after } {
                        Some(w) => self.sheets[si].col_widths.insert(*col, w),
                        None => self.sheets[si].col_widths.remove(col),
                    };
                }
            }
            Change::RowHeight {
                sheet,
                row,
                before,
                after,
            } => {
                if let Some(si) = self.index_of(*sheet) {
                    match if undo { *before } else { *after } {
                        Some(h) => self.sheets[si].row_heights.insert(*row, h),
                        None => self.sheets[si].row_heights.remove(row),
                    };
                }
            }
            Change::Snapshot { before, after } => {
                if undo {
                    if let Some(state) = before.take() {
                        *after = Some(self.swap_state(state));
                    }
                } else if let Some(state) = after.take() {
                    *before = Some(self.swap_state(state));
                }
            }
        }
    }

    /// Undoes the most recent edit. Returns false if there is nothing to undo.
    pub fn undo(&mut self) -> bool {
        if self.history.depth > 0 {
            return false;
        }
        let Some(mut group) = self.history.undo.pop() else {
            return false;
        };
        let was = self.recording;
        self.recording = false;
        for change in group.iter_mut().rev() {
            self.apply(change, true);
        }
        self.recording = was;
        self.history.redo.push(group);
        self.recalc();
        true
    }

    /// Redoes the most recently undone edit.
    pub fn redo(&mut self) -> bool {
        if self.history.depth > 0 {
            return false;
        }
        let Some(mut group) = self.history.redo.pop() else {
            return false;
        };
        let was = self.recording;
        self.recording = false;
        for change in group.iter_mut() {
            self.apply(change, false);
        }
        self.recording = was;
        self.history.undo.push(group);
        self.recalc();
        true
    }
}
