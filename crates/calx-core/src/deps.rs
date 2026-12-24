//! The dependency index: which formulas read which cells.
//!
//! Small precedent areas are indexed cell by cell, so "who reads B7?" is a
//! single hash lookup. Large areas (a `SUM` over a whole column, a lookup
//! table) are kept as a list of distinct areas instead.
//!
//! Only formulas that are recalculated one at a time are entered cell by
//! cell. A group of filled-down formulas (see `bulk.rs`) is entered once,
//! under its first cell, for the areas all of its rows read; what each row
//! reads relative to itself is kept with the group.

use crate::addr::{Area, SheetId};
use crate::util::FxHashMap;

/// `(sheet, row, column)`.
pub type CellKey = (SheetId, u32, u32);

/// Areas with at most this many cells are indexed per cell.
const SMALL_AREA: u64 = 64;

#[derive(Default, Clone, Debug)]
pub(crate) struct Deps {
    cells: FxHashMap<CellKey, Vec<CellKey>>,
    /// The large areas, each listed once, with the formulas that read them.
    ranges: Vec<(Area, Vec<CellKey>)>,
    range_at: FxHashMap<Area, usize>,
    /// For each column, how many of its cells have an entry in `cells`.
    per_col: FxHashMap<(SheetId, u32), u32>,
}

impl Deps {
    pub fn clear(&mut self) {
        self.cells.clear();
        self.ranges.clear();
        self.range_at.clear();
        self.per_col.clear();
    }

    /// Records that `dependent` reads `area`.
    pub fn add(&mut self, area: &Area, dependent: CellKey) {
        if area.cell_count() <= SMALL_AREA {
            for r in area.r1..=area.r2 {
                for c in area.c1..=area.c2 {
                    let list = self.cells.entry((area.sheet, r, c)).or_default();
                    if list.is_empty() {
                        *self.per_col.entry((area.sheet, c)).or_default() += 1;
                    }
                    list.push(dependent);
                }
            }
        } else {
            match self.range_at.get(area) {
                Some(&i) => self.ranges[i].1.push(dependent),
                None => {
                    self.range_at.insert(*area, self.ranges.len());
                    self.ranges.push((*area, vec![dependent]));
                }
            }
        }
    }

    /// Forgets that `dependent` reads `area`.
    pub fn remove(&mut self, area: &Area, dependent: CellKey) {
        if area.cell_count() <= SMALL_AREA {
            for r in area.r1..=area.r2 {
                for c in area.c1..=area.c2 {
                    let key = (area.sheet, r, c);
                    if let Some(list) = self.cells.get_mut(&key) {
                        if let Some(p) = list.iter().position(|d| *d == dependent) {
                            list.swap_remove(p);
                        }
                        if list.is_empty() {
                            self.cells.remove(&key);
                            let col = (area.sheet, c);
                            if let Some(n) = self.per_col.get_mut(&col) {
                                *n -= 1;
                                if *n == 0 {
                                    self.per_col.remove(&col);
                                }
                            }
                        }
                    }
                }
            }
        } else if let Some(&i) = self.range_at.get(area) {
            let list = &mut self.ranges[i].1;
            if let Some(p) = list.iter().rposition(|d| *d == dependent) {
                list.swap_remove(p);
            }
            if list.is_empty() {
                self.range_at.remove(area);
                self.ranges.swap_remove(i);
                if let Some((moved, _)) = self.ranges.get(i) {
                    self.range_at.insert(*moved, i);
                }
            }
        }
    }

    /// Number of distinct large areas; a lookup costs one check per area.
    pub fn range_count(&self) -> usize {
        self.ranges.len()
    }

    /// Calls `f` with every formula that reads `key`. `done` has one flag
    /// per large area (`range_count` of them): an area whose readers were
    /// handed out is skipped from then on, since they have all been seen.
    pub fn for_each_dependent(&self, key: CellKey, done: &mut [bool], f: &mut dyn FnMut(CellKey)) {
        if let Some(list) = self.cells.get(&key) {
            for d in list {
                f(*d);
            }
        }
        for (i, (area, list)) in self.ranges.iter().enumerate() {
            if !done[i] && area.contains(key.0, key.1, key.2) {
                done[i] = true;
                for d in list {
                    f(*d);
                }
            }
        }
    }

