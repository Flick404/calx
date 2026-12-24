//! Editing a cell: the in-cell editor, the formula bar, pointing at cells
//! while a formula is typed, and function suggestions.

use std::sync::OnceLock;

use calx_core::functions::{self, FuncSpec};
use calx_core::{area_name, cell_name, parse_area};
use egui::text::{CCursor, CCursorRange};
use egui::{
    pos2, vec2, Align, Color32, FontId, Id, Key, Layout, Modifiers, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, UiBuilder,
};

use crate::app::{CalxApp, Edit, Selection};
use crate::grid::GridLayout;

fn cell_editor_id() -> Id {
    Id::unique("calx-cell-editor")
}

fn bar_editor_id() -> Id {
    Id::unique("calx-bar-editor")
}

fn all_functions() -> &'static [&'static FuncSpec] {
    static ALL: OnceLock<Vec<&'static FuncSpec>> = OnceLock::new();
    ALL.get_or_init(functions::all)
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.'
}

/// True when the caret sits inside a quoted text value.
fn inside_text(chars: &[char], caret: usize) -> bool {
    chars[..caret.min(chars.len())]
        .iter()
        .filter(|c| **c == '"')
        .count()
        % 2
        == 1
}

/// The part of a function name being typed just before the caret, and
/// where it starts.
fn word_before(text: &str, caret: usize) -> Option<(usize, String)> {
    if !text.starts_with('=') {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let caret = caret.min(chars.len());
    if inside_text(&chars, caret) {
        return None;
    }
    let mut start = caret;
    while start > 0 && is_name_char(chars[start - 1]) {
        start -= 1;
    }
    if start == caret || !chars[start].is_alphabetic() {
        return None;
    }
    // A name that is already followed by more of itself is not being typed at its end.
    if chars.get(caret).is_some_and(|c| is_name_char(*c)) {
        return None;
    }
    Some((
        start,
        chars[start..caret]
            .iter()
            .collect::<String>()
            .to_uppercase(),
    ))
}

/// The function whose parentheses surround the caret.
fn enclosing_function(text: &str, caret: usize) -> Option<&'static FuncSpec> {
    if !text.starts_with('=') {
        return None;
    }
    let chars: Vec<char> = text.chars().collect();
    let mut stack: Vec<Option<String>> = Vec::new();
    let mut in_text = false;
    let mut i = 0;
    while i < caret.min(chars.len()) {
        let c = chars[i];
        if c == '"' {
            in_text = !in_text;
        } else if !in_text {
            if c == '(' {
                let mut s = i;
                while s > 0 && is_name_char(chars[s - 1]) {
                    s -= 1;
                }
                let name: String = chars[s..i].iter().collect();
                stack.push(if name.is_empty() {
                    None
                } else {
                    Some(name.to_uppercase())
                });
            } else if c == ')' {
                stack.pop();
            }
        }
        i += 1;
    }
    let name = stack.into_iter().rev().flatten().next()?;
    functions::lookup(&name)
}

fn suggestions(prefix: &str) -> Vec<&'static FuncSpec> {
    all_functions()
        .iter()
        .copied()
        .filter(|f| f.name.starts_with(prefix) && f.name != prefix)
        .take(7)
        .collect()
}

/// Adds the closing parentheses a formula is missing.
fn close_parens(text: &str) -> String {
    let mut depth = 0i32;
    let mut in_text = false;
    for c in text.chars() {
        match c {
            '"' => in_text = !in_text,
            '(' if !in_text => depth += 1,
            ')' if !in_text => depth -= 1,
            _ => {}
        }
    }
    let mut out = text.to_string();
    if !in_text {
        for _ in 0..depth.max(0) {
            out.push(')');
        }
    }
    out
}

enum Action {
    Commit(i64, i64),
    Cancel,
    Accept,
    Step(i64),
}

impl CalxApp {
    /// Starts editing the active cell. `typed` replaces its contents;
    /// `None` edits what is there.
    pub fn start_edit(&mut self, typed: Option<String>, fresh: bool) {
        let (row, col) = self.sel.anchor;
        let text = match typed {
            Some(t) => t,
            None => self.wb.input_text(self.sheet, row, col),
        };
        let caret = text.chars().count();
        self.reveal(row, col);
        self.edit = Some(Edit {
            text,
            row,
            col,
            in_bar: false,
            fresh,
            focus_pending: true,
            caret,
            point: None,
            point_anchor: None,
            suggestion: 0,
            set_caret: Some(caret),
        });
    }

