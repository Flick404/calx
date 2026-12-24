//! Application state and the window chrome: menus, toolbar, formula bar,
//! sheet tabs and status line. The grid itself lives in `grid.rs`.

use std::sync::mpsc::{channel, Receiver, Sender};

use calx_core::functions::{self, Category};
use calx_core::{
    area_name, cell_name, Border, BorderKind, Borders, Clip, HAlign, Paste, Rgb, Style, Value,
    Workbook,
};
use egui::{Align, Color32, Key, Layout, Modifiers, RichText, Sense, Stroke, Ui};

use crate::files::IoEvent;
use crate::theme::{Mode, Palette, SWATCHES};

/// `(first row, first column, last row, last column)`, inclusive.
pub type Block = (u32, u32, u32, u32);

/// The selected block: `anchor` is where the selection started and where
/// typing goes; `cursor` is the corner that moves when it is extended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: (u32, u32),
    pub cursor: (u32, u32),
}

impl Selection {
    pub fn at(row: u32, col: u32) -> Selection {
        Selection {
            anchor: (row, col),
            cursor: (row, col),
        }
    }

    pub fn block(&self) -> Block {
        (
            self.anchor.0.min(self.cursor.0),
            self.anchor.1.min(self.cursor.1),
            self.anchor.0.max(self.cursor.0),
            self.anchor.1.max(self.cursor.1),
        )
    }

    pub fn is_single(&self) -> bool {
        self.anchor == self.cursor
    }
}

/// An edit in progress.
pub struct Edit {
    pub text: String,
    pub row: u32,
    pub col: u32,
    /// The caret is in the formula bar rather than in the cell.
    pub in_bar: bool,
    /// Started by typing over the cell: arrow keys finish the edit.
    pub fresh: bool,
    /// Give the editor keyboard focus and put the caret at the end.
    pub focus_pending: bool,
    /// Caret position in characters, as of the last frame.
    pub caret: usize,
    /// Character range of a reference inserted by clicking a cell.
    pub point: Option<(usize, usize)>,
    pub point_anchor: Option<(u32, u32)>,
    /// Highlighted entry in the function suggestions.
    pub suggestion: usize,
    /// Move the caret here on the next frame.
    pub set_caret: Option<usize>,
}

/// What a drag on the grid is doing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Drag {
    None,
    Select,
    SelectCols,
    SelectRows,
    Fill,
    Point,
    ResizeCol {
        col: u32,
        start_x: f32,
        start_w: f32,
    },
    ResizeRow {
        row: u32,
        start_y: f32,
        start_h: f32,
    },
}

pub struct Copied {
    pub clip: Clip,
    pub text: String,
    pub cut: bool,
    pub sheet: usize,
    pub block: Block,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SelStats {
    pub count: usize,
    pub numbers: usize,
    pub sum: f64,
    pub min: f64,
    pub max: f64,
}

pub struct Find {
    pub query: String,
    pub focus: bool,
}

pub struct CalxApp {
    pub wb: Workbook,
    pub sheet: usize,
    pub sel: Selection,
    /// First scrollable row and column on screen.
    pub top: u32,
    pub left: u32,
    pub scroll_acc: egui::Vec2,
    pub edit: Option<Edit>,
    pub copied: Option<Copied>,
    pub palette: Palette,
    pub file_name: String,
    #[cfg(not(target_arch = "wasm32"))]
    pub path: Option<std::path::PathBuf>,
    pub dirty: bool,
    /// A message for the status line: text, whether it is an error, when it was set.
    pub message: Option<(String, bool, f64)>,
    pub drag: Drag,
    pub fill_target: Option<Block>,
    pub io_tx: Sender<IoEvent>,
    pub io_rx: Receiver<IoEvent>,
    pub show_functions: bool,
    pub function_query: String,
    pub show_shortcuts: bool,
    pub show_about: bool,
    pub find: Option<Find>,
    pub rename: Option<(usize, String, bool)>,
    pub stats: Option<((usize, Block, u64), SelStats)>,
    /// Bumped whenever cell values may have changed.
    pub generation: u64,
    pub recalc_note: String,
    pub applied_theme: bool,
    pub grid_has_focus: bool,
    pub want_grid_focus: bool,
    pub visible_rows: u32,
    pub visible_cols: u32,
    /// What the name box holds while it is being typed in.
    pub name_text: String,
    /// Where the focused editor is, so suggestions can appear under it.
    pub editor_rect: Option<egui::Rect>,
}

pub fn now_serial() -> f64 {
    let now = chrono::Local::now();
    let offset = now.offset().local_minus_utc() as f64;
    let seconds = now.timestamp() as f64 + f64::from(now.timestamp_subsec_millis()) / 1000.0;
    calx_core::date::unix_to_serial(seconds, offset)
}

impl CalxApp {
    pub fn new(dark: bool) -> CalxApp {
        let (io_tx, io_rx) = channel();
        let mut wb = crate::sample::workbook();
        wb.set_clock(Some(now_serial()));
        CalxApp {
            wb,
            sheet: 0,
            sel: Selection::at(4, 1),
            top: 0,
            left: 0,
            scroll_acc: egui::Vec2::ZERO,
            edit: None,
            copied: None,
            palette: Palette::of(if dark { Mode::Dark } else { Mode::Light }),
            file_name: "Sample".to_string(),
            #[cfg(not(target_arch = "wasm32"))]
            path: None,
            dirty: false,
            message: None,
            drag: Drag::None,
            fill_target: None,
            io_tx,
            io_rx,
            show_functions: false,
            function_query: String::new(),
            show_shortcuts: false,
            show_about: false,
            find: None,
            rename: None,
            stats: None,
            generation: 0,
            recalc_note: String::new(),
            applied_theme: false,
            grid_has_focus: false,
            want_grid_focus: true,
            visible_rows: 20,
            visible_cols: 8,
            name_text: String::new(),
            editor_rect: None,
        }
    }

    // ---- small helpers -------------------------------------------------

    pub fn say(&mut self, ctx: &egui::Context, text: impl Into<String>) {
        self.message = Some((text.into(), false, ctx.input(|i| i.time)));
    }

    pub fn complain(&mut self, ctx: &egui::Context, text: impl Into<String>) {
        self.message = Some((text.into(), true, ctx.input(|i| i.time)));
    }

