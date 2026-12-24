//! Cell formatting.

use std::collections::HashMap;
use std::sync::Arc;

/// An sRGB colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    /// Parses `RRGGBB`, `#RRGGBB` or `AARRGGBB`.
    pub fn from_hex(s: &str) -> Option<Rgb> {
        let s = s.trim().trim_start_matches('#');
        let s = match s.len() {
            6 => s,
            8 => &s[2..],
            _ => return None,
        };
        let v = u32::from_str_radix(s, 16).ok()?;
        Some(Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
    }

    /// `RRGGBB` in upper case.
    pub fn to_hex(self) -> String {
        format!("{:02X}{:02X}{:02X}", self.0, self.1, self.2)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum HAlign {
    /// Text to the left, numbers to the right.
    #[default]
    General,
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum VAlign {
    Top,
    Middle,
    #[default]
    Bottom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum BorderKind {
    #[default]
    None,
    Thin,
    Medium,
    Thick,
    Dashed,
    Dotted,
    Double,
}

/// One edge of a cell border.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Border {
    pub kind: BorderKind,
    /// `None` means the automatic colour.
    pub color: Option<Rgb>,
}

impl Border {
    pub fn thin() -> Border {
        Border {
            kind: BorderKind::Thin,
            color: None,
        }
    }

    pub fn is_none(&self) -> bool {
        self.kind == BorderKind::None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct Borders {
    pub top: Border,
    pub bottom: Border,
    pub left: Border,
    pub right: Border,
}

impl Borders {
    pub fn is_none(&self) -> bool {
        self.top.is_none() && self.bottom.is_none() && self.left.is_none() && self.right.is_none()
    }

    pub fn all(b: Border) -> Borders {
        Borders {
            top: b,
            bottom: b,
            left: b,
            right: b,
        }
    }
}

/// The formatting of a cell.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    /// Font size in tenths of a point (`110` is 11 pt). `None` is the default size.
    pub font_size: Option<u16>,
    /// Text colour. `None` is the default.
    pub color: Option<Rgb>,
    /// Background colour. `None` is no fill.
    pub fill: Option<Rgb>,
    pub h_align: HAlign,
    pub v_align: VAlign,
    pub wrap: bool,
    /// Number format code, e.g. `General`, `0.00`, `yyyy-mm-dd`.
    pub num_fmt: Arc<str>,
    pub borders: Borders,
}

impl Default for Style {
    fn default() -> Style {
        Style {
            bold: false,
            italic: false,
            underline: false,
            strike: false,
            font_size: None,
            color: None,
            fill: None,
            h_align: HAlign::General,
            v_align: VAlign::Bottom,
            wrap: false,
            num_fmt: Arc::from("General"),
            borders: Borders::default(),
        }
    }
}

impl Style {
    pub fn is_general(&self) -> bool {
        self.num_fmt.is_empty() || self.num_fmt.eq_ignore_ascii_case("general")
    }

    pub fn with_format(mut self, code: &str) -> Style {
        self.num_fmt = Arc::from(code);
        self
    }
}

/// Index of a style in the workbook's style table. `0` is the default style.
pub type StyleId = u32;

/// The workbook's table of distinct styles. Styles are only ever added,
/// so a `StyleId` stays valid for the life of the workbook.
#[derive(Clone, Debug)]
pub struct StylePool {
    styles: Vec<Style>,
    index: HashMap<Style, StyleId>,
}

impl Default for StylePool {
    fn default() -> StylePool {
        let mut pool = StylePool {
            styles: Vec::new(),
            index: HashMap::new(),
        };
        pool.intern(Style::default());
        pool
    }
}

impl StylePool {
    pub fn intern(&mut self, style: Style) -> StyleId {
        if let Some(&id) = self.index.get(&style) {
            return id;
        }
        let id = self.styles.len() as StyleId;
        self.styles.push(style.clone());
        self.index.insert(style, id);
        id
    }

    pub fn get(&self, id: StyleId) -> &Style {
        self.styles.get(id as usize).unwrap_or(&self.styles[0])
    }

    pub fn len(&self) -> usize {
        self.styles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.styles.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Style> {
        self.styles.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_colours() {
        assert_eq!(Rgb::from_hex("FF8000"), Some(Rgb(255, 128, 0)));
        assert_eq!(Rgb::from_hex("#ff8000"), Some(Rgb(255, 128, 0)));
        assert_eq!(Rgb::from_hex("FFFF8000"), Some(Rgb(255, 128, 0)));
        assert_eq!(Rgb::from_hex("xyz"), None);
        assert_eq!(Rgb(255, 128, 0).to_hex(), "FF8000");
    }

    #[test]
    fn pool_interns() {
        let mut pool = StylePool::default();
        let bold = Style {
            bold: true,
            ..Style::default()
        };
        let a = pool.intern(bold.clone());
        let b = pool.intern(bold);
        assert_eq!(a, b);
        assert_eq!(pool.intern(Style::default()), 0);
        assert_eq!(pool.len(), 2);
        assert!(pool.get(a).bold);
    }
}
