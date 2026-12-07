use std::collections::HashMap;

use bookie_gpui::edit::{is_editable, parse_edit};
use bookie_gpui::model::{Cell, CellText};
use bookie_results::value_exact::exact_equal;
use gpui::{Context, Focusable, Window};

use crate::GridView;
use crate::text_input::InputEvent;

pub type Edits = HashMap<(u64, usize), Cell>;

pub struct Editing {
    pub row: u64,
    pub column: usize,
    pub kind: &'static str,
    pub binary_mode: Option<crate::binary_mode::BinaryMode>,
    pub full_value: bool,
    pub original: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditMode {
    Choice,
    Inline,
    Full,
}

const MAX_FULL_VALUE_EDIT_BYTES: usize = 1024 * 1024;

pub(crate) const LONG_LINE_BYTES: usize = 4096;

fn exceeds_full_value_editor_limit(cell: &Cell, mode: crate::binary_mode::BinaryMode) -> bool {
    match cell {
        Cell::Text(text) | Cell::JsonText(text) => text.len() > MAX_FULL_VALUE_EDIT_BYTES,
        Cell::Json(value) => bookie_gpui::preview::bounded_json(value, MAX_FULL_VALUE_EDIT_BYTES, false).1,
        Cell::Bytes(bytes) => crate::binary_mode::edit_text_len(bytes.len(), mode) > MAX_FULL_VALUE_EDIT_BYTES,
        _ => false,
    }
}

impl GridView {
    pub(crate) fn apply_active_cell_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_edit(window, cx);
    }