    /// Recalculates after a change and notes what it cost.
    pub fn after_change(&mut self) {
        self.wb.set_clock(Some(now_serial()));
        self.wb.recalc();
        let s = self.wb.stats();
        self.recalc_note = match s.dirty {
            0 => String::new(),
            1 => "1 formula recalculated".to_string(),
            n => format!("{n} formulas recalculated"),
        };
        self.dirty = true;
        self.generation += 1;
    }

    /// Replaces the open workbook.
    pub fn set_workbook(&mut self, mut wb: Workbook, name: String) {
        wb.set_clock(Some(now_serial()));
        wb.recalc();
        self.wb = wb;
        self.sheet = 0;
        self.sel = Selection::at(0, 0);
        self.top = 0;
        self.left = 0;
        self.edit = None;
        self.copied = None;
        self.file_name = name;
        self.dirty = false;
        self.generation += 1;
        self.want_grid_focus = true;
    }

    pub fn new_workbook(&mut self) {
        self.set_workbook(Workbook::new(), "Untitled".to_string());
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.path = None;
        }
    }

    pub fn select(&mut self, row: u32, col: u32) {
        self.sel = Selection::at(row, col);
        self.reveal(row, col);
    }

    /// Scrolls just far enough to bring a cell into view.
    pub fn reveal(&mut self, row: u32, col: u32) {
        let sheet = self.wb.sheet(self.sheet);
        let (fr, fc) = (sheet.frozen_rows, sheet.frozen_cols);
        if row >= fr {
            let first = self.top.max(fr);
            let span = self.visible_rows.saturating_sub(1).max(1);
            if row < first {
                self.top = row;
            } else if row >= first + span {
                self.top = row + 1 - span;
            }
        }
        if col >= fc {
            let first = self.left.max(fc);
            let span = self.visible_cols.saturating_sub(1).max(1);
            if col < first {
                self.left = col;
            } else if col >= first + span {
                self.left = col + 1 - span;
            }
        }
    }

    /// The selection, cut down to cells that hold something (for whole-row
    /// and whole-column selections).
    pub fn practical_block(&self) -> Block {
        let (r1, c1, r2, c2) = self.sel.block();
        let (rows, cols) = self.wb.sheet(self.sheet).extent();
        (
            r1,
            c1,
            r2.min(rows.max(r1 + 1) - 1),
            c2.min(cols.max(c1 + 1) - 1),
        )
    }

    pub fn selection_stats(&mut self) -> SelStats {
        let key = (self.sheet, self.sel.block(), self.generation);
        if let Some((k, s)) = &self.stats {
            if *k == key {
                return *s;
            }
        }
        let (r1, c1, r2, c2) = self.practical_block();
        let mut s = SelStats {
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
            ..SelStats::default()
        };
        let sheet = self.wb.sheet(self.sheet);
        for r in r1..=r2 {
            for c in c1..=c2 {
                match sheet.value(r, c) {
                    Value::Empty => {}
                    Value::Number(n) => {
                        s.count += 1;
                        s.numbers += 1;
                        s.sum += n;
                        s.min = s.min.min(*n);
                        s.max = s.max.max(*n);
                    }
                    _ => s.count += 1,
                }
            }
        }
        self.stats = Some((key, s));
        s
    }

    pub fn style_here(&self) -> Style {
        self.wb
            .style(self.sheet, self.sel.anchor.0, self.sel.anchor.1)
            .clone()
    }

    /// Applies a change to the style of every selected cell.
    pub fn restyle(&mut self, f: &dyn Fn(&mut Style)) {
        let block = self.sel.block();
        self.wb.update_styles(self.sheet, block, f);
        self.dirty = true;
        self.generation += 1;
    }

    pub fn toggle_bold(&mut self) {
        let on = !self.style_here().bold;
        self.restyle(&move |s| s.bold = on);
    }

    pub fn toggle_italic(&mut self) {
        let on = !self.style_here().italic;
        self.restyle(&move |s| s.italic = on);
    }

    pub fn toggle_underline(&mut self) {
        let on = !self.style_here().underline;
        self.restyle(&move |s| s.underline = on);
    }

    pub fn set_format(&mut self, code: &str) {
        let code = code.to_string();
        self.restyle(&move |s| s.num_fmt = code.as_str().into());
    }

    pub fn set_borders(&mut self, kind: &str) {
        let (r1, c1, r2, c2) = self.practical_block();
        let line = Border {
            kind: BorderKind::Thin,
            color: None,
        };
        self.wb.begin_group();
        for r in r1..=r2 {
            for c in c1..=c2 {
                let mut s = self.wb.style(self.sheet, r, c).clone();
                match kind {
                    "none" => s.borders = Borders::default(),
                    "all" => s.borders = Borders::all(line),
                    "outline" => {
                        if r == r1 {
                            s.borders.top = line;
                        }
                        if r == r2 {
                            s.borders.bottom = line;
                        }
                        if c == c1 {
                            s.borders.left = line;
                        }
                        if c == c2 {
                            s.borders.right = line;
                        }
                    }
                    _ => {
                        if r == r2 {
                            s.borders.bottom = line;
                        }
                    }
                }
                self.wb.set_style(self.sheet, r, c, s);
            }
        }
        self.wb.end_group();
        self.dirty = true;
        self.generation += 1;
    }

    pub fn clear_contents(&mut self) {
        let block = self.sel.block();
        self.wb.clear(self.sheet, block, true, false);
        self.after_change();
    }

    pub fn undo(&mut self, ctx: &egui::Context) {
        self.edit = None;
        if self.wb.undo() {
            self.after_change();
            self.sheet = self.sheet.min(self.wb.sheet_count() - 1);
        } else {
            self.say(ctx, "Nothing to undo");
        }
    }

    pub fn redo(&mut self, ctx: &egui::Context) {
        self.edit = None;
        if self.wb.redo() {
            self.after_change();
            self.sheet = self.sheet.min(self.wb.sheet_count() - 1);
        } else {
            self.say(ctx, "Nothing to redo");
        }
    }

    pub fn copy(&mut self, ctx: &egui::Context, cut: bool) {
        let block = self.practical_block();
        let clip = self.wb.copy(self.sheet, block);
        let text = self.wb.to_tsv(self.sheet, block);
        ctx.copy_text(text.clone());
        self.copied = Some(Copied {
            clip,
            text,
            cut,
            sheet: self.sheet,
            block,
        });
    }

