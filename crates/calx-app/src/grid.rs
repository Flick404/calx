//! The grid: layout, painting, mouse and keyboard handling.

use calx_core::{col_name, BorderKind, HAlign, Paste, VAlign, Value, MAX_COLS, MAX_ROWS};
use egui::text::{LayoutJob, TextFormat};
use egui::{
    pos2, vec2, Align2, Color32, CursorIcon, Event, FontId, Key, Pos2, Rect, Sense, Stroke,
    StrokeKind, Ui,
};

use crate::app::{Block, CalxApp, Drag, Selection};

pub const HEADER_H: f32 = 22.0;
const BAR: f32 = 12.0;
const PAD: f32 = 5.0;

/// Where the visible rows and columns sit on screen.
pub struct GridLayout {
    pub rect: Rect,
    pub header_w: f32,
    /// `(column, x, width)` for every column on screen.
    pub cols: Vec<(u32, f32, f32)>,
    /// `(row, y, height)` for every row on screen.
    pub rows: Vec<(u32, f32, f32)>,
    pub frozen_rows: u32,
    pub frozen_cols: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    Cell(u32, u32),
    ColHeader(u32),
    RowHeader(u32),
    Corner,
    ColEdge(u32),
    RowEdge(u32),
    Outside,
}

impl GridLayout {
    pub fn cells_right(&self) -> f32 {
        self.rect.right() - BAR
    }

    pub fn cells_bottom(&self) -> f32 {
        self.rect.bottom() - BAR
    }

    fn col_span(&self, col: u32) -> Option<(f32, f32)> {
        self.cols.iter().find(|c| c.0 == col).map(|c| (c.1, c.2))
    }

    fn row_span(&self, row: u32) -> Option<(f32, f32)> {
        self.rows.iter().find(|r| r.0 == row).map(|r| (r.1, r.2))
    }

    pub fn cell_rect(&self, row: u32, col: u32) -> Option<Rect> {
        let (x, w) = self.col_span(col)?;
        let (y, h) = self.row_span(row)?;
        Some(Rect::from_min_size(pos2(x, y), vec2(w, h)))
    }

    /// The on-screen part of a block of cells.
    pub fn block_rect(&self, block: Block) -> Option<Rect> {
        let (r1, c1, r2, c2) = block;
        let xs: Vec<_> = self
            .cols
            .iter()
            .filter(|c| c.0 >= c1 && c.0 <= c2)
            .collect();
        let ys: Vec<_> = self
            .rows
            .iter()
            .filter(|r| r.0 >= r1 && r.0 <= r2)
            .collect();
        let (first_x, last_x) = (xs.first()?, xs.last()?);
        let (first_y, last_y) = (ys.first()?, ys.last()?);
        Some(Rect::from_min_max(
            pos2(first_x.1, first_y.1),
            pos2(last_x.1 + last_x.2, last_y.1 + last_y.2),
        ))
    }

    pub fn hit(&self, pos: Pos2) -> Hit {
        if !self.rect.contains(pos) {
            return Hit::Outside;
        }
        let in_top = pos.y < self.rect.top() + HEADER_H;
        let in_left = pos.x < self.rect.left() + self.header_w;
        if in_top && in_left {
            return Hit::Corner;
        }
        if in_top {
            for &(c, x, w) in &self.cols {
                if (pos.x - (x + w)).abs() <= 3.0 {
                    return Hit::ColEdge(c);
                }
            }
            return match self.cols.iter().find(|c| pos.x >= c.1 && pos.x < c.1 + c.2) {
                Some(c) => Hit::ColHeader(c.0),
                None => Hit::Outside,
            };
        }
        if in_left {
            for &(r, y, h) in &self.rows {
                if (pos.y - (y + h)).abs() <= 3.0 {
                    return Hit::RowEdge(r);
                }
            }
            return match self.rows.iter().find(|r| pos.y >= r.1 && pos.y < r.1 + r.2) {
                Some(r) => Hit::RowHeader(r.0),
                None => Hit::Outside,
            };
        }
        let col = self.cols.iter().find(|c| pos.x >= c.1 && pos.x < c.1 + c.2);
        let row = self.rows.iter().find(|r| pos.y >= r.1 && pos.y < r.1 + r.2);
        match (row, col) {
            (Some(r), Some(c)) => Hit::Cell(r.0, c.0),
            _ => Hit::Outside,
        }
    }

    /// The cell nearest to a point, for drags that leave the grid.
    pub fn nearest_cell(&self, pos: Pos2) -> Option<(u32, u32)> {
        let col = self
            .cols
            .iter()
            .find(|c| pos.x < c.1 + c.2)
            .or(self.cols.last())
            .map(|c| c.0)?;
        let row = self
            .rows
            .iter()
            .find(|r| pos.y < r.1 + r.2)
            .or(self.rows.last())
            .map(|r| r.0)?;
        Some((row, col))
    }
}

fn rgb(c: calx_core::Rgb) -> Color32 {
    Color32::from_rgb(c.0, c.1, c.2)
}

impl CalxApp {
    pub fn layout(&self, rect: Rect) -> GridLayout {
        let sheet = self.wb.sheet(self.sheet);
        let (fr, fc) = (sheet.frozen_rows, sheet.frozen_cols);
        let last_row = self.top.max(fr) + 80;
        let digits = (last_row as f32).log10().floor() as usize + 1;
        let header_w = 16.0 + digits.max(2) as f32 * 8.0;
        let right = rect.right() - BAR;
        let bottom = rect.bottom() - BAR;

        let mut cols = Vec::new();
        let mut x = rect.left() + header_w;
        for c in 0..fc {
            if x >= right {
                break;
            }
            let w = sheet.col_width(c);
            cols.push((c, x, w));
            x += w;
        }
        let mut c = self.left.max(fc);
        while x < right && c < MAX_COLS {
            let w = sheet.col_width(c);
            cols.push((c, x, w));
            x += w;
            c += 1;
        }

        let mut rows = Vec::new();
        let mut y = rect.top() + HEADER_H;
        for r in 0..fr {
            if y >= bottom {
                break;
            }
            let h = sheet.row_height(r);
            rows.push((r, y, h));
            y += h;
        }
        let mut r = self.top.max(fr);
        while y < bottom && r < MAX_ROWS {
            let h = sheet.row_height(r);
            rows.push((r, y, h));
            y += h;
            r += 1;
        }
        GridLayout {
            rect,
            header_w,
            cols,
            rows,
            frozen_rows: fr,
            frozen_cols: fc,
        }
    }

