use bookie_app_services::set_cells::MAX_SET_CELLS;
use bookie_gpui::edit::{is_editable, parse_edit};
use bookie_gpui::model::{Cell, CellText};
use bookie_results::value_exact::exact_equal;

use crate::surfaces::{ButtonKind, button, task_bar};
use crate::*;

#[derive(Default)]
pub(crate) struct SetCellsState {
    pub open: bool,
    pub input: Option<Entity<TextInput>>,
    pub focus: bool,
}

pub(crate) fn staged_values(
    cells: &[(u64, Cell)],
    text: Option<&str>,
    nullable: Option<bool>,
) -> Result<Vec<(u64, Cell)>, String> {
    if cells.is_empty() {
        return Err("No cells are selected".into());
    }
    if cells.len() > MAX_SET_CELLS {
        return Err("That is too many cells to set at once".into());
    }
    if text.is_none() && nullable == Some(false) {
        return Err("this column does not accept NULL".into());
    }
    let mut staged = Vec::new();
    for (row, current) in cells {
        let value = match text {
            None => Cell::Null,
            Some(text) => parse_edit(current.kind(), text)?,
        };
        if !exact_equal(&value, current) {
            staged.push((*row, value));
        }
    }
    Ok(staged)
}

impl GridView {
    pub(crate) fn set_cells_enabled(&self, cx: &App) -> bool {
        !self.cell_edit(cx).set.open
            && self.grid(cx).selection.is_some()
            && self
                .grid(cx)
                .cell_cursor
                .is_some_and(|cursor| self.grid(cx).source.update_column_not_denied(cursor.column))
            && self.grid(cx).source.editable()
            && self.grid(cx).compare.is_none()
    }

    pub(crate) fn focus_set_cells_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.cell_edit(cx).set.focus {
            return;
        }
        self.update_cell_edit(cx, |edit| edit.set.focus = false);
        if let Some(input) = &self.cell_edit(cx).set.input {
            window.focus(&input.read(cx).focus_handle(cx), cx);
        }
    }

    pub(crate) fn close_set_cells_bar(&mut self, cx: &mut App) {
        self.update_cell_edit(cx, |edit| edit.set.open = false);
    }

    pub(crate) fn open_set_cells_bar(&mut self, cx: &mut Context<Self>) {
        if !self.set_cells_enabled(cx) || self.form_open() || self.save.in_flight() {
            return;
        }
        let input = match self.cell_edit(cx).set.input.clone() {
            Some(input) => input,
            None => {
                let input = cx.new(|cx| TextInput::new("Value for the active column of every selected row", cx));
                cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Submit) {
                        this.apply_set_cells(false, cx);
                    }
                })
                .detach();
                input
            }
        };
        input.update(cx, |input, cx| input.set_content("", cx));
        self.update_cell_edit(cx, |edit| {
            edit.set.input = Some(input);
            edit.set.open = true;
            edit.set.focus = true;
        });
        self.status = "Type the value to set on the selected rows".into();
        cx.notify();
    }

    fn set_cells_targets(&self, cx: &App) -> Option<Vec<(u64, Cell)>> {
        let selection = self.grid(cx).selection?;
        let column = self.grid(cx).cell_cursor?.column;
        let cells = (selection.first()..=selection.last())
            .map(|index| {
                let source = self.source_row(index, cx);
                (source, self.cell_at(source, column, cx))
            })
            .collect::<Vec<_>>();
        let allowed = |cell: &Cell| {
            if !self.grid(cx).source.update_column_not_denied(column) {
                false
            } else if self.live.is_some() {
                !matches!(cell, Cell::Undecodable(_))
            } else {
                is_editable(column, cell)
            }
        };
        cells.iter().all(|(_, cell)| allowed(cell)).then_some(cells)
    }

    pub(crate) fn apply_set_cells(&mut self, null: bool, cx: &mut Context<Self>) {
        let Some(input) = self
            .cell_edit(cx)
            .set
            .input
            .clone()
            .filter(|_| self.cell_edit(cx).set.open)
        else {
            return;
        };
        let Some(column) = self.grid(cx).cell_cursor.map(|cursor| cursor.column) else {
            return;
        };
        let Some(targets) = self.set_cells_targets(cx) else {
            self.status = "A selected cell cannot be edited, so no cells were changed".into();
            cx.notify();
            return;
        };
        let typed = input.read(cx).content().to_string();
        match staged_values(
            &targets,
            (!null).then_some(typed.as_str()),
            self.grid(cx).source.column_nullable(column),
        ) {
            Ok(staged) if staged.is_empty() => self.status = "Every selected cell already has that value".into(),
            Ok(staged) => {
                if !self.can_stage_rows(staged.iter().map(|(row, _)| *row), cx) {
                    return;
                }
                let count = staged.len();
                for (row, value) in staged {
                    self.record_edit((row, column), value, cx);
                }
                self.edits_changed();
                self.close_set_cells_bar(cx);
                self.status = if self.cell_edit(cx).edits.is_empty() {
                    "No pending changes".into()
                } else {
                    format!(
                        "{} set; review and save to apply",
                        bookie_gpui::messages::plural(count, "cell", "cells")
                    )
                };
            }
            Err(reason) => self.report_error(format!("No cells were changed: {reason}")),
        }
        cx.notify();
    }

    pub(crate) fn set_cells_bar(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let input = self.cell_edit(cx).set.input.clone()?;
        if !self.cell_edit(cx).set.open {
            return None;
        }
        let rows = self.grid(cx).selection.map_or(0, |selection| selection.count());
        let title = format!(
            "Set {}",
            bookie_gpui::messages::plural(rows, "selected row", "selected rows")
        );
        Some(
            task_bar(title, theme)
                .child(div().flex_1().min_w_0().child(input))
                .child(
                    button(ButtonKind::Ghost, "apply-set-null", "Set NULL", theme)
                        .on_click(cx.listener(|this, _, _, cx| this.apply_set_cells(true, cx))),
                )
                .child(
                    button(ButtonKind::Primary, "apply-set-cells", "Set value", theme)
                        .on_click(cx.listener(|this, _, _, cx| this.apply_set_cells(false, cx))),
                )
                .child(
                    button(ButtonKind::Ghost, "cancel-set-cells", "Cancel", theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.close_set_cells_bar(cx);
                            cx.notify();
                        },
                    )),
                ),
        )
    }
}

#[cfg(test)]
#[path = "set_cells_ui_tests.rs"]
mod tests;