    /// Pastes clipboard text. If it is what Calx itself last copied, the
    /// cells are pasted with their formulas and formatting.
    pub fn paste(&mut self, text: &str, what: Paste) {
        let target = self.sel.block();
        let own = self
            .copied
            .as_ref()
            .is_some_and(|c| c.text.trim_end() == text.trim_end());
        let written = if own {
            let copied = self.copied.take().expect("checked above");
            self.wb.begin_group();
            if copied.cut {
                self.wb.clear(copied.sheet, copied.block, true, true);
            }
            let written = self
                .wb
                .paste(self.sheet, target, &copied.clip, what, !copied.cut);
            self.wb.end_group();
            if !copied.cut {
                self.copied = Some(copied);
            }
            written
        } else {
            self.wb.paste_text(self.sheet, target.0, target.1, text)
        };
        self.sel = Selection {
            anchor: (written.0, written.1),
            cursor: (written.2, written.3),
        };
        self.after_change();
    }

    pub fn insert_rows(&mut self, ctx: &egui::Context, below: bool) {
        let (r1, _, r2, _) = self.practical_block();
        let count = r2 - r1 + 1;
        let at = if below { r2 + 1 } else { r1 };
        match self.wb.insert_rows(self.sheet, at, count) {
            Ok(()) => self.after_change(),
            Err(e) => self.complain(ctx, e),
        }
    }

    pub fn insert_cols(&mut self, ctx: &egui::Context, right: bool) {
        let (_, c1, _, c2) = self.practical_block();
        let count = c2 - c1 + 1;
        let at = if right { c2 + 1 } else { c1 };
        match self.wb.insert_cols(self.sheet, at, count) {
            Ok(()) => self.after_change(),
            Err(e) => self.complain(ctx, e),
        }
    }

    pub fn delete_rows(&mut self, ctx: &egui::Context) {
        let (r1, _, r2, _) = self.practical_block();
        match self.wb.delete_rows(self.sheet, r1, r2 - r1 + 1) {
            Ok(()) => self.after_change(),
            Err(e) => self.complain(ctx, e),
        }
    }

    pub fn delete_cols(&mut self, ctx: &egui::Context) {
        let (_, c1, _, c2) = self.practical_block();
        match self.wb.delete_cols(self.sheet, c1, c2 - c1 + 1) {
            Ok(()) => self.after_change(),
            Err(e) => self.complain(ctx, e),
        }
    }

    /// The block a sort or fill should work on: the selection, or the run
    /// of filled cells around the active cell when only one is selected.
    pub fn data_block(&self) -> Block {
        if !self.sel.is_single() {
            return self.practical_block();
        }
        let sheet = self.wb.sheet(self.sheet);
        let (row, col) = self.sel.anchor;
        let filled = |r: u32, c: u32| !sheet.value(r, c).is_empty();
        let row_filled = |r: u32, c1: u32, c2: u32| (c1..=c2).any(|c| filled(r, c));
        let (mut c1, mut c2) = (col, col);
        while c1 > 0 && filled(row, c1 - 1) {
            c1 -= 1;
        }
        while filled(row, c2 + 1) {
            c2 += 1;
        }
        let (mut r1, mut r2) = (row, row);
        while r1 > 0 && row_filled(r1 - 1, c1, c2) {
            r1 -= 1;
        }
        while row_filled(r2 + 1, c1, c2) {
            r2 += 1;
        }
        (r1, c1, r2, c2)
    }

    pub fn sort(&mut self, ascending: bool) {
        let block = self.data_block();
        let key = self.sel.anchor.1.clamp(block.1, block.3);
        // Leave a header row in place when the first row is text above numbers.
        let sheet = self.wb.sheet(self.sheet);
        let header = block.2 > block.0
            && sheet.value(block.0, key).is_text()
            && (block.0 + 1..=block.2).any(|r| sheet.value(r, key).is_number());
        let block = if header {
            (block.0 + 1, block.1, block.2, block.3)
        } else {
            block
        };
        self.wb.sort_rows(self.sheet, block, key, ascending);
        self.after_change();
    }

    pub fn fill_down(&mut self) {
        let (r1, c1, r2, c2) = self.practical_block();
        if r2 > r1 {
            self.wb.fill(self.sheet, (r1, c1, r1, c2), (r1, c1, r2, c2));
            self.after_change();
        }
    }

    pub fn fill_right(&mut self) {
        let (r1, c1, r2, c2) = self.practical_block();
        if c2 > c1 {
            self.wb.fill(self.sheet, (r1, c1, r2, c1), (r1, c1, r2, c2));
            self.after_change();
        }
    }

    /// Puts a SUM under (or beside) the numbers next to the active cell.
    pub fn autosum(&mut self, ctx: &egui::Context) {
        let (row, col) = self.sel.anchor;
        let sheet = self.wb.sheet(self.sheet);
        let mut top = row;
        while top > 0 && sheet.value(top - 1, col).is_number() {
            top -= 1;
        }
        let formula = if top < row {
            format!("=SUM({})", area_name(top, col, row - 1, col))
        } else {
            let mut first = col;
            while first > 0 && sheet.value(row, first - 1).is_number() {
                first -= 1;
            }
            if first == col {
                self.say(ctx, "No numbers above or to the left to add up");
                return;
            }
            format!("=SUM({})", area_name(row, first, row, col - 1))
        };
        if self.wb.set_input(self.sheet, row, col, &formula).is_ok() {
            self.after_change();
        }
    }

    pub fn toggle_freeze(&mut self) {
        let (row, col) = self.sel.anchor;
        let sheet = self.wb.sheet_mut(self.sheet);
        if sheet.frozen_rows > 0 || sheet.frozen_cols > 0 {
            sheet.frozen_rows = 0;
            sheet.frozen_cols = 0;
        } else {
            sheet.frozen_rows = row;
            sheet.frozen_cols = col;
        }
        self.top = 0;
        self.left = 0;
        self.dirty = true;
    }