    /// Calls `f` with every formula that reads some cell in rows `r1..=r2`
    /// of a column.
    pub fn for_each_dependent_in(
        &self,
        sheet: SheetId,
        col: u32,
        r1: u32,
        r2: u32,
        done: &mut [bool],
        f: &mut dyn FnMut(CellKey),
    ) {
        if self.per_col.contains_key(&(sheet, col)) {
            if (r2 - r1) as usize <= self.cells.len() {
                for r in r1..=r2 {
                    if let Some(list) = self.cells.get(&(sheet, r, col)) {
                        for d in list {
                            f(*d);
                        }
                    }
                }
            } else {
                for (k, list) in &self.cells {
                    if k.0 == sheet && k.2 == col && k.1 >= r1 && k.1 <= r2 {
                        for d in list {
                            f(*d);
                        }
                    }
                }
            }
        }
        let rows = Area {
            sheet,
            r1,
            c1: col,
            r2,
            c2: col,
        };
        for (i, (area, list)) in self.ranges.iter().enumerate() {
            if !done[i] && area.intersects(&rows) {
                done[i] = true;
                for d in list {
                    f(*d);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dependents(d: &Deps, key: CellKey) -> Vec<CellKey> {
        let mut out = Vec::new();
        let mut done = vec![false; d.range_count()];
        d.for_each_dependent(key, &mut done, &mut |k| out.push(k));
        out.sort();
        out
    }

    #[test]
    fn small_and_large_areas() {
        let mut d = Deps::default();
        let small = Area::new(0, 0, 0, 2, 0); // A1:A3
        let large = Area::new(0, 0, 1, 999, 1); // B1:B1000
        d.add(&small, (0, 5, 5));
        d.add(&large, (0, 6, 6));
        d.add(&large, (0, 7, 7));
        assert_eq!(dependents(&d, (0, 1, 0)), vec![(0, 5, 5)]);
        assert_eq!(dependents(&d, (0, 500, 1)), vec![(0, 6, 6), (0, 7, 7)]);
        assert_eq!(dependents(&d, (1, 500, 1)), vec![]);
        assert_eq!(d.range_count(), 1);
        d.remove(&large, (0, 6, 6));
        assert_eq!(dependents(&d, (0, 500, 1)), vec![(0, 7, 7)]);
        d.remove(&large, (0, 7, 7));
        d.remove(&small, (0, 5, 5));
        assert_eq!(dependents(&d, (0, 1, 0)), vec![]);
        assert_eq!(d.range_count(), 0);
    }

    #[test]
    fn rows_of_a_column() {
        let mut d = Deps::default();
        d.add(&Area::cell(0, 4, 2), (0, 0, 9));
        d.add(&Area::cell(0, 8, 2), (0, 1, 9));
        d.add(&Area::cell(0, 8, 3), (0, 2, 9));
        d.add(&Area::new(0, 0, 2, 999, 2), (0, 3, 9));
        d.add(&Area::new(0, 500, 2, 999, 2), (0, 4, 9));
        let read = |r1: u32, r2: u32| {
            let mut out = Vec::new();
            let mut done = vec![false; d.range_count()];
            d.for_each_dependent_in(0, 2, r1, r2, &mut done, &mut |k| out.push(k));
            out.sort();
            out
        };
        assert_eq!(read(0, 3), vec![(0, 3, 9)]);
        assert_eq!(read(4, 8), vec![(0, 0, 9), (0, 1, 9), (0, 3, 9)]);
        assert_eq!(read(600, 700), vec![(0, 3, 9), (0, 4, 9)]);
    }

    #[test]
    fn an_area_hands_out_its_readers_once() {
        let mut d = Deps::default();
        let large = Area::new(0, 0, 1, 999, 1);
        d.add(&large, (0, 6, 6));
        let mut done = vec![false; d.range_count()];
        let mut seen = 0;
        d.for_each_dependent((0, 1, 1), &mut done, &mut |_| seen += 1);
        d.for_each_dependent((0, 2, 1), &mut done, &mut |_| seen += 1);
        assert_eq!(seen, 1);
    }
}