    /// Finishes the edit and moves the selection. If the entry is not
    /// valid, the edit stays open with the caret at the problem.
    pub fn commit_edit(&mut self, ctx: &egui::Context, step: (i64, i64)) {
        let Some(mut edit) = self.edit.take() else {
            return;
        };
        let text = if edit.text.starts_with('=') {
            close_parens(&edit.text)
        } else {
            edit.text.clone()
        };
        match self.wb.set_input(self.sheet, edit.row, edit.col, &text) {
            Ok(()) => {
                self.message = None;
                self.after_change();
                self.sel = Selection::at(edit.row, edit.col);
                if step != (0, 0) {
                    self.move_by(step.0, step.1, false);
                }
                self.want_grid_focus = true;
            }
            Err(e) => {
                self.complain(ctx, e.message.clone());
                let at = text
                    .get(..e.pos.min(text.len()))
                    .map(|s| s.chars().count())
                    .unwrap_or(0);
                edit.text = text;
                edit.focus_pending = true;
                edit.set_caret = Some(at);
                self.edit = Some(edit);
            }
        }
    }

    pub fn cancel_edit(&mut self) {
        self.edit = None;
        self.message = None;
        self.want_grid_focus = true;
    }

    /// True when a click on the grid should add a reference to the
    /// formula being typed rather than move the selection.
    pub fn can_point(&self) -> bool {
        let Some(e) = &self.edit else {
            return false;
        };
        if !e.text.starts_with('=') {
            return false;
        }
        if e.point.is_some_and(|(_, end)| e.caret == end) {
            return true;
        }
        let before: Vec<char> = e.text.chars().take(e.caret).collect();
        if inside_text(&before, before.len()) {
            return false;
        }
        match before.iter().rev().find(|c| !c.is_whitespace()) {
            Some(c) => "=+-*/^&(,:<>".contains(*c),
            None => false,
        }
    }

    /// Writes a reference to a cell (or, when dragging, a range) into the
    /// formula at the caret.
    pub fn point_at(&mut self, row: u32, col: u32, extend: bool) {
        let Some(e) = self.edit.as_mut() else {
            return;
        };
        let (start, old_end) = match e.point {
            Some(p) if extend || e.caret == p.1 => p,
            _ => (e.caret, e.caret),
        };
        let anchor = if extend {
            e.point_anchor.unwrap_or((row, col))
        } else {
            (row, col)
        };
        let reference = if anchor == (row, col) {
            cell_name(row, col)
        } else {
            area_name(
                anchor.0.min(row),
                anchor.1.min(col),
                anchor.0.max(row),
                anchor.1.max(col),
            )
        };
        let chars: Vec<char> = e.text.chars().collect();
        let start = start.min(chars.len());
        let old_end = old_end.clamp(start, chars.len());
        let mut text: String = chars[..start].iter().collect();
        text.push_str(&reference);
        text.extend(chars[old_end..].iter());
        let end = start + reference.chars().count();
        e.text = text;
        e.point = Some((start, end));
        e.point_anchor = Some(anchor);
        e.caret = end;
        e.set_caret = Some(end);
        e.focus_pending = true;
    }

    fn accept_suggestion(&mut self) {
        let Some(e) = self.edit.as_mut() else {
            return;
        };
        let Some((start, prefix)) = word_before(&e.text, e.caret) else {
            return;
        };
        let list = suggestions(&prefix);
        let Some(spec) = list.get(e.suggestion.min(list.len().saturating_sub(1))) else {
            return;
        };
        let chars: Vec<char> = e.text.chars().collect();
        let mut text: String = chars[..start].iter().collect();
        text.push_str(spec.name);
        text.push('(');
        let caret = text.chars().count();
        text.extend(chars[e.caret.min(chars.len())..].iter());
        e.text = text;
        e.caret = caret;
        e.set_caret = Some(caret);
        e.suggestion = 0;
        e.focus_pending = true;
    }

