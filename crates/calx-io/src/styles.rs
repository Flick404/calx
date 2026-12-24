//! Reading `styles.xml` and the theme colours it refers to.

use std::collections::HashMap;
use std::sync::Arc;

use calx_core::numfmt::builtin_format;
use calx_core::{Border, BorderKind, Borders, HAlign, Rgb, Style, VAlign};

use crate::xml::{unescape, Node};

/// The order in which `theme="n"` counts the colours of a theme.
const THEME_ORDER: [&str; 12] = [
    "lt1", "dk1", "lt2", "dk2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6",
    "hlink", "folHlink",
];

/// The colours of the standard Office theme, for files without a theme part.
const DEFAULT_THEME: [u32; 12] = [
    0xFFFFFF, 0x000000, 0xE7E6E6, 0x44546A, 0x4472C4, 0xED7D31, 0xA5A5A5, 0xFFC000, 0x5B9BD5,
    0x70AD47, 0x0563C1, 0x954F72,
];

/// The legacy palette behind `indexed="n"`.
const INDEXED: [u32; 64] = [
    0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, // 0-7
    0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, // 8-15
    0x800000, 0x008000, 0x000080, 0x808000, 0x800080, 0x008080, 0xC0C0C0, 0x808080, // 16-23
    0x9999FF, 0x993366, 0xFFFFCC, 0xCCFFFF, 0x660066, 0xFF8080, 0x0066CC, 0xCCCCFF, // 24-31
    0x000080, 0xFF00FF, 0xFFFF00, 0x00FFFF, 0x800080, 0x800000, 0x008080, 0x0000FF, // 32-39
    0x00CCFF, 0xCCFFFF, 0xCCFFCC, 0xFFFF99, 0x99CCFF, 0xFF99CC, 0xCC99FF, 0xFFCC99, // 40-47
    0x3366FF, 0x33CCCC, 0x99CC00, 0xFFCC00, 0xFF9900, 0xFF6600, 0x666699, 0x969696, // 48-55
    0x003366, 0x339966, 0x003300, 0x333300, 0x993300, 0x993366, 0x333399, 0x333333, // 56-63
];