    pub fn toggle_merge(&mut self) {
        let block = self.practical_block();
        let sheet = self.wb.sheet_mut(self.sheet);
        let before = sheet.merges.len();
        sheet
            .merges
            .retain(|m| !(m.0 <= block.2 && block.0 <= m.2 && m.1 <= block.3 && block.1 <= m.3));
        if sheet.merges.len() == before && (block.0 != block.2 || block.1 != block.3) {
            sheet.merges.push(block);
        }
        self.dirty = true;
        self.generation += 1;
    }

    pub fn autofit_column(&mut self, ctx: &egui::Context, col: u32) {
        let sheet = self.wb.sheet(self.sheet);
        let (rows, _) = sheet.extent();
        let mut widest: f32 = 40.0;
        for r in 0..rows.min(2000) {
            let text = self.wb.display_text(self.sheet, r, col);
            if text.is_empty() {
                continue;
            }
            let size = self
                .wb
                .style(self.sheet, r, col)
                .font_size
                .map(|s| s as f32 / 10.0 * 1.2)
                .unwrap_or(13.0);
            let galley = ctx.fonts_mut(|f| {
                f.layout_no_wrap(text, egui::FontId::proportional(size), Color32::WHITE)
            });
            widest = widest.max(galley.size().x + 14.0);
        }
        self.wb
            .set_col_width(self.sheet, col, Some(widest.min(480.0)));
        self.dirty = true;
    }

    // ---- the frame -----------------------------------------------------

    pub fn frame(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if !self.applied_theme {
            self.palette.apply(&ctx);
            self.applied_theme = true;
        }
        self.poll_files(&ctx);
        self.global_keys(&ctx);

        let chrome = egui::Frame::NONE
            .fill(self.palette.chrome)
            .inner_margin(egui::Margin::symmetric(8, 4));
        egui::Panel::top("menu")
            .frame(chrome)
            .show_separator_line(false)
            .show(ui, |ui| self.menu_bar(ui));
        egui::Panel::top("tools")
            .frame(chrome)
            .show_separator_line(false)
            .show(ui, |ui| self.toolbar(ui));
        let bar = egui::Frame::NONE
            .fill(self.palette.chrome)
            .inner_margin(egui::Margin {
                left: 8,
                right: 8,
                top: 2,
                bottom: 6,
            });
        egui::Panel::top("formula")
            .frame(bar)
            .show(ui, |ui| self.formula_bar(ui));
        let foot = egui::Frame::NONE
            .fill(self.palette.chrome)
            .inner_margin(egui::Margin::symmetric(8, 3));
        egui::Panel::bottom("tabs")
            .frame(foot)
            .show(ui, |ui| self.footer(ui));
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(self.palette.sheet))
            .show(ui, |ui| self.grid(ui));