    /// The text field shared by the cell and the formula bar.
    fn editor(&mut self, ui: &mut Ui, rect: Rect, id: Id, in_bar: bool) {
        let ctx = ui.ctx().clone();
        let p = self.palette;
        let Some(edit) = self.edit.as_mut() else {
            return;
        };
        let has_focus = ui.memory(|m| m.has_focus(id));
        let offered = word_before(&edit.text, edit.caret)
            .map(|(_, prefix)| suggestions(&prefix))
            .unwrap_or_default();

        // Keys that finish or steer the edit are taken before the text field sees them.
        let mut action = None;
        let mine_now = edit.in_bar == in_bar;
        let fresh = edit.fresh && !edit.text.starts_with('=');
        let choosing = mine_now && !offered.is_empty();
        if mine_now {
            // Escape, Tab and the arrow keys can make egui move keyboard focus
            // away before this code runs, so they are checked whether or not
            // the field still has it.
            let lost = !has_focus;
            let (escape, tab, shift, down, up, left, right) = ui.input(|i| {
                (
                    i.key_pressed(Key::Escape),
                    i.key_pressed(Key::Tab),
                    i.modifiers.shift,
                    i.key_pressed(Key::ArrowDown),
                    i.key_pressed(Key::ArrowUp),
                    i.key_pressed(Key::ArrowLeft),
                    i.key_pressed(Key::ArrowRight),
                )
            });
            if escape {
                action = Some(Action::Cancel);
            } else if lost && tab {
                action = Some(if choosing {
                    Action::Accept
                } else {
                    Action::Commit(0, if shift { -1 } else { 1 })
                });
            } else if lost && fresh && (down || up || left || right) {
                action = Some(Action::Commit(
                    i64::from(down) - i64::from(up),
                    i64::from(right) - i64::from(left),
                ));
            }
        }
        if has_focus && action.is_none() {
            ui.input_mut(|i| {
                let none = Modifiers::NONE;
                if choosing && i.consume_key(none, Key::Tab) {
                    action = Some(Action::Accept);
                } else if choosing && i.consume_key(none, Key::ArrowDown) {
                    action = Some(Action::Step(1));
                } else if choosing && i.consume_key(none, Key::ArrowUp) {
                    action = Some(Action::Step(-1));
                } else if i.consume_key(Modifiers::SHIFT, Key::Enter) {
                    action = Some(Action::Commit(-1, 0));
                } else if i.consume_key(none, Key::Enter) {
                    action = Some(Action::Commit(1, 0));
                } else if i.consume_key(Modifiers::SHIFT, Key::Tab) {
                    action = Some(Action::Commit(0, -1));
                } else if i.consume_key(none, Key::Tab) {
                    action = Some(Action::Commit(0, 1));
                } else if fresh && i.consume_key(none, Key::ArrowDown) {
                    action = Some(Action::Commit(1, 0));
                } else if fresh && i.consume_key(none, Key::ArrowUp) {
                    action = Some(Action::Commit(-1, 0));
                } else if fresh && i.consume_key(none, Key::ArrowLeft) {
                    action = Some(Action::Commit(0, -1));
                } else if fresh && i.consume_key(none, Key::ArrowRight) {
                    action = Some(Action::Commit(0, 1));
                }
            });
        }

        let before = edit.text.clone();
        let font = FontId::proportional(13.0);
        let field = egui::TextEdit::singleline(&mut edit.text)
            .id(id)
            .frame(egui::Frame::NONE)
            .font(font)
            .text_color(p.text)
            .margin(egui::Margin::ZERO)
            .desired_width(rect.width())
            .lock_focus(true);
        let out = ui
            .scope_builder(
                UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| field.show(ui),
            )
            .inner;
        let mine = edit.in_bar == in_bar;
        // An edit in progress keeps the keyboard unless another control has taken it.
        let nothing_focused = ui.memory(|m| m.focused().is_none());
        if mine && (edit.focus_pending || nothing_focused) {
            out.response.request_focus();
            edit.focus_pending = false;
        }
        if out.response.has_focus() {
            edit.in_bar = in_bar;
            self.editor_rect = Some(rect);
        }
        if mine {
            if let Some(n) = edit.set_caret.take() {
                let mut state = out.state.clone();
                state
                    .cursor
                    .set_char_range(Some(CCursorRange::one(CCursor::new(n))));
                state.store(&ctx, id);
                edit.caret = n;
            } else if out.response.has_focus() {
                if let Some(range) = out.cursor_range {
                    edit.caret = range.primary.index.0;
                }
            }
        }
        if edit.text != before {
            edit.suggestion = 0;
            // Typing after pointing keeps the reference; editing elsewhere forgets it.
            if edit.point.is_some_and(|(_, end)| edit.caret != end) {
                edit.point = None;
            }
        }

        match action {
            Some(Action::Commit(dr, dc)) => self.commit_edit(&ctx, (dr, dc)),
            Some(Action::Cancel) => self.cancel_edit(),
            Some(Action::Accept) => self.accept_suggestion(),
            Some(Action::Step(d)) => {
                if let Some(e) = self.edit.as_mut() {
                    let n = offered.len() as i64;
                    e.suggestion = (e.suggestion as i64 + d).rem_euclid(n.max(1)) as usize;
                }
            }
            None => {}
        }
    }

