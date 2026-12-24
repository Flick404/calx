//! The dependency index: which formulas read which cells.
//!
//! Small precedent areas are indexed cell by cell, so "who reads B7?" is a
//! single hash lookup. Large areas (a `SUM` over a whole column, a lookup
//! table) are kept as a list of distinct areas instead.

use crate::addr::{Area, SheetId};
use crate::util::FxHashMap;

/// `(sheet, row, column)`.
pub type CellKey = (SheetId, u32, u32);

/// Areas with at most this many cells are indexed per cell.
const SMALL_AREA: u64 = 64;

#[derive(Default, Clone, Debug)]
pub(crate) struct Deps {
    cells: FxHashMap<CellKey, Vec<CellKey>>,
    ranges: FxHashMap<Area, Vec<CellKey>>,
}

impl Deps {
    pub fn clear(&mut self) {
        self.cells.clear();
        self.ranges.clear();
    }

    /// Records that `dependent` reads `area`.
    pub fn add(&mut self, area: &Area, dependent: CellKey) {
        if area.cell_count() <= SMALL_AREA {
            for r in area.r1..=area.r2 {
                for c in area.c1..=area.c2 {
                    self.cells
                        .entry((area.sheet, r, c))
                        .or_default()
                        .push(dependent);
                }
            }
        } else {
            self.ranges.entry(*area).or_default().push(dependent);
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
                        }
                    }
                }
            }
        } else if let Some(list) = self.ranges.get_mut(area) {
            if let Some(p) = list.iter().position(|d| *d == dependent) {
                list.swap_remove(p);
            }
            if list.is_empty() {
                self.ranges.remove(area);
            }
        }
    }

    /// Number of distinct large areas; a lookup costs one check per area.
    pub fn range_count(&self) -> usize {
        self.ranges.len()
    }

    /// Calls `f` with every formula cell that reads `key`.
    pub fn for_each_dependent(&self, key: CellKey, f: &mut dyn FnMut(CellKey)) {
        if let Some(list) = self.cells.get(&key) {
            for d in list {
                f(*d);
            }
        }
        for (area, list) in &self.ranges {
            if area.contains(key.0, key.1, key.2) {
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
        d.for_each_dependent(key, &mut |k| out.push(k));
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
}
