//! Cell addresses in A1 notation.

/// Number of rows in a sheet (the same limit .xlsx files use).
pub const MAX_ROWS: u32 = 1_048_576;
/// Number of columns in a sheet (`A` to `XFD`).
pub const MAX_COLS: u32 = 16_384;

/// Stable identifier of a sheet. It survives renaming and reordering.
pub type SheetId = u32;

/// A rectangular block of cells on one sheet. Bounds are inclusive and zero-based.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Area {
    pub sheet: SheetId,
    pub r1: u32,
    pub c1: u32,
    pub r2: u32,
    pub c2: u32,
}

impl Area {
    pub fn new(sheet: SheetId, r1: u32, c1: u32, r2: u32, c2: u32) -> Area {
        Area {
            sheet,
            r1: r1.min(r2),
            c1: c1.min(c2),
            r2: r1.max(r2),
            c2: c1.max(c2),
        }
    }

    pub fn cell(sheet: SheetId, row: u32, col: u32) -> Area {
        Area {
            sheet,
            r1: row,
            c1: col,
            r2: row,
            c2: col,
        }
    }

    pub fn rows(&self) -> u32 {
        self.r2 - self.r1 + 1
    }

    pub fn cols(&self) -> u32 {
        self.c2 - self.c1 + 1
    }

    pub fn cell_count(&self) -> u64 {
        self.rows() as u64 * self.cols() as u64
    }

    /// Keep the top left corner and take the dimensions of another range.
    pub(crate) fn sized_like(self, other: Area) -> Area {
        Area {
            r2: (self.r1 + other.rows() - 1).min(MAX_ROWS - 1),
            c2: (self.c1 + other.cols() - 1).min(MAX_COLS - 1),
            ..self
        }
    }

    pub fn is_single(&self) -> bool {
        self.r1 == self.r2 && self.c1 == self.c2
    }

    pub fn contains(&self, sheet: SheetId, row: u32, col: u32) -> bool {
        self.sheet == sheet && row >= self.r1 && row <= self.r2 && col >= self.c1 && col <= self.c2
    }

    pub fn intersects(&self, other: &Area) -> bool {
        self.sheet == other.sheet
            && self.r1 <= other.r2
            && other.r1 <= self.r2
            && self.c1 <= other.c2
            && other.c1 <= self.c2
    }
}

/// Column letters for a zero-based column index: `0 -> "A"`, `26 -> "AA"`.
pub fn col_name(col: u32) -> String {
    let mut n = col as u64 + 1;
    let mut buf = [0u8; 8];
    let mut i = buf.len();
    while n > 0 {
        let rem = ((n - 1) % 26) as u8;
        i -= 1;
        buf[i] = b'A' + rem;
        n = (n - 1) / 26;
    }
    String::from_utf8_lossy(&buf[i..]).into_owned()
}

/// Zero-based column index for column letters, if they name a valid column.
pub fn col_index(name: &str) -> Option<u32> {
    if name.is_empty() || name.len() > 3 {
        return None;
    }
    let mut n: u32 = 0;
    for b in name.bytes() {
        if !b.is_ascii_alphabetic() {
            return None;
        }
        n = n * 26 + (b.to_ascii_uppercase() - b'A') as u32 + 1;
    }
    if n > MAX_COLS {
        None
    } else {
        Some(n - 1)
    }
}

/// `(0, 0) -> "A1"`.
pub fn cell_name(row: u32, col: u32) -> String {
    format!("{}{}", col_name(col), row + 1)
}

/// `(0, 0, 1, 1) -> "A1:B2"`; a single cell prints as `"A1"`.
pub fn area_name(r1: u32, c1: u32, r2: u32, c2: u32) -> String {
    if r1 == r2 && c1 == c2 {
        cell_name(r1, c1)
    } else {
        format!("{}:{}", cell_name(r1, c1), cell_name(r2, c2))
    }
}

/// Parses `B3` or `$B$3` into zero-based `(row, col)`.
pub fn parse_cell(s: &str) -> Option<(u32, u32)> {
    let s = s.trim();
    let bytes = s.as_bytes();
    let mut i = 0;
    if i < bytes.len() && bytes[i] == b'$' {
        i += 1;
    }
    let col_start = i;
    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
        i += 1;
    }
    let col = col_index(&s[col_start..i])?;
    if i < bytes.len() && bytes[i] == b'$' {
        i += 1;
    }
    let row_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i != bytes.len() || row_start == i || i - row_start > 7 {
        return None;
    }
    let row: u32 = s[row_start..i].parse().ok()?;
    if row == 0 || row > MAX_ROWS {
        return None;
    }
    Some((row - 1, col))
}

/// Parses `A1`, `A1:B2`, `A:C` or `2:5` into `(r1, c1, r2, c2)`.
pub fn parse_area(s: &str) -> Option<(u32, u32, u32, u32)> {
    let s = s.trim();
    match s.split_once(':') {
        None => parse_cell(s).map(|(r, c)| (r, c, r, c)),
        Some((a, b)) => {
            if let (Some((r1, c1)), Some((r2, c2))) = (parse_cell(a), parse_cell(b)) {
                return Some((r1.min(r2), c1.min(c2), r1.max(r2), c1.max(c2)));
            }
            let strip = |t: &str| t.trim().trim_start_matches('$').to_string();
            let (a, b) = (strip(a), strip(b));
            if let (Some(c1), Some(c2)) = (col_index(&a), col_index(&b)) {
                return Some((0, c1.min(c2), MAX_ROWS - 1, c1.max(c2)));
            }
            if let (Ok(r1), Ok(r2)) = (a.parse::<u32>(), b.parse::<u32>()) {
                if r1 >= 1 && r2 >= 1 && r1 <= MAX_ROWS && r2 <= MAX_ROWS {
                    return Some((r1.min(r2) - 1, 0, r1.max(r2) - 1, MAX_COLS - 1));
                }
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_names_round_trip() {
        assert_eq!(col_name(0), "A");
        assert_eq!(col_name(25), "Z");
        assert_eq!(col_name(26), "AA");
        assert_eq!(col_name(701), "ZZ");
        assert_eq!(col_name(702), "AAA");
        assert_eq!(col_name(16383), "XFD");
        for c in [0, 1, 25, 26, 27, 51, 52, 701, 702, 703, 16383] {
            assert_eq!(col_index(&col_name(c)), Some(c));
        }
        assert_eq!(col_index("XFE"), None);
        assert_eq!(col_index(""), None);
        assert_eq!(col_index("a"), Some(0));
    }

    #[test]
    fn cells_and_areas() {
        assert_eq!(parse_cell("A1"), Some((0, 0)));
        assert_eq!(parse_cell("$C$10"), Some((9, 2)));
        assert_eq!(parse_cell("XFD1048576"), Some((1_048_575, 16_383)));
        assert_eq!(parse_cell("A0"), None);
        assert_eq!(parse_cell("A1048577"), None);
        assert_eq!(parse_cell("1A"), None);
        assert_eq!(parse_area("B2:A1"), Some((0, 0, 1, 1)));
        assert_eq!(parse_area("A:B"), Some((0, 0, MAX_ROWS - 1, 1)));
        assert_eq!(parse_area("2:3"), Some((1, 0, 2, MAX_COLS - 1)));
        assert_eq!(area_name(0, 0, 1, 1), "A1:B2");
        assert_eq!(cell_name(9, 27), "AB10");
    }
}