    /// The editor that sits over the cell being edited.
    pub fn cell_editor(&mut self, ui: &mut Ui, lay: &GridLayout) {
        let p = self.palette;
        let Some(edit) = &self.edit else {
            return;
        };
        let block = match self.wb.sheet(self.sheet).merge_at(edit.row, edit.col) {
            Some(m) => m,
            None => (edit.row, edit.col, edit.row, edit.col),
        };
        // If the cell has scrolled out of view the formula bar still edits it.
        let Some(cell) = lay.block_rect(block) else {
            return;
        };
        let text_width = ui
            .painter()
            .layout_no_wrap(
                edit.text.clone(),
                FontId::proportional(13.0),
                Color32::WHITE,
            )
            .size()
            .x;
        let width = (text_width + 24.0)
            .max(cell.width())
            .min((lay.cells_right() - cell.left()).max(cell.width()));
        let rect = Rect::from_min_size(cell.min, vec2(width, cell.height()));
        let painter = ui.painter_at(lay.rect);
        painter.rect_filled(rect, 0, p.editor);
        painter.rect_stroke(rect, 0, Stroke::new(2.0, p.accent), StrokeKind::Inside);
        let inner = Rect::from_min_max(
            pos2(rect.left() + 5.0, rect.top() + 1.0),
            pos2(rect.right() - 3.0, rect.bottom() - 1.0),
        );
        self.editor(ui, inner, cell_editor_id(), false);
    }

