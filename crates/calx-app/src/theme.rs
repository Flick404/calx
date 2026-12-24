//! Calx's own look: warm paper tones with an oxide accent.

use egui::{Color32, CornerRadius, Stroke, Visuals};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Light,
    Dark,
}

/// The colours the app paints with.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub mode: Mode,
    /// Behind the cells.
    pub sheet: Color32,
    /// Bars, tabs and menus.
    pub chrome: Color32,
    /// Row and column headers.
    pub header: Color32,
    pub header_selected: Color32,
    pub header_text: Color32,
    pub grid_line: Color32,
    pub divider: Color32,
    pub text: Color32,
    pub muted: Color32,
    /// The oxide accent: selection, the active tab, focus.
    pub accent: Color32,
    pub accent_soft: Color32,
    pub selection_fill: Color32,
    pub error: Color32,
    pub spill: Color32,
    pub editor: Color32,
}

impl Palette {
    pub fn light() -> Palette {
        Palette {
            mode: Mode::Light,
            sheet: Color32::from_rgb(0xFD, 0xFC, 0xF9),
            chrome: Color32::from_rgb(0xF5, 0xF2, 0xEB),
            header: Color32::from_rgb(0xF0, 0xEC, 0xE3),
            header_selected: Color32::from_rgb(0xEA, 0xD9, 0xCD),
            header_text: Color32::from_rgb(0x6F, 0x68, 0x5B),
            grid_line: Color32::from_rgb(0xE6, 0xE1, 0xD6),
            divider: Color32::from_rgb(0xD9, 0xD3, 0xC5),
            text: Color32::from_rgb(0x27, 0x23, 0x1D),
            muted: Color32::from_rgb(0x8A, 0x83, 0x75),
            accent: Color32::from_rgb(0xB4, 0x4F, 0x26),
            accent_soft: Color32::from_rgb(0xD9, 0x8E, 0x6A),
            selection_fill: Color32::from_rgba_unmultiplied(0xB4, 0x4F, 0x26, 26),
            error: Color32::from_rgb(0xB3, 0x26, 0x1E),
            spill: Color32::from_rgba_unmultiplied(0xB4, 0x4F, 0x26, 120),
            editor: Color32::from_rgb(0xFF, 0xFF, 0xFF),
        }
    }

    pub fn dark() -> Palette {
        Palette {
            mode: Mode::Dark,
            sheet: Color32::from_rgb(0x1E, 0x1C, 0x19),
            chrome: Color32::from_rgb(0x27, 0x24, 0x20),
            header: Color32::from_rgb(0x2B, 0x28, 0x23),
            header_selected: Color32::from_rgb(0x4A, 0x33, 0x27),
            header_text: Color32::from_rgb(0xA8, 0xA0, 0x90),
            grid_line: Color32::from_rgb(0x34, 0x31, 0x2B),
            divider: Color32::from_rgb(0x42, 0x3E, 0x36),
            text: Color32::from_rgb(0xEA, 0xE5, 0xDA),
            muted: Color32::from_rgb(0x94, 0x8C, 0x7D),
            accent: Color32::from_rgb(0xE5, 0x7F, 0x4D),
            accent_soft: Color32::from_rgb(0x9A, 0x56, 0x36),
            selection_fill: Color32::from_rgba_unmultiplied(0xE5, 0x7F, 0x4D, 38),
            error: Color32::from_rgb(0xF2, 0x7D, 0x73),
            spill: Color32::from_rgba_unmultiplied(0xE5, 0x7F, 0x4D, 140),
            editor: Color32::from_rgb(0x15, 0x14, 0x12),
        }
    }

    pub fn of(mode: Mode) -> Palette {
        match mode {
            Mode::Light => Palette::light(),
            Mode::Dark => Palette::dark(),
        }
    }

    /// Applies the palette to egui's widgets.
    pub fn apply(&self, ctx: &egui::Context) {
        let mut v = match self.mode {
            Mode::Light => Visuals::light(),
            Mode::Dark => Visuals::dark(),
        };
        v.panel_fill = self.chrome;
        v.window_fill = self.chrome;
        v.extreme_bg_color = self.editor;
        v.faint_bg_color = self.header;
        v.override_text_color = Some(self.text);
        v.hyperlink_color = self.accent;
        v.selection.bg_fill = self.accent.gamma_multiply(0.35);
        v.selection.stroke = Stroke::new(1.0, self.accent);
        v.window_stroke = Stroke::new(1.0, self.divider);
        v.window_corner_radius = CornerRadius::same(8);
        v.menu_corner_radius = CornerRadius::same(6);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, self.divider);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, self.text);
        let radius = CornerRadius::same(5);
        for w in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = radius;
            w.fg_stroke = Stroke::new(1.0, self.text);
        }
        v.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        v.widgets.inactive.bg_fill = self.header;
        v.widgets.inactive.bg_stroke = Stroke::NONE;
        v.widgets.hovered.weak_bg_fill = self.header;
        v.widgets.hovered.bg_fill = self.header;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, self.divider);
        v.widgets.active.weak_bg_fill = self.header_selected;
        v.widgets.active.bg_fill = self.header_selected;
        v.widgets.active.bg_stroke = Stroke::new(1.0, self.accent_soft);
        v.widgets.open.weak_bg_fill = self.header;
        v.widgets.open.bg_fill = self.header;
        ctx.set_visuals(v);
        ctx.all_styles_mut(|style| {
            style.spacing.item_spacing = egui::vec2(6.0, 4.0);
            style.spacing.button_padding = egui::vec2(8.0, 3.0);
            style.spacing.menu_margin = egui::Margin::same(6);
            style.interaction.selectable_labels = false;
        });
    }
}

/// The colours offered for text and fills: a small, considered set.
pub const SWATCHES: [(&str, [u8; 3]); 20] = [
    ("Ink", [0x27, 0x23, 0x1D]),
    ("Graphite", [0x5C, 0x56, 0x4B]),
    ("Stone", [0x9A, 0x93, 0x85]),
    ("Linen", [0xEE, 0xE9, 0xDD]),
    ("White", [0xFF, 0xFF, 0xFF]),
    ("Oxide", [0xB4, 0x4F, 0x26]),
    ("Brick", [0x9C, 0x2F, 0x25]),
    ("Amber", [0xC9, 0x8A, 0x14]),
    ("Moss", [0x55, 0x7A, 0x3A]),
    ("Pine", [0x1F, 0x6B, 0x55]),
    ("Sea", [0x1D, 0x6F, 0x8C]),
    ("Indigo", [0x3B, 0x4F, 0xA3]),
    ("Plum", [0x7A, 0x3E, 0x8E]),
    ("Rose", [0xB8, 0x3F, 0x66]),
    ("Blush", [0xF6, 0xDD, 0xD3]),
    ("Butter", [0xF7, 0xEB, 0xC2]),
    ("Sage", [0xDD, 0xE8, 0xD2]),
    ("Mist", [0xD6, 0xE8, 0xEE]),
    ("Lilac", [0xE4, 0xDD, 0xF2]),
    ("Sand", [0xEB, 0xDF, 0xC8]),
];