fn rgb(v: u32) -> Rgb {
    Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// `Rgb::from_hex` for text that may be anything.
fn hex(s: &str) -> Option<Rgb> {
    let s = s.trim();
    if s.bytes().all(|b| b.is_ascii_hexdigit()) {
        Rgb::from_hex(s)
    } else {
        None
    }
}

pub struct Palette {
    theme: Vec<Rgb>,
    indexed: Vec<Rgb>,
}

impl Palette {
    pub fn new(theme: Option<&Node>) -> Palette {
        let scheme = theme.and_then(|t| t.find("clrScheme"));
        let color = |i: usize| {
            let entry = scheme?.child(THEME_ORDER[i])?.children.first()?;
            match entry.name.as_str() {
                "sysClr" => hex(entry.attr("lastClr")?),
                _ => hex(entry.attr("val")?),
            }
        };
        Palette {
            theme: (0..12)
                .map(|i| color(i).unwrap_or(rgb(DEFAULT_THEME[i])))
                .collect(),
            indexed: INDEXED.iter().map(|&v| rgb(v)).collect(),
        }
    }

    /// The colour an element such as `<color theme="4" tint="0.4"/>` names.
    /// `None` is the automatic colour.
    fn resolve(&self, node: Option<&Node>) -> Option<Rgb> {
        let node = node?;
        let base = if let Some(c) = node.attr("rgb").and_then(hex) {
            c
        } else if let Some(i) = node.num::<usize>("theme") {
            *self.theme.get(i)?
        } else {
            *self.indexed.get(node.num::<usize>("indexed")?)?
        };
        match node.num::<f64>("tint") {
            Some(t) if t != 0.0 && t.is_finite() => Some(tinted(base, t.clamp(-1.0, 1.0))),
            _ => Some(base),
        }
    }
}

/// Darkens (`tint < 0`) or lightens (`tint > 0`) a colour by moving its
/// luminance towards black or white, leaving hue and saturation alone.
/// Hue, luminance and saturation are whole numbers up to 240, as in Excel,
/// so that the rounding comes out the same.
fn tinted(c: Rgb, tint: f64) -> Rgb {
    const M: i32 = 240;
    const FULL: i32 = 255;
    let [r, g, b] = [c.0, c.1, c.2].map(i32::from);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (sum, d) = (max + min, max - min);
    let l = (sum * M + FULL) / (2 * FULL);
    let (h, s) = if d == 0 {
        (0, 0)
    } else {
        let room = if l <= M / 2 { sum } else { 2 * FULL - sum };
        let s = (d * M + room / 2) / room;
        let [dr, dg, db] = [r, g, b].map(|v| ((max - v) * (M / 6) + d / 2) / d);
        let h = if r == max {
            db - dg
        } else if g == max {
            M / 3 + dr - db
        } else {
            2 * M / 3 + dg - dr
        };
        (h, s)
    };
    let target = if tint < 0.0 {
        l as f64 * (1.0 + tint)
    } else {
        l as f64 * (1.0 - tint) + M as f64 * tint
    };
    // Files store tints such as 0.79998 for 0.8.
    let l = (target + 0.01).floor() as i32;
    let q = if l <= M / 2 {
        (l * (M + s) + M / 2) / M
    } else {
        l + s - (l * s + M / 2) / M
    };
    let p = 2 * l - q;
    let channel = |h: i32| {
        let h = h.rem_euclid(M);
        let v = if h < M / 6 {
            p + ((q - p) * h + M / 12) / (M / 6)
        } else if h < M / 2 {
            q
        } else if h < 2 * M / 3 {
            p + ((q - p) * (2 * M / 3 - h) + M / 12) / (M / 6)
        } else {
            p
        };
        ((v * FULL + M / 2) / M).clamp(0, FULL) as u8
    };
    Rgb(channel(h + M / 3), channel(h), channel(h - M / 3))
}

/// An on/off element such as `<b/>` or `<b val="0"/>`.
fn flag(node: &Node, name: &str) -> bool {
    node.child(name)
        .is_some_and(|n| !matches!(n.attr("val"), Some("0" | "false" | "none")))
}

/// The part of a style that comes from a font.
fn read_font(font: &Node, palette: &Palette, default_color: Option<&Node>) -> Style {
    let color = font.child("color");
    let same = |a: &Node, b: &Node| {
        ["rgb", "theme", "indexed", "tint", "auto"]
            .iter()
            .all(|k| a.attr(k) == b.attr(k))
    };
    let is_default = color.is_none_or(|c| {
        default_color.is_some_and(|d| same(c, d))
            || (c.attr("rgb").is_none()
                && c.attr("theme") == Some("1")
                && c.num::<f64>("tint").unwrap_or(0.0) == 0.0)
    });
    let size = font
        .child("sz")
        .and_then(|s| s.num::<f64>("val"))
        .map(|s| (s * 10.0).round() as u16);
    Style {
        bold: flag(font, "b"),
        italic: flag(font, "i"),
        underline: flag(font, "u"),
        strike: flag(font, "strike"),
        font_size: size.filter(|&s| s != 110 && s != 0),
        color: if is_default {
            None
        } else {
            palette.resolve(color)
        },
        ..Style::default()
    }
}

fn read_fill(fill: &Node, palette: &Palette) -> Option<Rgb> {
    let pattern = fill.child("patternFill")?;
    if pattern.attr("patternType") != Some("solid") {
        return None;
    }
    palette.resolve(pattern.child("fgColor"))
}

fn read_borders(node: &Node, palette: &Palette) -> Borders {
    let edge = |names: [&str; 2]| {
        let Some(e) = names.iter().find_map(|n| node.child(n)) else {
            return Border::default();
        };
        let kind = match e.attr("style").unwrap_or("none") {
            "none" => BorderKind::None,
            "medium" => BorderKind::Medium,
            "thick" => BorderKind::Thick,
            "double" => BorderKind::Double,
            "dotted" | "hair" => BorderKind::Dotted,
            "dashed" | "dashDot" | "dashDotDot" | "mediumDashed" | "mediumDashDot"
            | "mediumDashDotDot" | "slantDashDot" => BorderKind::Dashed,
            _ => BorderKind::Thin,
        };
        if kind == BorderKind::None {
            return Border::default();
        }
        Border {
            kind,
            color: palette.resolve(e.child("color")),
        }
    };
    Borders {
        top: edge(["top", "top"]),
        bottom: edge(["bottom", "bottom"]),
        left: edge(["left", "start"]),
        right: edge(["right", "end"]),
    }
}

/// The style each entry of `cellXfs` stands for.
pub fn read_styles(root: &Node, mut palette: Palette) -> Vec<Style> {
    for (i, c) in root
        .child("colors")
        .into_iter()
        .flat_map(|c| c.list("indexedColors", "rgbColor"))
        .enumerate()
    {
        if let (Some(slot), Some(c)) = (palette.indexed.get_mut(i), c.attr("rgb").and_then(hex)) {
            *slot = c;
        }
    }
    let formats: HashMap<u32, Arc<str>> = root
        .list("numFmts", "numFmt")
        .filter_map(|n| {
            Some((
                n.num("numFmtId")?,
                Arc::from(unescape(n.attr("formatCode")?)),
            ))
        })
        .collect();
    let default_color = root
        .list("fonts", "font")
        .next()
        .and_then(|f| f.child("color"));
    let fonts: Vec<Style> = root
        .list("fonts", "font")
        .map(|f| read_font(f, &palette, default_color))
        .collect();
    let fills: Vec<Option<Rgb>> = root
        .list("fills", "fill")
        .map(|f| read_fill(f, &palette))
        .collect();
    let borders: Vec<Borders> = root
        .list("borders", "border")
        .map(|b| read_borders(b, &palette))
        .collect();

    let index = |xf: &Node, name: &str| xf.num::<usize>(name).unwrap_or(0);
    root.list("cellXfs", "xf")
        .map(|xf| {
            let mut s = fonts.get(index(xf, "fontId")).cloned().unwrap_or_default();
            s.fill = fills.get(index(xf, "fillId")).copied().flatten();
            s.borders = borders
                .get(index(xf, "borderId"))
                .copied()
                .unwrap_or_default();
            let id = xf.num::<u32>("numFmtId").unwrap_or(0);
            if let Some(code) = formats
                .get(&id)
                .cloned()
                .or_else(|| builtin_format(id).map(Arc::from))
            {
                if !code.is_empty() && !code.eq_ignore_ascii_case("general") {
                    s.num_fmt = code;
                }
            }
            if let Some(a) = xf.child("alignment") {
                s.h_align = match a.attr("horizontal") {
                    Some("left" | "justify") => HAlign::Left,
                    Some("center" | "centerContinuous" | "distributed") => HAlign::Center,
                    Some("right") => HAlign::Right,
                    _ => HAlign::General,
                };
                s.v_align = match a.attr("vertical") {
                    Some("top" | "justify") => VAlign::Top,
                    Some("center" | "distributed") => VAlign::Middle,
                    _ => VAlign::Bottom,
                };
                s.wrap = matches!(a.attr("wrapText"), Some("1" | "true"));
            }
            s
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tints() {
        // The shades in Excel's colour picker for the Office theme.
        for (base, tint, shown) in [
            ("4472C4", 0.7999816888943144, "D9E1F2"),
            ("4472C4", 0.5999938962981048, "B4C6E7"),
            ("4472C4", 0.3999755851924192, "8EA9DB"),
            ("4472C4", -0.249977111117893, "305496"),
            ("4472C4", -0.499984740745262, "203764"),
            ("ED7D31", 0.7999816888943144, "FCE4D6"),
            ("ED7D31", -0.499984740745262, "833C0C"),
            ("70AD47", 0.5999938962981048, "C6E0B4"),
            ("70AD47", -0.249977111117893, "548235"),
            ("44546A", 0.7999816888943144, "D6DCE4"),
            ("FFFFFF", -0.0499893185216834, "F2F2F2"),
            ("FFFFFF", -0.249977111117893, "BFBFBF"),
            ("000000", 0.499984740745262, "808080"),
        ] {
            assert_eq!(
                tinted(hex(base).unwrap(), tint).to_hex(),
                shown,
                "{base} {tint}"
            );
        }
    }

    #[test]
    fn malformed_colours_are_ignored() {
        assert_eq!(hex("aéaéaa"), None);
        assert_eq!(hex("+12345"), None);
        assert_eq!(hex("80FF0000"), Some(Rgb(255, 0, 0)));
    }
}