    /// The name box and the formula field above the grid.
    pub fn formula_bar(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let p = self.palette;
        ui.horizontal(|ui| {
            let name_id = Id::unique("calx-name-box");
            if !ui.memory(|m| m.has_focus(name_id)) {
                self.name_text = self.selection_name();
            }
            let r = ui.add(
                egui::TextEdit::singleline(&mut self.name_text)
                    .id(name_id)
                    .desired_width(92.0)
                    .font(FontId::proportional(13.0)),
            );
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                self.go_to(&ctx);
            }
            if ui
                .add(egui::Button::new(RichText::new("fx").italics().color(p.muted)).frame(false))
                .on_hover_text("Browse functions")
                .clicked()
            {
                self.show_functions = true;
            }

            let size = vec2(ui.available_width(), 24.0);
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            let focused = ui.memory(|m| m.has_focus(bar_editor_id()));
            ui.painter().rect_filled(rect, 5, p.editor);
            ui.painter().rect_stroke(
                rect,
                5,
                Stroke::new(1.0, if focused { p.accent } else { p.divider }),
                StrokeKind::Inside,
            );
            let inner = rect.shrink2(vec2(8.0, 2.0));
            if self.edit.is_some() {
                self.editor(ui, inner, bar_editor_id(), true);
            } else {
                let (row, col) = self.sel.anchor;
                let mut text = self.wb.input_text(self.sheet, row, col);
                let field = egui::TextEdit::singleline(&mut text)
                    .id(bar_editor_id())
                    .frame(egui::Frame::NONE)
                    .font(FontId::proportional(13.0))
                    .text_color(p.text)
                    .margin(egui::Margin::ZERO)
                    .desired_width(inner.width())
                    .lock_focus(true);
                let out = ui
                    .scope_builder(
                        UiBuilder::new()
                            .max_rect(inner)
                            .layout(Layout::left_to_right(Align::Center)),
                        |ui| field.show(ui),
                    )
                    .inner;
                if out.response.gained_focus() || out.response.changed() {
                    let caret = out
                        .cursor_range
                        .map(|r| r.primary.index.0)
                        .unwrap_or_else(|| text.chars().count());
                    self.edit = Some(Edit {
                        text,
                        row,
                        col,
                        in_bar: true,
                        fresh: false,
                        focus_pending: false,
                        caret,
                        point: None,
                        point_anchor: None,
                        suggestion: 0,
                        set_caret: None,
                    });
                }
            }
        });
    }

    /// Jumps to the cell, range or name typed into the name box.
    fn go_to(&mut self, ctx: &egui::Context) {
        let typed = self.name_text.trim().to_string();
        let (sheet_part, cell_part) = match typed.rsplit_once('!') {
            Some((s, c)) => (Some(s.trim_matches('\'').to_string()), c.to_string()),
            None => (None, typed.clone()),
        };
        let mut sheet = self.sheet;
        if let Some(name) = sheet_part {
            match self.wb.sheet_index(&name) {
                Some(i) => sheet = i,
                None => {
                    self.complain(ctx, format!("There is no sheet called \"{name}\"."));
                    return;
                }
            }
        }
        let area = parse_area(&cell_part).or_else(|| {
            let id = self.wb.sheet(sheet).id();
            self.wb.resolve_reference(&typed, id).map(|a| {
                if let Some(i) = self.wb.index_of(a.sheet) {
                    sheet = i;
                }
                (a.r1, a.c1, a.r2, a.c2)
            })
        });
        match area {
            Some((r1, c1, r2, c2)) => {
                self.sheet = sheet;
                self.sel = Selection {
                    anchor: (r1, c1),
                    cursor: (r2, c2),
                };
                self.top = self.top.min(r1);
                self.left = self.left.min(c1);
                self.reveal(r1, c1);
                self.want_grid_focus = true;
            }
            None => self.complain(
                ctx,
                format!("\"{typed}\" is not a cell, a range or a name."),
            ),
        }
    }

    /// Function suggestions, or the signature of the function being
    /// filled in, shown just under the editor.
    pub fn suggestion_popup(&mut self, ctx: &egui::Context) {
        let p = self.palette;
        let Some(rect) = self.editor_rect.take() else {
            return;
        };
        let Some(edit) = &self.edit else {
            return;
        };
        let offered = word_before(&edit.text, edit.caret)
            .map(|(_, prefix)| suggestions(&prefix))
            .unwrap_or_default();
        let hint = if offered.is_empty() {
            enclosing_function(&edit.text, edit.caret)
        } else {
            None
        };
        if offered.is_empty() && hint.is_none() {
            return;
        }
        let chosen = edit.suggestion.min(offered.len().saturating_sub(1));
        let mut picked = None;
        egui::Area::new(Id::unique("calx-suggestions"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos2(rect.left() - 4.0, rect.bottom() + 5.0))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_max_width(460.0);
                    if let Some(f) = hint {
                        ui.label(RichText::new(f.signature).monospace().color(p.text));
                        ui.label(RichText::new(f.summary).color(p.muted));
                        return;
                    }
                    for (i, f) in offered.iter().enumerate() {
                        let name = if i == chosen {
                            RichText::new(f.name).monospace().strong().color(p.accent)
                        } else {
                            RichText::new(f.name).monospace().color(p.text)
                        };
                        ui.horizontal(|ui| {
                            if ui.add(egui::Button::new(name).frame(false)).clicked() {
                                picked = Some(i);
                            }
                            ui.label(RichText::new(f.summary).color(p.muted));
                        });
                    }
                    ui.label(RichText::new("Tab to insert").small().color(p.muted));
                });
            });
        if let Some(i) = picked {
            if let Some(e) = self.edit.as_mut() {
                e.suggestion = i;
            }
            self.accept_suggestion();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_word_being_typed() {
        assert_eq!(word_before("=SU", 3), Some((1, "SU".to_string())));
        assert_eq!(word_before("=A1+rou", 7), Some((4, "ROU".to_string())));
        assert_eq!(word_before("=\"su", 4), None, "inside quotes");
        assert_eq!(word_before("hello", 5), None, "not a formula");
        assert_eq!(word_before("=1+", 3), None);
        assert_eq!(
            word_before("=SUM", 2),
            None,
            "the caret is in the middle of a name"
        );
    }

    #[test]
    fn finds_the_function_around_the_caret() {
        assert_eq!(
            enclosing_function("=ROUND(A1,", 10).map(|f| f.name),
            Some("ROUND")
        );
        assert_eq!(
            enclosing_function("=IF(SUM(A1:A3)>1,", 17).map(|f| f.name),
            Some("IF")
        );
        assert_eq!(
            enclosing_function("=IF(SUM(A1", 10).map(|f| f.name),
            Some("SUM")
        );
        assert_eq!(enclosing_function("=(1+", 4).map(|f| f.name), None);
        assert_eq!(
            enclosing_function("=LEN(\"(\"", 8).map(|f| f.name),
            Some("LEN")
        );
    }

    #[test]
    fn closes_parentheses() {
        assert_eq!(close_parens("=SUM(A1:A3"), "=SUM(A1:A3)");
        assert_eq!(close_parens("=IF(A1>0,SUM(B1:B3"), "=IF(A1>0,SUM(B1:B3))");
        assert_eq!(close_parens("=LEN(\"(\")"), "=LEN(\"(\")");
        assert_eq!(close_parens("=1+2"), "=1+2");
    }

    #[test]
    fn suggests_by_prefix() {
        let names: Vec<&str> = suggestions("VLO").iter().map(|f| f.name).collect();
        assert_eq!(names, ["VLOOKUP"]);
        assert!(suggestions("SUM").iter().any(|f| f.name == "SUMIF"));
        assert!(
            suggestions("SUM").iter().all(|f| f.name != "SUM"),
            "an exact match needs no suggestion"
        );
    }
}