    // ---- moving around -------------------------------------------------

    pub fn move_by(&mut self, dr: i64, dc: i64, extend: bool) {
        let from = if extend {
            self.sel.cursor
        } else {
            self.sel.anchor
        };
        let row = (from.0 as i64 + dr).clamp(0, MAX_ROWS as i64 - 1) as u32;
        let col = (from.1 as i64 + dc).clamp(0, MAX_COLS as i64 - 1) as u32;
        if extend {
            self.sel.cursor = (row, col);
        } else {
            self.sel = Selection::at(row, col);
        }
        self.reveal(row, col);
    }

    /// Ctrl+arrow: to the edge of the run of filled cells, or to the next
    /// filled cell, or to the edge of the sheet.
    pub fn jump(&mut self, dr: i64, dc: i64, extend: bool) {
        let sheet = self.wb.sheet(self.sheet);
        let (rows, cols) = sheet.used_size();
        let from = if extend {
            self.sel.cursor
        } else {
            self.sel.anchor
        };
        let filled =
            |r: i64, c: i64| r >= 0 && c >= 0 && !sheet.value(r as u32, c as u32).is_empty();
        let (mut r, mut c) = (from.0 as i64, from.1 as i64);
        let limit_r = rows as i64;
        let limit_c = cols as i64;
        let inside =
            |r: i64, c: i64| r >= 0 && c >= 0 && r < MAX_ROWS as i64 && c < MAX_COLS as i64;
        let past_data = |r: i64, c: i64| (dr > 0 && r >= limit_r) || (dc > 0 && c >= limit_c);
        if filled(r, c) && filled(r + dr, c + dc) {
            while filled(r + dr, c + dc) {
                r += dr;
                c += dc;
            }
        } else {
            loop {
                let (nr, nc) = (r + dr, c + dc);
                if !inside(nr, nc) {
                    break;
                }
                r = nr;
                c = nc;
                if filled(r, c) {
                    break;
                }
                if past_data(r, c) {
                    // Nothing further out: go to the edge of the sheet.
                    if dr > 0 {
                        r = MAX_ROWS as i64 - 1;
                    }
                    if dc > 0 {
                        c = MAX_COLS as i64 - 1;
                    }
                    break;
                }
            }
        }
        let (row, col) = (r as u32, c as u32);
        if extend {
            self.sel.cursor = (row, col);
        } else {
            self.sel = Selection::at(row, col);
        }
        self.reveal(row, col);
    }

    // ---- the grid ------------------------------------------------------