        self.suggestion_popup(&ctx);
        self.windows(&ctx);
        let title = format!(
            "{}{} · Calx",
            self.file_name,
            if self.dirty { " (edited)" } else { "" }
        );
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
    }

    /// Shortcuts that work wherever the keyboard focus is.
    fn global_keys(&mut self, ctx: &egui::Context) {
        let cmd = Modifiers::COMMAND;
        let pressed = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        if pressed(cmd, Key::S) {
            self.save(ctx, false);
        }
        if pressed(cmd | Modifiers::SHIFT, Key::S) {
            self.save(ctx, true);
        }
        if pressed(cmd, Key::O) {
            self.open(ctx);
        }
        if pressed(cmd, Key::F) {
            self.find = Some(Find {
                query: String::new(),
                focus: true,
            });
        }
        if self.edit.is_none()
            && self.find.is_none()
            && self.rename.is_none()
            && !self.show_functions
        {
            if pressed(cmd | Modifiers::SHIFT, Key::Z) || pressed(cmd, Key::Y) {
                self.redo(ctx);
            }
            if pressed(cmd, Key::Z) {
                self.undo(ctx);
            }
        }
    }

    // ---- menus ---------------------------------------------------------

    fn menu_bar(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        egui::MenuBar::new().ui(ui, |ui| {
            ui.label(RichText::new("Calx").strong().color(self.palette.accent));
            ui.add_space(6.0);
            ui.menu_button("File", |ui| {
                if ui.button("New").clicked() {
                    self.new_workbook();
                    ui.close();
                }
                if item(ui, "Open…", "Ctrl+O") {
                    self.open(&ctx);
                    ui.close();
                }
                if item(ui, "Save", "Ctrl+S") {
                    self.save(&ctx, false);
                    ui.close();
                }
                if item(ui, "Save as…", "Ctrl+Shift+S") {
                    self.save(&ctx, true);
                    ui.close();
                }
                ui.separator();
                if ui.button("Export this sheet as CSV…").clicked() {
                    self.export_csv(&ctx);
                    ui.close();
                }
                ui.separator();
                if ui.button("Open the sample workbook").clicked() {
                    self.set_workbook(crate::sample::workbook(), "Sample".to_string());
                    ui.close();
                }
            });
            ui.menu_button("Edit", |ui| {
                if item(ui, "Undo", "Ctrl+Z") {
                    self.undo(&ctx);
                    ui.close();
                }
                if item(ui, "Redo", "Ctrl+Y") {
                    self.redo(&ctx);
                    ui.close();
                }
                ui.separator();
                if item(ui, "Cut", "Ctrl+X") {
                    self.copy(&ctx, true);
                    ui.close();
                }
                if item(ui, "Copy", "Ctrl+C") {
                    self.copy(&ctx, false);
                    ui.close();
                }
                if ui.button("Paste what Calx copied").clicked() {
                    if let Some(text) = self.copied.as_ref().map(|c| c.text.clone()) {
                        self.paste(&text, Paste::All);
                    }
                    ui.close();
                }
                if ui.button("Paste values only").clicked() {
                    if let Some(text) = self.copied.as_ref().map(|c| c.text.clone()) {
                        self.paste(&text, Paste::Values);
                    }
                    ui.close();
                }
                if ui.button("Paste formatting only").clicked() {
                    if let Some(text) = self.copied.as_ref().map(|c| c.text.clone()) {
                        self.paste(&text, Paste::Formats);
                    }
                    ui.close();
                }
                ui.separator();
                if item(ui, "Clear contents", "Delete") {
                    self.clear_contents();
                    ui.close();
                }
                if ui.button("Clear formatting").clicked() {
                    let block = self.sel.block();
                    self.wb.clear(self.sheet, block, false, true);
                    self.dirty = true;
                    ui.close();
                }
                ui.separator();
                if item(ui, "Find…", "Ctrl+F") {
                    self.find = Some(Find {
                        query: String::new(),
                        focus: true,
                    });
                    ui.close();
                }
            });
            ui.menu_button("Insert", |ui| {
                if ui.button("Row above").clicked() {
                    self.insert_rows(&ctx, false);
                    ui.close();
                }
                if ui.button("Row below").clicked() {
                    self.insert_rows(&ctx, true);
                    ui.close();
                }
                if ui.button("Column left").clicked() {
                    self.insert_cols(&ctx, false);
                    ui.close();
                }
                if ui.button("Column right").clicked() {
                    self.insert_cols(&ctx, true);
                    ui.close();
                }
                ui.separator();
                if ui.button("Delete rows").clicked() {
                    self.delete_rows(&ctx);
                    ui.close();
                }
                if ui.button("Delete columns").clicked() {
                    self.delete_cols(&ctx);
                    ui.close();
                }
                ui.separator();
                if ui.button("Sheet").clicked() {
                    self.add_sheet(&ctx);
                    ui.close();
                }
                if ui.button("Function…").clicked() {
                    self.show_functions = true;
                    ui.close();
                }
            });
            ui.menu_button("Format", |ui| {
                if item(ui, "Bold", "Ctrl+B") {
                    self.toggle_bold();
                    ui.close();
                }
                if item(ui, "Italic", "Ctrl+I") {
                    self.toggle_italic();
                    ui.close();
                }
                if item(ui, "Underline", "Ctrl+U") {
                    self.toggle_underline();
                    ui.close();
                }
                if ui.button("Strikethrough").clicked() {
                    let on = !self.style_here().strike;
                    self.restyle(&move |s| s.strike = on);
                    ui.close();
                }
                if ui.button("Wrap text").clicked() {
                    let on = !self.style_here().wrap;
                    self.restyle(&move |s| s.wrap = on);
                    ui.close();
                }
                ui.separator();
                ui.menu_button("Number format", |ui| {
                    for (label, code) in FORMATS {
                        if ui.button(*label).clicked() {
                            self.set_format(code);
                            ui.close();
                        }
                    }
                });
                ui.menu_button("Text size", |ui| {
                    for size in [9u16, 10, 11, 12, 14, 16, 20, 24] {
                        if ui.button(format!("{size} pt")).clicked() {
                            self.restyle(&move |s| {
                                s.font_size = if size == 11 { None } else { Some(size * 10) }
                            });
                            ui.close();
                        }
                    }
                });
                ui.menu_button("Borders", |ui| {
                    for (label, kind) in [
                        ("All", "all"),
                        ("Outline", "outline"),
                        ("Bottom", "bottom"),
                        ("None", "none"),
                    ] {
                        if ui.button(label).clicked() {
                            self.set_borders(kind);
                            ui.close();
                        }
                    }
                });
                ui.separator();
                if ui.button("Merge or unmerge cells").clicked() {
                    self.toggle_merge();
                    ui.close();
                }
                if ui.button("Fit column to contents").clicked() {
                    let (_, c1, _, c2) = self.practical_block();
                    for c in c1..=c2.min(c1 + 200) {
                        self.autofit_column(&ctx, c);
                    }
                    ui.close();
                }
            });
            ui.menu_button("Data", |ui| {
                if ui.button("Sort ascending").clicked() {
                    self.sort(true);
                    ui.close();
                }
                if ui.button("Sort descending").clicked() {
                    self.sort(false);
                    ui.close();
                }
                ui.separator();
                if item(ui, "Fill down", "Ctrl+D") {
                    self.fill_down();
                    ui.close();
                }
                if item(ui, "Fill right", "Ctrl+R") {
                    self.fill_right();
                    ui.close();
                }
                if item(ui, "Sum", "Alt+=") {
                    self.autosum(&ctx);
                    ui.close();
                }
                ui.separator();
                if item(ui, "Recalculate everything", "F9") {
                    self.wb.set_clock(Some(now_serial()));
                    self.wb.recalc_all();
                    self.generation += 1;
                    let n = self.wb.stats().dirty;
                    self.say(&ctx, format!("{n} formulas recalculated"));
                    ui.close();
                }
            });
            ui.menu_button("View", |ui| {
                let dark = self.palette.mode == Mode::Dark;
                if ui
                    .button(if dark { "Light theme" } else { "Dark theme" })
                    .clicked()
                {
                    self.palette = Palette::of(if dark { Mode::Light } else { Mode::Dark });
                    self.palette.apply(&ctx);
                    ui.close();
                }
                let lines = self.wb.sheet(self.sheet).show_gridlines;
                if ui
                    .button(if lines {
                        "Hide gridlines"
                    } else {
                        "Show gridlines"
                    })
                    .clicked()
                {
                    self.wb.sheet_mut(self.sheet).show_gridlines = !lines;
                    ui.close();
                }
                let sheet = self.wb.sheet(self.sheet);
                let frozen = sheet.frozen_rows > 0 || sheet.frozen_cols > 0;
                if ui
                    .button(if frozen {
                        "Unfreeze panes"
                    } else {
                        "Freeze above and left of here"
                    })
                    .clicked()
                {
                    self.toggle_freeze();
                    ui.close();
                }
                ui.separator();
                if item(ui, "Zoom in", "Ctrl +") {
                    ctx.set_zoom_factor((ctx.zoom_factor() + 0.1).min(3.0));
                    ui.close();
                }
                if item(ui, "Zoom out", "Ctrl -") {
                    ctx.set_zoom_factor((ctx.zoom_factor() - 0.1).max(0.5));
                    ui.close();
                }
                if item(ui, "Actual size", "Ctrl+0") {
                    ctx.set_zoom_factor(1.0);
                    ui.close();
                }
            });
            ui.menu_button("Help", |ui| {
                if ui.button("Functions").clicked() {
                    self.show_functions = true;
                    ui.close();
                }
                if ui.button("Keyboard shortcuts").clicked() {
                    self.show_shortcuts = true;
                    ui.close();
                }
                if ui.button("About Calx").clicked() {
                    self.show_about = true;
                    ui.close();
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let name = format!(
                    "{}{}",
                    self.file_name,
                    if self.dirty { " · edited" } else { "" }
                );
                ui.label(RichText::new(name).color(self.palette.muted));
            });
        });
    }

    // ---- toolbar -------------------------------------------------------

    fn toolbar(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let style = self.style_here();
        let p = self.palette;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            if ui
                .add_enabled(self.wb.can_undo(), egui::Button::new("Undo"))
                .clicked()
            {
                self.undo(&ctx);
            }
            if ui
                .add_enabled(self.wb.can_redo(), egui::Button::new("Redo"))
                .clicked()
            {
                self.redo(&ctx);
            }
            divider(ui, p);
            if toggle(ui, RichText::new("B").strong(), style.bold, "Bold (Ctrl+B)") {
                self.toggle_bold();
            }
            if toggle(
                ui,
                RichText::new("I").italics(),
                style.italic,
                "Italic (Ctrl+I)",
            ) {
                self.toggle_italic();
            }
            if toggle(
                ui,
                RichText::new("U").underline(),
                style.underline,
                "Underline (Ctrl+U)",
            ) {
                self.toggle_underline();
            }
            divider(ui, p);
            for (label, align, hint) in [
                ("Left", HAlign::Left, "Align left"),
                ("Center", HAlign::Center, "Align center"),
                ("Right", HAlign::Right, "Align right"),
            ] {
                if toggle(ui, RichText::new(label), style.h_align == align, hint) {
                    let target = if style.h_align == align {
                        HAlign::General
                    } else {
                        align
                    };
                    self.restyle(&move |s| s.h_align = target);
                }
            }
            divider(ui, p);
            let current = FORMATS
                .iter()
                .find(|(_, code)| code.eq_ignore_ascii_case(&style.num_fmt))
                .map(|(label, _)| *label)
                .unwrap_or("Custom");
            egui::ComboBox::from_id_salt("number-format")
                .selected_text(current)
                .width(96.0)
                .show_ui(ui, |ui| {
                    for (label, code) in FORMATS {
                        if ui.selectable_label(current == *label, *label).clicked() {
                            self.set_format(code);
                        }
                    }
                });
            if ui
                .button(".0")
                .on_hover_text("One decimal place fewer")
                .clicked()
            {
                let code = calx_core::numfmt::adjust_decimals(&style.num_fmt, -1);
                self.set_format(&code);
            }
            if ui
                .button(".00")
                .on_hover_text("One decimal place more")
                .clicked()
            {
                let code = calx_core::numfmt::adjust_decimals(&style.num_fmt, 1);
                self.set_format(&code);
            }
            divider(ui, p);
            self.colour_menu(ui, "Text", true, style.color);
            self.colour_menu(ui, "Fill", false, style.fill);
            ui.menu_button("Borders", |ui| {
                for (label, kind) in [
                    ("All", "all"),
                    ("Outline", "outline"),
                    ("Bottom", "bottom"),
                    ("None", "none"),
                ] {
                    if ui.button(label).clicked() {
                        self.set_borders(kind);
                        ui.close();
                    }
                }
            });
            divider(ui, p);
            if ui
                .button("Sum")
                .on_hover_text("Add up the numbers above or to the left (Alt+=)")
                .clicked()
            {
                self.autosum(&ctx);
            }
            if ui
                .button("Sort")
                .on_hover_text("Sort the rows around the active cell, smallest first")
                .clicked()
            {
                self.sort(true);
            }
        });
    }

    fn colour_menu(&mut self, ui: &mut Ui, label: &str, text: bool, current: Option<Rgb>) {
        let p = self.palette;
        let shown = current.map(|c| Color32::from_rgb(c.0, c.1, c.2));
        let response = ui.menu_button(label, |ui| {
            ui.spacing_mut().item_spacing = egui::vec2(4.0, 4.0);
            egui::Grid::new(("swatches", text)).show(ui, |ui| {
                for (i, (name, rgb)) in SWATCHES.iter().enumerate() {
                    let (rect, r) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), Sense::click());
                    let color = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                    ui.painter().rect_filled(rect, 4, color);
                    let outline = if r.hovered() { p.accent } else { p.divider };
                    ui.painter().rect_stroke(
                        rect,
                        4,
                        Stroke::new(1.0, outline),
                        egui::StrokeKind::Inside,
                    );
                    if r.on_hover_text(*name).clicked() {
                        let value = Some(Rgb(rgb[0], rgb[1], rgb[2]));
                        if text {
                            self.restyle(&move |s| s.color = value);
                        } else {
                            self.restyle(&move |s| s.fill = value);
                        }
                        ui.close();
                    }
                    if i % 5 == 4 {
                        ui.end_row();
                    }
                }
            });
            ui.separator();
            if ui
                .button(if text { "Default colour" } else { "No fill" })
                .clicked()
            {
                if text {
                    self.restyle(&|s| s.color = None);
                } else {
                    self.restyle(&|s| s.fill = None);
                }
                ui.close();
            }
        });
        // A thin line under the button shows the colour in use.
        if let Some(color) = shown {
            let r = response.response.rect;
            ui.painter().line_segment(
                [
                    egui::pos2(r.left() + 6.0, r.bottom() - 2.0),
                    egui::pos2(r.right() - 6.0, r.bottom() - 2.0),
                ],
                Stroke::new(2.0, color),
            );
        }
    }

    // ---- sheet tabs and status ------------------------------------------

    pub fn add_sheet(&mut self, ctx: &egui::Context) {
        let name = self.wb.unique_sheet_name();
        match self.wb.add_sheet(&name) {
            Ok(i) => {
                self.sheet = i;
                self.sel = Selection::at(0, 0);
                self.top = 0;
                self.left = 0;
                self.after_change();
            }
            Err(e) => self.complain(ctx, e),
        }
    }

    fn footer(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let p = self.palette;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().button_padding = egui::vec2(9.0, 3.0);
            let mut switch_to = None;
            let mut remove = None;
            let mut start_rename = None;
            let count = self.wb.sheet_count();
            for i in 0..count {
                let name = self.wb.sheet(i).name().to_string();
                let active = i == self.sheet;
                let text = if active {
                    RichText::new(&name).strong().color(p.accent)
                } else {
                    RichText::new(&name).color(p.header_text)
                };
                let r = ui.add(egui::Button::new(text).frame(false));
                if active {
                    let rect = r.rect;
                    ui.painter().line_segment(
                        [
                            egui::pos2(rect.left() + 4.0, rect.bottom()),
                            egui::pos2(rect.right() - 4.0, rect.bottom()),
                        ],
                        Stroke::new(2.0, p.accent),
                    );
                }
                if r.clicked() {
                    switch_to = Some(i);
                }
                if r.double_clicked() {
                    start_rename = Some((i, name.clone()));
                }
                r.context_menu(|ui| {
                    if ui.button("Rename…").clicked() {
                        start_rename = Some((i, name.clone()));
                        ui.close();
                    }
                    if ui
                        .add_enabled(count > 1, egui::Button::new("Delete"))
                        .clicked()
                    {
                        remove = Some(i);
                        ui.close();
                    }
                    if ui
                        .add_enabled(i > 0, egui::Button::new("Move left"))
                        .clicked()
                    {
                        self.wb.move_sheet(i, i - 1);
                        switch_to = Some(i - 1);
                        ui.close();
                    }
                    if ui
                        .add_enabled(i + 1 < count, egui::Button::new("Move right"))
                        .clicked()
                    {
                        self.wb.move_sheet(i, i + 1);
                        switch_to = Some(i + 1);
                        ui.close();
                    }
                });
            }
            if ui
                .add(egui::Button::new(RichText::new("+ Sheet").color(p.muted)).frame(false))
                .clicked()
            {
                self.add_sheet(&ctx);
            }
            if let Some(i) = switch_to {
                if i != self.sheet {
                    self.edit = None;
                    self.sheet = i;
                    self.sel = Selection::at(0, 0);
                    self.top = 0;
                    self.left = 0;
                    self.want_grid_focus = true;
                }
            }
            if let Some((i, name)) = start_rename {
                self.rename = Some((i, name, true));
            }
            if let Some(i) = remove {
                match self.wb.remove_sheet(i) {
                    Ok(()) => {
                        self.sheet = self.sheet.min(self.wb.sheet_count() - 1);
                        self.after_change();
                    }
                    Err(e) => self.complain(&ctx, e),
                }
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                let stats = self.selection_stats();
                let now = ctx.input(|i| i.time);
                if let Some((text, is_error, at)) = &self.message {
                    if now - at < 6.0 {
                        ui.label(RichText::new(text).color(if *is_error {
                            p.error
                        } else {
                            p.muted
                        }));
                        ctx.request_repaint_after(std::time::Duration::from_millis(500));
                        return;
                    }
                }
                if stats.numbers > 1 {
                    let show = |n: f64| {
                        let code = if n.fract() == 0.0 {
                            "#,##0"
                        } else {
                            "#,##0.00"
                        };
                        calx_core::numfmt::format_number(n, code).text
                    };
                    ui.label(RichText::new(format!("Count {}", stats.count)).color(p.muted));
                    ui.label(
                        RichText::new(format!(
                            "Average {}",
                            show(stats.sum / stats.numbers as f64)
                        ))
                        .color(p.muted),
                    );
                    ui.label(RichText::new(format!("Sum {}", show(stats.sum))).color(p.text));
                } else if stats.count > 1 {
                    ui.label(RichText::new(format!("Count {}", stats.count)).color(p.muted));
                } else if !self.recalc_note.is_empty() {
                    ui.label(RichText::new(&self.recalc_note).color(p.muted));
                }
            });
        });
    }

    // ---- windows -------------------------------------------------------

    fn windows(&mut self, ctx: &egui::Context) {
        let p = self.palette;
        if self.show_functions {
            let mut open = true;
            let mut insert: Option<&'static str> = None;
            egui::Window::new("Functions")
                .open(&mut open)
                .default_width(520.0)
                .default_height(460.0)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Search");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.function_query)
                                .desired_width(220.0),
                        );
                        ui.label(
                            RichText::new(format!("{} functions", functions::count()))
                                .color(p.muted),
                        );
                    });
                    ui.separator();
                    let query = self.function_query.to_lowercase();
                    let all = functions::all();
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for cat in Category::ALL {
                                let group: Vec<_> = all
                                    .iter()
                                    .filter(|f| f.category == cat)
                                    .filter(|f| {
                                        query.is_empty()
                                            || f.name.to_lowercase().contains(&query)
                                            || f.summary.to_lowercase().contains(&query)
                                    })
                                    .collect();
                                if group.is_empty() {
                                    continue;
                                }
                                ui.add_space(4.0);
                                ui.label(RichText::new(cat.label()).strong().color(p.accent));
                                for f in group {
                                    ui.horizontal_wrapped(|ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    RichText::new(f.name).monospace(),
                                                )
                                                .frame(false),
                                            )
                                            .on_hover_text(f.signature)
                                            .clicked()
                                        {
                                            insert = Some(f.name);
                                        }
                                        ui.label(RichText::new(f.summary).color(p.muted));
                                    });
                                }
                            }
                        });
                });
            if let Some(name) = insert {
                let (row, col) = self.sel.anchor;
                let text = format!("={name}(");
                let caret = text.chars().count();
                self.edit = Some(Edit {
                    text,
                    row,
                    col,
                    in_bar: false,
                    fresh: false,
                    focus_pending: true,
                    caret,
                    point: None,
                    point_anchor: None,
                    suggestion: 0,
                    set_caret: Some(caret),
                });
                open = false;
            }
            self.show_functions = open;
        }
        if self.show_shortcuts {
            egui::Window::new("Keyboard shortcuts")
                .open(&mut self.show_shortcuts)
                .resizable(false)
                .show(ctx, |ui| {
                    egui::Grid::new("shortcuts")
                        .num_columns(2)
                        .spacing([24.0, 4.0])
                        .show(ui, |ui| {
                            for (keys, what) in SHORTCUTS {
                                ui.label(RichText::new(*keys).monospace());
                                ui.label(*what);
                                ui.end_row();
                            }
                        });
                });
        }
        if self.show_about {
            egui::Window::new("About Calx").open(&mut self.show_about).resizable(false).collapsible(false).show(ctx, |ui| {
                ui.label(RichText::new("Calx").size(22.0).strong().color(p.accent));
                ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                ui.add_space(6.0);
                ui.label("A spreadsheet written in Rust.");
                ui.label(format!("{} functions, spilled arrays, .xlsx and .csv files.", functions::count()));
                ui.add_space(6.0);
                ui.label(RichText::new("Calx is Latin for the pebble people once counted with,\nand an old chemists' word for a metal's oxide.").color(p.muted));
                ui.add_space(6.0);
                ui.hyperlink_to("Source code and documentation", env!("CARGO_PKG_REPOSITORY"));
                ui.label(RichText::new("MIT or Apache-2.0 licence").color(p.muted));
            });
        }
        if let Some((index, mut name, focus)) = self.rename.take() {
            let mut keep = true;
            let mut apply = false;
            egui::Window::new("Rename sheet")
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    let r = ui.add(egui::TextEdit::singleline(&mut name).desired_width(200.0));
                    if focus {
                        r.request_focus();
                    }
                    if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        apply = true;
                    }
                    ui.horizontal(|ui| {
                        if ui.button("Rename").clicked() {
                            apply = true;
                        }
                        if ui.button("Cancel").clicked() {
                            keep = false;
                        }
                    });
                });
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                keep = false;
            }
            if apply {
                match self.wb.rename_sheet(index, name.trim()) {
                    Ok(()) => {
                        self.after_change();
                        keep = false;
                    }
                    Err(e) => self.complain(ctx, e),
                }
            }
            if keep {
                self.rename = Some((index, name, false));
            } else {
                self.want_grid_focus = true;
            }
        }
        if let Some(mut find) = self.find.take() {
            let mut keep = true;
            let mut go = false;
            egui::Window::new("Find")
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut find.query)
                                .desired_width(220.0)
                                .hint_text("Text or number"),
                        );
                        if find.focus {
                            r.request_focus();
                            find.focus = false;
                        }
                        if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                            go = true;
                            find.focus = true;
                        }
                        if ui.button("Next").clicked() {
                            go = true;
                        }
                        if ui.button("Close").clicked() {
                            keep = false;
                        }
                    });
                });
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                keep = false;
            }
            if go && !find.query.is_empty() {
                self.find_next(ctx, &find.query);
            }
            if keep {
                self.find = Some(find);
            } else {
                self.want_grid_focus = true;
            }
        }
    }

    /// Selects the next cell after the active one whose text or formula contains `query`.
    fn find_next(&mut self, ctx: &egui::Context, query: &str) {
        let q = query.to_lowercase();
        let sheet = self.wb.sheet(self.sheet);
        let (rows, cols) = sheet.extent();
        if rows == 0 || cols == 0 {
            self.say(ctx, "Nothing found");
            return;
        }
        let total = rows as u64 * cols as u64;
        let start = self.sel.anchor.0.min(rows - 1) as u64 * cols as u64
            + self.sel.anchor.1.min(cols - 1) as u64;
        for step in 1..=total {
            let k = (start + step) % total;
            let (r, c) = ((k / cols as u64) as u32, (k % cols as u64) as u32);
            if sheet.cell(r, c).is_none() {
                continue;
            }
            let shown = self.wb.display_text(self.sheet, r, c).to_lowercase();
            let typed = self.wb.input_text(self.sheet, r, c).to_lowercase();
            if shown.contains(&q) || typed.contains(&q) {
                self.select(r, c);
                self.message = None;
                return;
            }
        }
        self.say(ctx, format!("\"{query}\" was not found on this sheet"));
    }

    /// What the name box shows: the active cell, or the selected range.
    pub fn selection_name(&self) -> String {
        let (r1, c1, r2, c2) = self.sel.block();
        if self.sel.is_single() {
            cell_name(r1, c1)
        } else if r1 == 0 && r2 >= calx_core::MAX_ROWS - 1 {
            format!("{}:{}", calx_core::col_name(c1), calx_core::col_name(c2))
        } else if c1 == 0 && c2 >= calx_core::MAX_COLS - 1 {
            format!("{}:{}", r1 + 1, r2 + 1)
        } else {
            area_name(r1, c1, r2, c2)
        }
    }
}

