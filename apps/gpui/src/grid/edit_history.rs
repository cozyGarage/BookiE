use crate::*;

#[derive(Clone)]
pub(crate) struct EditOp {
    pub key: (u64, usize),
    pub before: Option<Cell>,
    pub after: Option<Cell>,
    weight: usize,
}

const MAX_UNDO_OPS: usize = 200;
const MAX_UNDO_BYTES: usize = 4 * 1024 * 1024;
const SMALL_CELL_BYTES: usize = 64;

fn cell_weight(cell: &Cell) -> usize {
    match cell {
        Cell::Text(text) | Cell::JsonText(text) => text.len(),
        Cell::Bytes(bytes) | Cell::TextBytes(bytes) => bytes.len(),
        Cell::Json(value) => value.to_string().len(),
        _ => SMALL_CELL_BYTES,
    }
}

impl GridView {
    pub(crate) fn record_edit(&mut self, key: (u64, usize), after: Cell, cx: &mut App) {
        let unchanged = self.grid(cx).source.row_ref(key.0).map_or_else(
            || {
                self.grid(cx)
                    .source
                    .row(key.0)
                    .get(key.1)
                    .is_some_and(|cell| bookie_results::value_exact::exact_equal(cell, &after))
            },
            |row| {
                row.get(key.1)
                    .is_some_and(|cell| bookie_results::value_exact::exact_equal(cell, &after))
            },
        );
        let after = (!unchanged).then_some(after);
        let before = self.update_cell_edit(cx, |edit| edit.edits.remove(&key));
        if let Some(cell) = &after {
            self.update_cell_edit(cx, |edit| edit.edits.insert(key, cell.clone()));
        }
        let weight = before.as_ref().map_or(0, cell_weight) + after.as_ref().map_or(0, cell_weight);
        self.update_cell_edit(cx, |edit| {
            edit.undo.push(EditOp {
                key,
                before,
                after,
                weight,
            })
        });
        self.update_cell_edit(cx, |edit| edit.redo.clear());
        self.trim_undo_history(cx);
    }

    fn trim_undo_history(&mut self, cx: &mut App) {
        let mut bytes: usize = self.cell_edit(cx).undo.iter().map(|op| op.weight).sum();
        while self.cell_edit(cx).undo.len() > 1
            && (self.cell_edit(cx).undo.len() > MAX_UNDO_OPS || bytes > MAX_UNDO_BYTES)
        {
            bytes -= self.update_cell_edit(cx, |edit| edit.undo.remove(0).weight);
        }
    }

    pub(crate) fn reset_edit_history(&mut self, cx: &mut App) {
        Self::reset_pane_history(&self.active_pane(cx), cx);
    }

    pub(crate) fn reset_all_edit_history(&mut self, cx: &mut App) {
        for pane in self.panes(cx).collect::<Vec<_>>() {
            Self::reset_pane_history(&pane, cx);
        }
    }

    pub(crate) fn reset_pane_history(pane: &Entity<crate::grid::grid_pane::GridPane>, cx: &mut App) {
        pane.update(cx, |pane, _| {
            pane.cell_edit.undo.clear();
            pane.cell_edit.redo.clear();
        });
    }

    pub(crate) fn clear_edits(&self, cx: &mut App) {
        for pane in self.panes(cx) {
            pane.update(cx, |pane, _| pane.cell_edit.edits.clear());
        }
    }

    pub(crate) fn can_undo_edit(&self, cx: &App) -> bool {
        !self.cell_edit(cx).undo.is_empty() && !self.save.in_flight()
    }

    pub(crate) fn can_redo_edit(&self, cx: &App) -> bool {
        !self.cell_edit(cx).redo.is_empty() && !self.save.in_flight()
    }

    pub(crate) fn undo_edit(&mut self, cx: &mut Context<Self>) {
        if self.save.in_flight() {
            self.status = "Save or cancel the review before undoing".into();
            return;
        }
        if let Some(row) = self.cell_edit(cx).undo.last().map(|op| op.key.0)
            && !self.can_stage_rows([row], cx)
        {
            return;
        }
        let Some(op) = self.update_cell_edit(cx, |edit| edit.undo.pop()) else {
            self.status = "Nothing to undo".into();
            return;
        };
        self.set_staged(op.key, op.before.clone(), cx);
        self.update_cell_edit(cx, |edit| edit.redo.push(op));
        self.edits_changed();
        self.status = "Undid an edit".into();
        cx.notify();
    }

    pub(crate) fn redo_edit(&mut self, cx: &mut Context<Self>) {
        if self.save.in_flight() {
            self.status = "Save or cancel the review before redoing".into();
            return;
        }
        if let Some(row) = self.cell_edit(cx).redo.last().map(|op| op.key.0)
            && !self.can_stage_rows([row], cx)
        {
            return;
        }
        let Some(op) = self.update_cell_edit(cx, |edit| edit.redo.pop()) else {
            self.status = "Nothing to redo".into();
            return;
        };
        self.set_staged(op.key, op.after.clone(), cx);
        self.update_cell_edit(cx, |edit| edit.undo.push(op));
        self.edits_changed();
        self.status = "Redid an edit".into();
        cx.notify();
    }

    fn set_staged(&mut self, key: (u64, usize), value: Option<Cell>, cx: &mut App) {
        match value {
            Some(cell) => {
                self.update_cell_edit(cx, |edit| edit.edits.insert(key, cell));
            }
            None => {
                self.update_cell_edit(cx, |edit| edit.edits.remove(&key));
            }
        }
    }
}