    pub(crate) fn cancel_active_cell_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stop_edit(window, cx);
    }

    pub fn on_editor_event(&mut self, event: &InputEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            InputEvent::Submit => self.commit_edit(window, cx),
            InputEvent::Cancel => self.stop_edit(window, cx),
            InputEvent::Changed => {}
        }
    }

    fn stop_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.update_cell_edit(cx, |edit| edit.active = None);
        self.cell_edit(cx).editor.clone().update(cx, |editor, cx| {
            editor.set_text_align(gpui::TextAlign::Left, cx);
        });
        self.focus_grid(window, cx);
        cx.notify();
    }

    pub(crate) fn commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editing) = self.cell_edit(cx).active.as_ref() else {
            return;
        };
        if self.save.in_flight() {
            self.status = "Save or cancel the review before editing more cells".into();
            cx.notify();
            return;
        }
        let full_value = editing.full_value;
        let text = if full_value {
            self.cell_edit(cx).value_editor.read(cx).value().to_string()
        } else {
            self.cell_edit(cx).editor.read(cx).content().to_string()
        };
        if full_value && text.len() > MAX_FULL_VALUE_EDIT_BYTES {
            self.status = "This value exceeds the 1 MiB full-value editor limit".into();
            cx.notify();
            return;
        }
        if text == editing.original {
            self.stop_edit(window, cx);
            return;
        }
        let parsed = editing.binary_mode.map_or_else(
            || parse_edit(editing.kind, &text),
            |mode| crate::binary_mode::parse_edit(&text, mode),
        );
        match parsed {
            Ok(cell) => {
                let key = (editing.row, editing.column);
                if exact_equal(&self.cell_at(key.0, key.1, cx), &cell) {
                    self.stop_edit(window, cx);
                    return;
                }
                self.record_edit(key, cell, cx);
                self.edits_changed();
                self.status = self.pending_edit_status(cx);
                self.stop_edit(window, cx);
            }
            Err(reason) => {
                self.status = format!("Not applied: {reason}");
                cx.notify();
            }
        }
    }

    pub(crate) fn save_hint(&self, verb: &str) -> String {
        self.action_shortcut("save-changes").map_or_else(
            || format!("use Save changes to {verb}"),
            |keys| format!("press {keys} to {verb}"),
        )
    }

    pub(crate) fn pending_edit_status(&self, cx: &gpui::App) -> String {
        let count = self.cell_edit(cx).edits.len();
        if count == 0 {
            "No pending changes".into()
        } else if self.can_save_edits(cx) {
            format!(
                "{} pending; {}",
                bookie_gpui::messages::plural(count, "change", "changes"),
                self.save_hint("save")
            )
        } else if let Some(refusal) = self.view_edit_refusal(cx) {
            format!("{refusal}; {count} edited here only, nothing is saved")
        } else {
            format!("{count} edited in this view only; nothing is saved")
        }
    }

    pub fn start_edit(&mut self, row: u64, column: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.start_edit_mode(row, column, EditMode::Choice, window, cx);
    }

    pub(crate) fn toggle_value_wrap(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wrap = !self.cell_edit(cx).value_wrap;
        self.update_cell_edit(cx, |edit| edit.value_wrap = wrap);
        self.cell_edit(cx)
            .value_editor
            .clone()
            .update(cx, |editor, cx| editor.set_soft_wrap(wrap, window, cx));
        cx.notify();
    }

    pub(crate) fn open_value_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cursor) = self.grid(cx).cell_cursor else {
            return;
        };
        let source = self.source_row(self.base(cx) + cursor.row as u64, cx);
        self.start_edit_mode(source, cursor.column, EditMode::Full, window, cx);
    }

    pub(crate) fn start_edit_mode(
        &mut self,
        row: u64,
        column: usize,
        mode: EditMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.cell_edit(cx).active.as_ref().is_some_and(|editing| {
            editing.row == row && editing.column == column && (mode != EditMode::Full || editing.full_value)
        }) {
            return;
        }
        if self.cell_edit(cx).active.is_some() {
            self.commit_edit(window, cx);
            if self.cell_edit(cx).active.is_some() {
                return;
            }
        }
        if !self.can_edit_draft_table(cx) || self.review_staged_row(Some(row), cx) {
            return;
        }
        self.update_cell_edit(cx, |edit| edit.choice_request = edit.choice_request.wrapping_add(1));
        if self.form_open() {
            self.status = "Finish or cancel the open form before editing cells".into();
            cx.notify();
            return;
        }
        if self.save.in_flight() {
            self.status = "Save or cancel the review before editing more cells".into();
            cx.notify();
            return;
        }
        if !self.grid(cx).source.editable() {
            self.status = "This cell cannot be edited".into();
            cx.notify();
            return;
        }
        if !self.grid(cx).source.update_column_not_denied(column) {
            self.status = format!(
                "The current database role cannot update column {}",
                self.grid(cx)
                    .source
                    .columns()
                    .get(column)
                    .map_or("?", |meta| meta.name.as_str())
            );
            cx.notify();
            return;
        }
        if self
            .cell_ref_at(row, column, cx)
            .is_some_and(|cell| exceeds_full_value_editor_limit(cell, self.binary_mode_for_column(column, cx)))
        {
            self.status = "This value exceeds the 1 MiB full-value editor limit".into();
            cx.notify();
            return;
        }
        let cell = self.cell_at(row, column, cx);
        let allowed = if self.live.is_some() {
            !matches!(cell, Cell::Undecodable(_) | Cell::TextBytes(_))
        } else {
            is_editable(column, &cell)
        };
        if !allowed {
            self.status = "This cell cannot be edited".into();
            cx.notify();
            return;
        }
        if mode == EditMode::Choice && self.live.is_some() && self.begin_choice_edit(row, column, &cell, window, cx) {
            return;
        }
        let binary_mode = matches!(cell, Cell::Bytes(_)).then(|| self.binary_mode_for_column(column, cx));
        if let (Cell::Bytes(bytes), Some(mode)) = (&cell, binary_mode)
            && crate::binary_mode::edit_text_len(bytes.len(), mode) > MAX_FULL_VALUE_EDIT_BYTES
        {
            self.status = "This value exceeds the 1 MiB full-value editor limit".into();
            cx.notify();
            return;
        }
        let text = if matches!(cell, Cell::Null) {
            String::new()
        } else if let (Cell::Bytes(bytes), Some(mode)) = (&cell, binary_mode) {
            match crate::binary_mode::edit_text(bytes, mode) {
                Ok(text) => text,
                Err(reason) => {
                    self.status = reason.into();
                    cx.notify();
                    return;
                }
            }
        } else {
            cell.display()
        };
        let full_value = matches!(
            cell,
            Cell::Text(_) | Cell::JsonText(_) | Cell::Json(_) | Cell::Bytes(_) | Cell::Null
        ) && (mode == EditMode::Full
            || matches!(cell, Cell::JsonText(_) | Cell::Json(_))
            || text.len() > 512
            || text.contains(['\n', '\r', '\t', '\0']));
        if full_value && text.len() > MAX_FULL_VALUE_EDIT_BYTES {
            self.status = "This value exceeds the 1 MiB full-value editor limit".into();
            cx.notify();
            return;
        }
        let is_numeric = crate::right_aligned(
            self.grid(cx).source.columns().get(column).is_some_and(|c| c.numeric),
            &cell,
        );
        self.update_cell_edit(cx, |edit| {
            edit.active = Some(Editing {
                row,
                column,
                kind: cell.kind(),
                binary_mode,
                full_value,
                original: text.clone(),
            })
        });
        if full_value {
            let wrap = text.split(['\n', '\r']).all(|line| line.len() <= LONG_LINE_BYTES);
            self.update_cell_edit(cx, |edit| edit.value_wrap = wrap);
            self.cell_edit(cx).value_editor.clone().update(cx, |editor, cx| {
                editor.set_soft_wrap(wrap, window, cx);
                editor.set_value(&text, window, cx);
            });
            window.focus(&self.cell_edit(cx).value_editor.read(cx).focus_handle(cx), cx);
        } else {
            self.cell_edit(cx).editor.clone().update(cx, |editor, cx| {
                editor.set_text_align(
                    if is_numeric {
                        gpui::TextAlign::Right
                    } else {
                        gpui::TextAlign::Left
                    },
                    cx,
                );
                editor.set_content(&text, cx);
            });
            window.focus(&self.cell_edit(cx).editor.read(cx).focus_handle(cx), cx);
        }
        cx.notify();
    }

    pub fn cell_at(&self, row: u64, column: usize, cx: &gpui::App) -> Cell {
        self.cell_edit(cx)
            .edits
            .get(&(row, column))
            .cloned()
            .unwrap_or_else(|| self.grid(cx).source.row(row).swap_remove(column))
    }

    pub(crate) fn cell_ref_at<'a>(&'a self, row: u64, column: usize, cx: &'a gpui::App) -> Option<&'a Cell> {
        self.cell_edit(cx)
            .edits
            .get(&(row, column))
            .or_else(|| self.grid(cx).source.row_ref(row).and_then(|cells| cells.get(column)))
    }

    pub(crate) fn edit_clicked_row(
        &mut self,
        row: usize,
        clicked_column: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.grid(cx).compare.is_some()
            || row >= self.visible_count(cx)
            || self.review_before_selecting(row, window, cx)
        {
            return;
        }
        let column = clicked_column.unwrap_or_else(|| self.grid(cx).cell_cursor.map_or(0, |cursor| cursor.column));
        let source = self.source_row(self.base(cx) + row as u64, cx);
        self.update_grid(cx, |grid| {
            grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row, column })
        });
        self.start_edit(source, column, window, cx);
    }
}