    pub fn grid(&mut self, ui: &mut Ui) {
        let rect = ui.available_rect_before_wrap();
        let lay = self.layout(rect);
        let sheet = self.wb.sheet(self.sheet);
        let scrollable_rows = lay
            .rows
            .iter()
            .filter(|r| r.0 >= lay.frozen_rows && r.1 + r.2 <= lay.cells_bottom())
            .count();
        let scrollable_cols = lay
            .cols
            .iter()
            .filter(|c| c.0 >= lay.frozen_cols && c.1 + c.2 <= lay.cells_right())
            .count();
        self.visible_rows = scrollable_rows.max(1) as u32 + 1;
        self.visible_cols = scrollable_cols.max(1) as u32 + 1;
        let _ = sheet;

        let id = egui::Id::unique("calx-grid");
        let cells_area = Rect::from_min_max(rect.min, pos2(lay.cells_right(), lay.cells_bottom()));
        let response = ui.interact(cells_area, id, Sense::click_and_drag());
        if self.want_grid_focus && self.edit.is_none() {
            response.request_focus();
            self.want_grid_focus = false;
        }
        self.grid_has_focus = response.has_focus();
        if self.grid_has_focus {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    id,
                    egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: true,
                    },
                )
            });
        }

        if self.grid_has_focus && self.edit.is_none() {
            // Tell the platform that text may be typed here. In a browser this
            // keeps the page's text input focused the whole time, instead of
            // switching to it when an edit starts (keys typed during the switch
            // would be lost). It also lets input methods compose into a cell.
            let rect = lay
                .cell_rect(self.sel.anchor.0, self.sel.anchor.1)
                .unwrap_or(cells_area);
            ui.ctx().output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput {
                    purpose: egui::IMEPurpose::Normal,
                    rect,
                    cursor_rect: rect,
                    should_interrupt_composition: false,
                });
            });
        }

        self.pointer(ui, &lay, &response);
        if self.grid_has_focus {
            self.keyboard(ui);
        }
        self.wheel(ui, &lay, &response);

        // Layout may have changed through scrolling or resizing: lay out again before painting.
        let lay = self.layout(rect);
        self.paint(ui, &lay);
        self.scrollbars(ui, &lay);
        self.cell_editor(ui, &lay);

        let ctx = ui.ctx().clone();
        response.context_menu(|ui| {
            if ui.button("Cut").clicked() {
                self.copy(&ctx, true);
                ui.close();
            }
            if ui.button("Copy").clicked() {
                self.copy(&ctx, false);
                ui.close();
            }
            if ui.button("Paste").clicked() {
                match self.copied.as_ref().map(|c| c.text.clone()) {
                    Some(text) => self.paste(&text, Paste::All),
                    None => ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste),
                }
                ui.close();
            }
            ui.separator();
            if ui.button("Insert row above").clicked() {
                self.insert_rows(&ctx, false);
                ui.close();
            }
            if ui.button("Insert row below").clicked() {
                self.insert_rows(&ctx, true);
                ui.close();
            }
            if ui.button("Insert column left").clicked() {
                self.insert_cols(&ctx, false);
                ui.close();
            }
            if ui.button("Insert column right").clicked() {
                self.insert_cols(&ctx, true);
                ui.close();
            }
            if ui.button("Delete rows").clicked() {
                self.delete_rows(&ctx);
                ui.close();
            }
            if ui.button("Delete columns").clicked() {
                self.delete_cols(&ctx);
                ui.close();
            }
            ui.separator();
            if ui.button("Clear contents").clicked() {
                self.clear_contents();
                ui.close();
            }
        });
    }

    fn wheel(&mut self, ui: &Ui, lay: &GridLayout, response: &egui::Response) {
        if !response.contains_pointer() {
            return;
        }
        let delta = ui.input(|i| i.smooth_scroll_delta);
        if delta == egui::Vec2::ZERO {
            return;
        }
        self.scroll_acc += delta;
        let step = 22.0;
        while self.scroll_acc.y <= -step {
            self.top = (self.top.max(lay.frozen_rows) + 1).min(MAX_ROWS - 1);
            self.scroll_acc.y += step;
        }
        while self.scroll_acc.y >= step {
            self.top = self.top.saturating_sub(1);
            self.scroll_acc.y -= step;
        }
        let step_x = 60.0;
        while self.scroll_acc.x <= -step_x {
            self.left = (self.left.max(lay.frozen_cols) + 1).min(MAX_COLS - 1);
            self.scroll_acc.x += step_x;
        }
        while self.scroll_acc.x >= step_x {
            self.left = self.left.saturating_sub(1);
            self.scroll_acc.x -= step_x;
        }
    }

    /// The small square at the bottom-right corner of the selection.
    fn fill_handle(&self, lay: &GridLayout) -> Option<Rect> {
        let block = self.sel.block();
        let rect = lay.block_rect(block)?;
        // Only when the corner cell itself is on screen.
        lay.cell_rect(block.2, block.3)?;
        Some(Rect::from_center_size(rect.max, vec2(7.0, 7.0)))
    }

    fn pointer(&mut self, ui: &Ui, lay: &GridLayout, response: &egui::Response) {
        let ctx = ui.ctx().clone();
        let (pressed, down, released, pos, press_origin, shift) = ui.input(|i| {
            (
                i.pointer.primary_pressed(),
                i.pointer.primary_down(),
                i.pointer.primary_released(),
                i.pointer.interact_pos(),
                i.pointer.press_origin(),
                i.modifiers.shift,
            )
        });
        let Some(pos) = pos else {
            if released {
                self.drag = Drag::None;
            }
            return;
        };
        let hit = lay.hit(pos);
        let handle = self.fill_handle(lay).map(|r| r.expand(3.0));
        let over_handle = handle.is_some_and(|r| r.contains(pos)) && self.edit.is_none();
        // A press and its release can land in the same frame; the press is
        // handled where it happened, not where the pointer has got to since.
        let press_pos = press_origin.unwrap_or(pos);
        let press_hit = lay.hit(press_pos);
        let press_on_handle = handle.is_some_and(|r| r.contains(press_pos)) && self.edit.is_none();

        if response.hovered() && self.drag == Drag::None {
            ctx.set_cursor_icon(match hit {
                _ if over_handle => CursorIcon::Crosshair,
                Hit::ColEdge(_) => CursorIcon::ResizeHorizontal,
                Hit::RowEdge(_) => CursorIcon::ResizeVertical,
                Hit::Cell(..) => CursorIcon::Cell,
                _ => CursorIcon::Default,
            });
        }

        if pressed && (response.contains_pointer() || response.rect.contains(press_pos)) {
            response.request_focus();
            if press_on_handle {
                self.drag = Drag::Fill;
                self.fill_target = Some(self.sel.block());
            } else {
                match press_hit {
                    Hit::Cell(r, c) => {
                        if self.can_point() {
                            self.point_at(r, c, false);
                            self.drag = Drag::Point;
                        } else {
                            if self.edit.is_some() {
                                self.commit_edit(&ctx, (0, 0));
                            }
                            if self.edit.is_none() {
                                let (r, c) = self.merge_anchor(r, c);
                                if shift {
                                    self.sel.cursor = (r, c);
                                } else {
                                    self.sel = Selection::at(r, c);
                                }
                                self.drag = Drag::Select;
                            }
                        }
                    }
                    Hit::ColHeader(c) => {
                        self.finish_edit_quietly(&ctx);
                        if shift {
                            self.sel.cursor = (MAX_ROWS - 1, c);
                        } else {
                            self.sel = Selection {
                                anchor: (0, c),
                                cursor: (MAX_ROWS - 1, c),
                            };
                        }
                        self.drag = Drag::SelectCols;
                    }
                    Hit::RowHeader(r) => {
                        self.finish_edit_quietly(&ctx);
                        if shift {
                            self.sel.cursor = (r, MAX_COLS - 1);
                        } else {
                            self.sel = Selection {
                                anchor: (r, 0),
                                cursor: (r, MAX_COLS - 1),
                            };
                        }
                        self.drag = Drag::SelectRows;
                    }
                    Hit::Corner => {
                        self.finish_edit_quietly(&ctx);
                        self.sel = Selection {
                            anchor: (0, 0),
                            cursor: (MAX_ROWS - 1, MAX_COLS - 1),
                        };
                    }
                    Hit::ColEdge(c) => {
                        let w = self.wb.sheet(self.sheet).col_width(c);
                        self.drag = Drag::ResizeCol {
                            col: c,
                            start_x: press_pos.x,
                            start_w: w,
                        };
                    }
                    Hit::RowEdge(r) => {
                        let h = self.wb.sheet(self.sheet).row_height(r);
                        self.drag = Drag::ResizeRow {
                            row: r,
                            start_y: press_pos.y,
                            start_h: h,
                        };
                    }
                    Hit::Outside => {}
                }
            }
        }

        if (down || released) && self.drag != Drag::None {
            // Dragging past an edge scrolls.
            let mut scrolled = false;
            if matches!(
                self.drag,
                Drag::Select | Drag::SelectRows | Drag::Fill | Drag::Point
            ) {
                if pos.y > lay.cells_bottom() {
                    self.top = (self.top.max(lay.frozen_rows) + 1).min(MAX_ROWS - 1);
                    scrolled = true;
                } else if pos.y < lay.rect.top() + HEADER_H && self.top > 0 {
                    self.top -= 1;
                    scrolled = true;
                }
            }
            if matches!(
                self.drag,
                Drag::Select | Drag::SelectCols | Drag::Fill | Drag::Point
            ) {
                if pos.x > lay.cells_right() {
                    self.left = (self.left.max(lay.frozen_cols) + 1).min(MAX_COLS - 1);
                    scrolled = true;
                } else if pos.x < lay.rect.left() + lay.header_w && self.left > 0 {
                    self.left -= 1;
                    scrolled = true;
                }
            }
            if scrolled {
                ctx.request_repaint_after(std::time::Duration::from_millis(40));
            }
            let nearest = lay.nearest_cell(pos);
            match self.drag {
                Drag::Select => {
                    if let Some((r, c)) = nearest {
                        self.sel.cursor = (r, c);
                    }
                }
                Drag::SelectCols => {
                    if let Some((_, c)) = nearest {
                        self.sel.cursor = (MAX_ROWS - 1, c);
                    }
                }
                Drag::SelectRows => {
                    if let Some((r, _)) = nearest {
                        self.sel.cursor = (r, MAX_COLS - 1);
                    }
                }
                Drag::Point => {
                    if let Some((r, c)) = nearest {
                        self.point_at(r, c, true);
                    }
                }
                Drag::Fill => {
                    if let Some((r, c)) = nearest {
                        let (r1, c1, r2, c2) = self.sel.block();
                        // Extend along whichever axis the pointer has moved further.
                        let down_by = r.saturating_sub(r2);
                        let up_by = r1.saturating_sub(r);
                        let right_by = c.saturating_sub(c2);
                        let left_by = c1.saturating_sub(c);
                        let vertical = down_by.max(up_by);
                        let horizontal = right_by.max(left_by);
                        self.fill_target = Some(if vertical == 0 && horizontal == 0 {
                            (r1, c1, r2, c2)
                        } else if vertical >= horizontal {
                            (r1.min(r), c1, r2.max(r), c2)
                        } else {
                            (r1, c1.min(c), r2, c2.max(c))
                        });
                    }
                }
                Drag::ResizeCol {
                    col,
                    start_x,
                    start_w,
                } => {
                    let w = (start_w + pos.x - start_x).clamp(16.0, 800.0);
                    self.wb.sheet_mut(self.sheet).col_widths.insert(col, w);
                    ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
                }
                Drag::ResizeRow {
                    row,
                    start_y,
                    start_h,
                } => {
                    let h = (start_h + pos.y - start_y).clamp(12.0, 400.0);
                    self.wb.sheet_mut(self.sheet).row_heights.insert(row, h);
                    ctx.set_cursor_icon(CursorIcon::ResizeVertical);
                }
                _ => {}
            }
        }

        if released {
            match self.drag {
                Drag::Fill => {
                    let src = self.sel.block();
                    if let Some(dst) = self.fill_target.take() {
                        if dst != src {
                            self.wb.fill(self.sheet, src, dst);
                            self.sel = Selection {
                                anchor: (dst.0, dst.1),
                                cursor: (dst.2, dst.3),
                            };
                            self.after_change();
                        }
                    }
                }
                Drag::ResizeCol { .. } | Drag::ResizeRow { .. } => self.dirty = true,
                _ => {}
            }
            self.drag = Drag::None;
            self.fill_target = None;
        }

        if response.double_clicked() {
            match hit {
                Hit::Cell(r, c) if self.edit.is_none() => {
                    let (r, c) = self.merge_anchor(r, c);
                    self.sel = Selection::at(r, c);
                    self.start_edit(None, false);
                }
                Hit::ColEdge(c) => self.autofit_column(&ctx, c),
                _ => {}
            }
        }
        if response.secondary_clicked() {
            if let Hit::Cell(r, c) = hit {
                let (r1, c1, r2, c2) = self.sel.block();
                if r < r1 || r > r2 || c < c1 || c > c2 {
                    self.sel = Selection::at(r, c);
                }
            }
        }
    }

    fn finish_edit_quietly(&mut self, ctx: &egui::Context) {
        if self.edit.is_some() {
            self.commit_edit(ctx, (0, 0));
        }
    }

    /// The top-left cell of the merged block a cell belongs to.
    fn merge_anchor(&self, row: u32, col: u32) -> (u32, u32) {
        match self.wb.sheet(self.sheet).merge_at(row, col) {
            Some((r1, c1, _, _)) => (r1, c1),
            None => (row, col),
        }
    }

    fn keyboard(&mut self, ui: &Ui) {
        let ctx = ui.ctx().clone();
        let events = ui.input(|i| i.events.clone());
        for event in events {
            if self.edit.is_some() {
                // An edit has begun but its text field takes the keyboard only on
                // the next frame: keys that arrive before then still belong to it.
                self.key_for_pending_edit(&ctx, event);
                continue;
            }
            match event {
                Event::Copy => self.copy(&ctx, false),
                Event::Cut => self.copy(&ctx, true),
                Event::Paste(text) => self.paste(&text, Paste::All),
                Event::Ime(egui::ImeEvent::Commit(text)) | Event::Text(text) => {
                    let typed = !text.is_empty() && !text.chars().any(char::is_control);
                    if typed && !ui.input(|i| i.modifiers.command || i.modifiers.ctrl) {
                        self.start_edit(Some(text), true);
                    }
                }
                Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => {
                    let cmd = modifiers.command || modifiers.ctrl;
                    let shift = modifiers.shift;
                    match key {
                        Key::ArrowUp if cmd => self.jump(-1, 0, shift),
                        Key::ArrowDown if cmd => self.jump(1, 0, shift),
                        Key::ArrowLeft if cmd => self.jump(0, -1, shift),
                        Key::ArrowRight if cmd => self.jump(0, 1, shift),
                        Key::ArrowUp => self.move_by(-1, 0, shift),
                        Key::ArrowDown => self.move_by(1, 0, shift),
                        Key::ArrowLeft => self.move_by(0, -1, shift),
                        Key::ArrowRight => self.move_by(0, 1, shift),
                        Key::Enter => self.move_by(if shift { -1 } else { 1 }, 0, false),
                        Key::Tab => self.move_by(0, if shift { -1 } else { 1 }, false),
                        Key::PageDown if cmd => {
                            if self.sheet + 1 < self.wb.sheet_count() {
                                self.sheet += 1;
                                self.sel = Selection::at(0, 0);
                                self.top = 0;
                                self.left = 0;
                            }
                        }
                        Key::PageUp if cmd => {
                            if self.sheet > 0 {
                                self.sheet -= 1;
                                self.sel = Selection::at(0, 0);
                                self.top = 0;
                                self.left = 0;
                            }
                        }
                        Key::PageDown => {
                            self.move_by(self.visible_rows.max(2) as i64 - 1, 0, shift)
                        }
                        Key::PageUp => {
                            self.move_by(-(self.visible_rows.max(2) as i64 - 1), 0, shift)
                        }
                        Key::Home if cmd => self.select(0, 0),
                        Key::Home => {
                            let row = self.sel.cursor.0;
                            if shift {
                                self.sel.cursor = (row, 0);
                            } else {
                                self.sel = Selection::at(row, 0);
                            }
                            self.reveal(row, 0);
                        }
                        Key::End if cmd => {
                            let (rows, cols) = self.wb.sheet(self.sheet).used_size();
                            self.select(rows.max(1) - 1, cols.max(1) - 1);
                        }
                        Key::Delete | Key::Backspace => self.clear_contents(),
                        Key::F2 => self.start_edit(None, false),
                        Key::F9 => {
                            self.wb.set_clock(Some(crate::app::now_serial()));
                            self.wb.recalc_all();
                            self.generation += 1;
                        }
                        Key::Escape => self.copied = None,
                        Key::A if cmd => {
                            self.sel = Selection {
                                anchor: (0, 0),
                                cursor: (MAX_ROWS - 1, MAX_COLS - 1),
                            };
                        }
                        Key::B if cmd => self.toggle_bold(),
                        Key::I if cmd => self.toggle_italic(),
                        Key::U if cmd => self.toggle_underline(),
                        Key::D if cmd => self.fill_down(),
                        Key::R if cmd => self.fill_right(),
                        Key::N if cmd => self.new_workbook(),
                        Key::Equals if modifiers.alt => self.autosum(&ctx),
                        Key::Space if cmd => {
                            let c = self.sel.anchor.1;
                            self.sel = Selection {
                                anchor: (0, c),
                                cursor: (MAX_ROWS - 1, c),
                            };
                        }
                        Key::Space if shift => {
                            let r = self.sel.anchor.0;
                            self.sel = Selection {
                                anchor: (r, 0),
                                cursor: (r, MAX_COLS - 1),
                            };
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }

    fn key_for_pending_edit(&mut self, ctx: &egui::Context, event: Event) {
        match event {
            Event::Ime(egui::ImeEvent::Commit(text)) | Event::Text(text)
                if !text.chars().any(char::is_control) =>
            {
                if let Some(e) = self.edit.as_mut() {
                    e.text.push_str(&text);
                    let end = e.text.chars().count();
                    e.caret = end;
                    e.set_caret = Some(end);
                    e.focus_pending = true;
                }
            }
            Event::Key {
                key: Key::Backspace,
                pressed: true,
                ..
            } => {
                if let Some(e) = self.edit.as_mut() {
                    e.text.pop();
                    let end = e.text.chars().count();
                    e.caret = end;
                    e.set_caret = Some(end);
                }
            }
            Event::Key {
                key: Key::Enter,
                pressed: true,
                modifiers,
                ..
            } => {
                self.commit_edit(ctx, (if modifiers.shift { -1 } else { 1 }, 0));
            }
            Event::Key {
                key: Key::Tab,
                pressed: true,
                modifiers,
                ..
            } => {
                self.commit_edit(ctx, (0, if modifiers.shift { -1 } else { 1 }));
            }
            Event::Key {
                key: Key::Escape,
                pressed: true,
                ..
            } => self.cancel_edit(),
            _ => {}
        }
    }

    // ---- painting ------------------------------------------------------

    fn cell_font(&self, size: Option<u16>) -> FontId {
        FontId::proportional(size.map(|s| s as f32 / 10.0 * 1.2).unwrap_or(13.0))
    }

    fn paint(&self, ui: &Ui, lay: &GridLayout) {
        let p = self.palette;
        let sheet = self.wb.sheet(self.sheet);
        let painter = ui.painter_at(lay.rect);
        let cells_clip = Rect::from_min_max(
            pos2(lay.rect.left() + lay.header_w, lay.rect.top() + HEADER_H),
            pos2(lay.cells_right(), lay.cells_bottom()),
        );
        let cells = painter.with_clip_rect(cells_clip);
        painter.rect_filled(lay.rect, 0, p.sheet);

        let merges: Vec<Block> = sheet.merges.clone();
        let merge_of = |r: u32, c: u32| {
            merges
                .iter()
                .copied()
                .find(|m| r >= m.0 && r <= m.2 && c >= m.1 && c <= m.3)
        };

        // Fills first, so gridlines and text sit on top of them.
        for &(r, y, h) in &lay.rows {
            for &(c, x, w) in &lay.cols {
                let Some(cell) = sheet.cell(r, c) else {
                    continue;
                };
                if cell.style == 0 {
                    continue;
                }
                if let Some(fill) = self.wb.styles().get(cell.style).fill {
                    cells.rect_filled(Rect::from_min_size(pos2(x, y), vec2(w, h)), 0, rgb(fill));
                }
            }
        }

        if sheet.show_gridlines {
            let line = Stroke::new(1.0, p.grid_line);
            for &(_, x, w) in &lay.cols {
                cells.vline((x + w).round() - 0.5, cells_clip.y_range(), line);
            }
            for &(_, y, h) in &lay.rows {
                cells.hline(cells_clip.x_range(), (y + h).round() - 0.5, line);
            }
        }

        // Merged blocks cover the gridlines inside them.
        for m in &merges {
            if let Some(rect) = lay.block_rect(*m) {
                let fill = sheet
                    .cell(m.0, m.1)
                    .and_then(|c| self.wb.styles().get(c.style).fill)
                    .map(rgb)
                    .unwrap_or(p.sheet);
                cells.rect_filled(
                    rect.shrink2(vec2(0.0, 0.0))
                        .translate(vec2(-0.5, -0.5))
                        .shrink(0.5),
                    0,
                    fill,
                );
            }
        }

        // Text.
        for &(r, y, h) in &lay.rows {
            for (ci, &(c, x, w)) in lay.cols.iter().enumerate() {
                let Some(cell) = sheet.cell(r, c) else {
                    continue;
                };
                if cell.value.is_empty() {
                    continue;
                }
                let mut rect = Rect::from_min_size(pos2(x, y), vec2(w, h));
                if let Some(m) = merge_of(r, c) {
                    if (m.0, m.1) != (r, c) {
                        continue;
                    }
                    if let Some(block) = lay.block_rect(m) {
                        rect = block;
                    }
                }
                if self
                    .edit
                    .as_ref()
                    .is_some_and(|e| !e.in_bar && e.row == r && e.col == c)
                {
                    continue;
                }
                let style = self.wb.styles().get(cell.style);
                let shown = calx_core::format_value(&cell.value, &style.num_fmt);
                // Text with no colour of its own stays readable on any fill.
                let ink = match style.fill {
                    None => p.text,
                    Some(f) => {
                        let luminance =
                            0.2126 * f.0 as f32 + 0.7152 * f.1 as f32 + 0.0722 * f.2 as f32;
                        if luminance > 140.0 {
                            Color32::from_rgb(0x27, 0x23, 0x1D)
                        } else {
                            Color32::from_rgb(0xF4, 0xF0, 0xE6)
                        }
                    }
                };
                let color = match (&cell.value, style.color, shown.color) {
                    (Value::Error(_), None, _) if style.fill.is_none() => p.error,
                    (_, Some(c), _) => rgb(c),
                    (_, None, Some(c)) => rgb(c),
                    _ => ink,
                };
                let font = self.cell_font(style.font_size);
                let mut format = TextFormat {
                    font_id: font.clone(),
                    color,
                    ..Default::default()
                };
                format.italics = style.italic;
                if style.underline {
                    format.underline = Stroke::new(1.0, color);
                }
                if style.strike {
                    format.strikethrough = Stroke::new(1.0, color);
                }
                let align = match style.h_align {
                    HAlign::Left => Align2::LEFT_BOTTOM,
                    HAlign::Right => Align2::RIGHT_BOTTOM,
                    HAlign::Center => Align2::CENTER_BOTTOM,
                    HAlign::General => match cell.value {
                        Value::Number(_) => Align2::RIGHT_BOTTOM,
                        Value::Bool(_) | Value::Error(_) => Align2::CENTER_BOTTOM,
                        _ => Align2::LEFT_BOTTOM,
                    },
                };
                let avail = (rect.width() - 2.0 * PAD).max(0.0);
                let mut text = shown.text;
                let mut job = LayoutJob::single_section(text.clone(), format.clone());
                if style.wrap {
                    job.wrap.max_width = avail;
                } else {
                    job.wrap.max_width = f32::INFINITY;
                }
                let mut galley = painter.layout_job(job);
                let mut clip = rect;
                if galley.size().x > avail && !style.wrap {
                    if cell.value.is_number() {
                        // A number that does not fit is shown shorter, or as marks, never cut off.
                        text = self.shorter_number(
                            &cell.value,
                            &style.num_fmt,
                            avail,
                            &font,
                            &painter,
                        );
                        galley = painter
                            .layout_job(LayoutJob::single_section(text.clone(), format.clone()));
                    } else if align == Align2::LEFT_BOTTOM {
                        // Text runs on over the empty cells to its right.
                        let needed = galley.size().x + 2.0 * PAD;
                        let mut right = rect.right();
                        for &(nc, nx, nw) in &lay.cols[ci + 1..] {
                            if right - rect.left() >= needed {
                                break;
                            }
                            let occupied = sheet.cell(r, nc).is_some_and(|n| !n.value.is_empty())
                                || merge_of(r, nc).is_some();
                            if occupied {
                                break;
                            }
                            right = nx + nw;
                        }
                        if right > rect.right() {
                            let over = Rect::from_min_max(
                                pos2(rect.right() - 1.0, rect.top()),
                                pos2(right - 1.0, rect.bottom() - 1.0),
                            );
                            let fill = style.fill.map(rgb).unwrap_or(p.sheet);
                            cells.rect_filled(over, 0, fill);
                            clip = Rect::from_min_max(rect.min, pos2(right, rect.bottom()));
                        }
                    }
                }
                let size = galley.size();
                let px = match align {
                    Align2::RIGHT_BOTTOM => rect.right() - PAD - size.x,
                    Align2::CENTER_BOTTOM => rect.center().x - size.x / 2.0,
                    _ => rect.left() + PAD,
                };
                let py = match style.v_align {
                    VAlign::Top => rect.top() + 2.0,
                    VAlign::Middle => rect.center().y - size.y / 2.0,
                    VAlign::Bottom => (rect.bottom() - 3.0 - size.y).max(rect.top()),
                };
                let text_painter = cells.with_clip_rect(clip.intersect(cells_clip));
                text_painter.galley(pos2(px, py), galley.clone(), color);
                if style.bold {
                    text_painter.galley(pos2(px + 0.6, py), galley, color);
                }
            }
        }

        // Cell borders.
        for &(r, y, h) in &lay.rows {
            for &(c, x, w) in &lay.cols {
                let Some(cell) = sheet.cell(r, c) else {
                    continue;
                };
                if cell.style == 0 {
                    continue;
                }
                let b = &self.wb.styles().get(cell.style).borders;
                if b.is_none() {
                    continue;
                }
                let stroke = |edge: &calx_core::Border| {
                    let width = match edge.kind {
                        BorderKind::Medium | BorderKind::Double => 2.0,
                        BorderKind::Thick => 3.0,
                        _ => 1.0,
                    };
                    Stroke::new(width, edge.color.map(rgb).unwrap_or(p.text))
                };
                let (l, t, rt, bt) = (
                    x.round() - 0.5,
                    y.round() - 0.5,
                    (x + w).round() - 0.5,
                    (y + h).round() - 0.5,
                );
                if !b.top.is_none() {
                    cells.hline(l..=rt, t, stroke(&b.top));
                }
                if !b.bottom.is_none() {
                    cells.hline(l..=rt, bt, stroke(&b.bottom));
                }
                if !b.left.is_none() {
                    cells.vline(l, t..=bt, stroke(&b.left));
                }
                if !b.right.is_none() {
                    cells.vline(rt, t..=bt, stroke(&b.right));
                }
            }
        }

        // The block an array formula spilled into, when the active cell is part of one.
        let (ar, ac) = self.sel.anchor;
        let anchor = sheet.spill_anchor(ar, ac).unwrap_or((ar, ac));
        if let Some((rows, cols)) = sheet
            .cell(anchor.0, anchor.1)
            .and_then(|c| c.formula.as_ref())
            .and_then(|f| f.spill_size())
        {
            if let Some(rect) =
                lay.block_rect((anchor.0, anchor.1, anchor.0 + rows - 1, anchor.1 + cols - 1))
            {
                cells.rect_stroke(
                    rect.shrink(0.5),
                    0,
                    Stroke::new(1.0, p.spill),
                    StrokeKind::Inside,
                );
            }
        }

        // Selection: a tint over the block, leaving the active cell clear.
        let block = self.sel.block();
        if let Some(rect) = lay.block_rect(block) {
            if !self.sel.is_single() {
                let active = merge_of(ar, ac).unwrap_or((ar, ac, ar, ac));
                match lay.block_rect(active).map(|a| a.intersect(rect)) {
                    Some(a) if a.is_positive() => {
                        let bands = [
                            Rect::from_min_max(rect.min, pos2(rect.right(), a.top())),
                            Rect::from_min_max(pos2(rect.left(), a.bottom()), rect.max),
                            Rect::from_min_max(
                                pos2(rect.left(), a.top()),
                                pos2(a.left(), a.bottom()),
                            ),
                            Rect::from_min_max(
                                pos2(a.right(), a.top()),
                                pos2(rect.right(), a.bottom()),
                            ),
                        ];
                        for band in bands {
                            if band.is_positive() {
                                cells.rect_filled(band, 0, p.selection_fill);
                            }
                        }
                    }
                    _ => {
                        cells.rect_filled(rect, 0, p.selection_fill);
                    }
                }
            }
            cells.rect_stroke(rect, 0, Stroke::new(2.0, p.accent), StrokeKind::Inside);
        }
        if let Some(handle) = self.fill_handle(lay) {
            if self.edit.is_none() {
                cells.rect_filled(handle, 1, p.accent);
                cells.rect_stroke(handle, 1, Stroke::new(1.0, p.sheet), StrokeKind::Outside);
            }
        }
        if let Some(target) = self.fill_target {
            if let Some(rect) = lay.block_rect(target) {
                cells.rect_stroke(
                    rect,
                    0,
                    Stroke::new(1.0, p.accent_soft),
                    StrokeKind::Outside,
                );
            }
        }
        // What was copied keeps a dashed outline until it is pasted or dismissed.
        if let Some(copied) = &self.copied {
            if copied.sheet == self.sheet {
                if let Some(rect) = lay.block_rect(copied.block) {
                    let r = rect.shrink(1.0);
                    let corners = [
                        r.left_top(),
                        r.right_top(),
                        r.right_bottom(),
                        r.left_bottom(),
                        r.left_top(),
                    ];
                    for pair in corners.windows(2) {
                        cells.extend(egui::Shape::dashed_line(
                            pair,
                            Stroke::new(1.5, p.accent),
                            5.0,
                            3.0,
                        ));
                    }
                }
            }
        }
        // The reference being pointed at while a formula is typed.
        if let Some(edit) = &self.edit {
            if let (Some(a), Some((s, e))) = (edit.point_anchor, edit.point) {
                let text: String = edit.text.chars().skip(s).take(e - s).collect();
                if let Some((r1, c1, r2, c2)) = calx_core::parse_area(&text) {
                    let _ = a;
                    if let Some(rect) = lay.block_rect((r1, c1, r2, c2)) {
                        cells.rect_filled(rect, 0, p.selection_fill);
                        cells.rect_stroke(
                            rect,
                            0,
                            Stroke::new(1.5, p.accent_soft),
                            StrokeKind::Inside,
                        );
                    }
                }
            }
        }

        // Lines after the frozen rows and columns.
        let freeze = Stroke::new(1.0, p.divider);
        if lay.frozen_rows > 0 {
            if let Some(&(_, y, h)) = lay.rows.iter().rfind(|r| r.0 < lay.frozen_rows) {
                painter.hline(
                    lay.rect.left()..=lay.cells_right(),
                    (y + h).round() - 0.5,
                    freeze,
                );
            }
        }
        if lay.frozen_cols > 0 {
            if let Some(&(_, x, w)) = lay.cols.iter().rfind(|c| c.0 < lay.frozen_cols) {
                painter.vline(
                    (x + w).round() - 0.5,
                    lay.rect.top()..=lay.cells_bottom(),
                    freeze,
                );
            }
        }

        // Headers.
        let head_font = FontId::proportional(12.0);
        let top = Rect::from_min_max(
            lay.rect.min,
            pos2(lay.cells_right(), lay.rect.top() + HEADER_H),
        );
        let side = Rect::from_min_max(
            lay.rect.min,
            pos2(lay.rect.left() + lay.header_w, lay.cells_bottom()),
        );
        painter.rect_filled(top, 0, p.header);
        painter.rect_filled(side, 0, p.header);
        let (r1, c1, r2, c2) = block;
        let top_clip =
            painter.with_clip_rect(Rect::from_min_max(pos2(side.right(), top.top()), top.max));
        for &(c, x, w) in &lay.cols {
            let cell = Rect::from_min_size(pos2(x, top.top()), vec2(w, HEADER_H));
            let selected = c >= c1 && c <= c2;
            if selected {
                top_clip.rect_filled(cell, 0, p.header_selected);
            }
            top_clip.text(
                cell.center(),
                Align2::CENTER_CENTER,
                col_name(c),
                head_font.clone(),
                if selected { p.accent } else { p.header_text },
            );
            top_clip.vline(
                (x + w).round() - 0.5,
                top.y_range(),
                Stroke::new(1.0, p.divider),
            );
        }
        let side_clip = painter.with_clip_rect(Rect::from_min_max(
            pos2(side.left(), top.bottom()),
            side.max,
        ));
        for &(r, y, h) in &lay.rows {
            let cell = Rect::from_min_size(pos2(side.left(), y), vec2(lay.header_w, h));
            let selected = r >= r1 && r <= r2;
            if selected {
                side_clip.rect_filled(cell, 0, p.header_selected);
            }
            side_clip.text(
                cell.center(),
                Align2::CENTER_CENTER,
                (r + 1).to_string(),
                head_font.clone(),
                if selected { p.accent } else { p.header_text },
            );
            side_clip.hline(
                side.x_range(),
                (y + h).round() - 0.5,
                Stroke::new(1.0, p.divider),
            );
        }
        painter.rect_filled(
            Rect::from_min_max(lay.rect.min, pos2(side.right(), top.bottom())),
            0,
            p.header,
        );
        painter.hline(
            lay.rect.left()..=lay.cells_right(),
            top.bottom() - 0.5,
            Stroke::new(1.0, p.divider),
        );
        painter.vline(
            side.right() - 0.5,
            lay.rect.top()..=lay.cells_bottom(),
            Stroke::new(1.0, p.divider),
        );
    }

    /// A shorter way to show a number that is too wide for its cell: fewer
    /// decimals under the General format, otherwise a row of marks.
    fn shorter_number(
        &self,
        value: &Value,
        code: &str,
        avail: f32,
        font: &FontId,
        painter: &egui::Painter,
    ) -> String {
        let fits = |s: &str| {
            painter
                .layout_no_wrap(s.to_string(), font.clone(), Color32::WHITE)
                .size()
                .x
                <= avail
        };
        if let (Value::Number(n), true) = (value, code.eq_ignore_ascii_case("general")) {
            for decimals in (0..9).rev() {
                let s = calx_core::numfmt::format_number(
                    calx_core::numfmt::round_half_away(*n, decimals),
                    "General",
                )
                .text;
                if fits(&s) {
                    return s;
                }
            }
            for digits in (0..5).rev() {
                let s =
                    calx_core::numfmt::format_number(*n, &format!("0.{}E+00", "0".repeat(digits)))
                        .text;
                if fits(&s.replace(".E", "E")) {
                    return s.replace(".E", "E");
                }
            }
        }
        let mut marks = String::new();
        while fits(&format!("{marks}#")) && marks.len() < 60 {
            marks.push('#');
        }
        marks
    }

    fn scrollbars(&mut self, ui: &mut Ui, lay: &GridLayout) {
        let p = self.palette;
        let sheet = self.wb.sheet(self.sheet);
        let (used_rows, used_cols) = sheet.extent();
        let painter = ui.painter_at(lay.rect);

        // Vertical.
        let track = Rect::from_min_max(
            pos2(lay.cells_right(), lay.rect.top() + HEADER_H),
            pos2(lay.rect.right(), lay.cells_bottom()),
        );
        let total = (used_rows.max(self.top + self.visible_rows) + 30) as f32;
        let visible = self.visible_rows as f32;
        let thumb_len = thumb_length(track.height(), visible, total);
        let travel = (track.height() - thumb_len).max(1.0);
        let max_top = (total - visible).max(1.0);
        let thumb_at = track.top() + travel * (self.top as f32 / max_top).min(1.0);
        painter.rect_filled(track, 0, p.header);
        let r = ui.interact(
            track,
            egui::Id::unique("calx-scroll-v"),
            Sense::click_and_drag(),
        );
        if (r.dragged() || r.clicked()) && r.interact_pointer_pos().is_some() {
            let y = r.interact_pointer_pos().map(|q| q.y).unwrap_or(track.top());
            let t = ((y - track.top() - thumb_len / 2.0) / travel).clamp(0.0, 1.0);
            self.top = (t * max_top).round() as u32;
        }
        let hot = r.hovered() || r.dragged();
        painter.rect_filled(
            Rect::from_min_size(
                pos2(track.left() + 3.0, thumb_at),
                vec2(BAR - 6.0, thumb_len),
            ),
            3,
            if hot { p.muted } else { p.divider },
        );

        // Horizontal.
        let track = Rect::from_min_max(
            pos2(lay.rect.left() + lay.header_w, lay.cells_bottom()),
            pos2(lay.cells_right(), lay.rect.bottom()),
        );
        let total = (used_cols.max(self.left + self.visible_cols) + 10) as f32;
        let visible = self.visible_cols as f32;
        let thumb_len = thumb_length(track.width(), visible, total);
        let travel = (track.width() - thumb_len).max(1.0);
        let max_left = (total - visible).max(1.0);
        let thumb_at = track.left() + travel * (self.left as f32 / max_left).min(1.0);
        painter.rect_filled(
            Rect::from_min_max(pos2(lay.rect.left(), lay.cells_bottom()), lay.rect.max),
            0,
            p.header,
        );
        let r = ui.interact(
            track,
            egui::Id::unique("calx-scroll-h"),
            Sense::click_and_drag(),
        );
        if (r.dragged() || r.clicked()) && r.interact_pointer_pos().is_some() {
            let x = r
                .interact_pointer_pos()
                .map(|q| q.x)
                .unwrap_or(track.left());
            let t = ((x - track.left() - thumb_len / 2.0) / travel).clamp(0.0, 1.0);
            self.left = (t * max_left).round() as u32;
        }
        let hot = r.hovered() || r.dragged();
        painter.rect_filled(
            Rect::from_min_size(
                pos2(thumb_at, track.top() + 3.0),
                vec2(thumb_len, BAR - 6.0),
            ),
            3,
            if hot { p.muted } else { p.divider },
        );
        painter.rect_filled(
            Rect::from_min_max(
                pos2(lay.cells_right(), lay.rect.top()),
                pos2(lay.rect.right(), lay.rect.top() + HEADER_H),
            ),
            0,
            p.header,
        );
    }
}

/// How long a scrollbar's thumb is: its share of the track, but no shorter
/// than a comfortable grip and never longer than the track. The track has
/// no length at all while a window is still being laid out (a page opened
/// in a background tab, say), which a plain `clamp` does not survive.
fn thumb_length(track: f32, visible: f32, total: f32) -> f32 {
    let track = track.max(0.0);
    (track * visible / total.max(1.0)).max(28.0).min(track)
}

#[cfg(test)]
mod tests {
    use super::thumb_length;

    #[test]
    fn a_thumb_fits_whatever_track_there_is() {
        assert_eq!(thumb_length(400.0, 20.0, 100.0), 80.0);
        assert_eq!(thumb_length(400.0, 1.0, 1000.0), 28.0);
        assert_eq!(thumb_length(10.0, 20.0, 100.0), 10.0);
        assert_eq!(thumb_length(0.0, 20.0, 100.0), 0.0);
        assert_eq!(thumb_length(-30.0, 20.0, 100.0), 0.0);
    }
}