/// A menu entry with its shortcut shown to the right.
fn item(ui: &mut Ui, label: &str, shortcut: &str) -> bool {
    ui.add(egui::Button::new(label).shortcut_text(shortcut))
        .clicked()
}

fn toggle(ui: &mut Ui, text: RichText, on: bool, hint: &str) -> bool {
    ui.add(
        egui::Button::new(text)
            .selected(on)
            .min_size(egui::vec2(26.0, 0.0)),
    )
    .on_hover_text(hint)
    .clicked()
}

fn divider(ui: &mut Ui, p: Palette) {
    ui.add_space(3.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(1.0, 16.0), Sense::hover());
    ui.painter().rect_filled(rect, 0, p.divider);
    ui.add_space(3.0);
}

/// The number formats offered in the toolbar and the Format menu.
pub const FORMATS: &[(&str, &str)] = &[
    ("General", "General"),
    ("Number", "#,##0.00"),
    ("Whole number", "#,##0"),
    ("Currency", "$#,##0.00"),
    ("Percent", "0.0%"),
    ("Scientific", "0.00E+00"),
    ("Date", "yyyy-mm-dd"),
    ("Long date", "d mmmm yyyy"),
    ("Time", "hh:mm"),
    ("Date and time", "yyyy-mm-dd hh:mm"),
    ("Text", "@"),
];

const SHORTCUTS: &[(&str, &str)] = &[
    ("Enter / Tab", "Finish an entry and move down / right"),
    ("F2", "Edit the active cell"),
    ("Escape", "Cancel an entry"),
    ("Delete", "Clear the selected cells"),
    ("Arrows", "Move; with Shift, extend the selection"),
    ("Ctrl + Arrows", "Jump to the edge of a block of data"),
    ("Ctrl + A", "Select everything"),
    ("Ctrl + C / X / V", "Copy / cut / paste"),
    ("Ctrl + Z / Y", "Undo / redo"),
    ("Ctrl + B / I / U", "Bold / italic / underline"),
    ("Ctrl + D / R", "Fill down / right"),
    ("Alt + =", "Sum the numbers above or to the left"),
    ("Ctrl + F", "Find"),
    ("Ctrl + S / O", "Save / open"),
    ("Ctrl + PageUp / PageDown", "Previous / next sheet"),
    ("F9", "Recalculate everything"),
];
