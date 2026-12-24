//! Copy, paste, fill and sort.

/// A copied block of cells.
#[derive(Clone, Debug, Default)]
pub struct Clip {}

/// What a paste brings along.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paste {
    All,
}
