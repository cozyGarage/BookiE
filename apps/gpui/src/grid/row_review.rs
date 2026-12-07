use gpui::{Context, Div, Window};
use gpui_kit::component::Disableable as _;

use crate::surfaces::{segment, segmented};
use crate::{GridView, Tab, Theme};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum EditSendMode {
    #[default]
    Classic,
    Draft,
    Row,
}

impl GridView {
    pub(crate) fn edit_send_mode_available(&self, cx: &gpui::App) -> bool {
        matches!(self.tabs.current(), Tab::Table(table) if *table == self.catalog.grid_table)
            && !self.grid_is_query
            && self.grid(cx).compare.is_none()
            && self.can_save_edits(cx)
    }

    fn row_review_active(&self, cx: &gpui::App) -> bool {
        self.cell_edit(cx).send_mode == EditSendMode::Row && self.edit_send_mode_available(cx)
    }

    fn can_change_edit_send_mode(&self, cx: &gpui::App) -> bool {
        self.cell_edit(cx).active.is_none()
            && self.cell_edit(cx).edits.is_empty()
            && self.save.pending.is_none()
            && !self.save.busy
            && !self.form_open()
    }

    pub(crate) fn edit_send_mode_control(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        if !self.edit_send_mode_available(cx) {
            return None;
        }
        let options = [
            (EditSendMode::Classic, "Classic", "Review changes when you choose Save"),
            (EditSendMode::Draft, "Draft", "Queue changes for review across tabs"),
            (EditSendMode::Row, "Row", "Review changes when leaving an edited row"),
        ];
        let enabled = self.can_change_edit_send_mode(cx);
        Some(segmented(
            options.into_iter().map(|(mode, label, tooltip)| {
                segment(
                    ("grid-edit-mode", mode as usize),
                    label,
                    self.cell_edit(cx).send_mode == mode,
                    theme,
                )
                .tooltip(if enabled {
                    tooltip
                } else {
                    "Resolve pending edits before changing modes"
                })
                .disabled(!enabled)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.edit_send_mode_available(cx)
                        && this.can_change_edit_send_mode(cx)
                        && this.cell_edit(cx).send_mode != mode
                    {
                        this.update_cell_edit(cx, |edit| edit.send_mode = mode);
                        this.reset_edit_history(cx);
                        this.update_cell_edit(cx, |edit| edit.choice_request = edit.choice_request.wrapping_add(1));
                        cx.notify();
                    }
                }))
            }),
            theme,
        ))
    }

    pub(crate) fn request_close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index != self.tabs.active || !self.review_before_leaving_table_row(None, window, cx) {
            self.close_tab(index, cx);
        }
    }

    pub(crate) fn review_before_selecting(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let target = self.source_row(self.base(cx) + row as u64, cx);
        self.review_before_leaving_table_row(Some(target), window, cx)
    }

    pub(crate) fn review_before_leaving_table_row(
        &mut self,
        target: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.row_review_active(cx)
            && self
                .cell_edit(cx)
                .active
                .as_ref()
                .is_some_and(|active| Some(active.row) != target)
        {
            self.commit_edit(window, cx);
        }
        self.review_staged_row(target, cx)
    }

    pub(crate) fn review_staged_row(&mut self, target: Option<u64>, cx: &mut Context<Self>) -> bool {
        if !self.row_review_active(cx) {
            return false;
        }
        if self
            .cell_edit(cx)
            .active
            .as_ref()
            .is_some_and(|active| Some(active.row) != target)
        {
            cx.notify();
            return true;
        }
        if !self.cell_edit(cx).edits.keys().any(|&(row, _)| Some(row) != target) {
            let previous = self
                .grid(cx)
                .cell_cursor
                .map(|cursor| self.source_row(self.base(cx) + cursor.row as u64, cx));
            if previous != target {
                self.update_cell_edit(cx, |edit| edit.choice_request = edit.choice_request.wrapping_add(1));
            }
            return false;
        }
        if !self.save.in_flight() {
            self.request_save(cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn can_stage_rows(&mut self, rows: impl IntoIterator<Item = u64>, cx: &mut Context<Self>) -> bool {
        if !self.can_edit_draft_table(cx) {
            return false;
        }
        if !self.row_review_active(cx) {
            return true;
        }
        let mut rows = rows.into_iter();
        let owner = self.cell_edit(cx).edits.keys().next().map(|&(row, _)| row);
        if let Some(row) = owner.or_else(|| rows.next())
            && rows.any(|candidate| candidate != row)
        {
            self.status = "Row mode stages one row at a time. Use Classic for changes across rows".into();
            cx.notify();
            return false;
        }
        true
    }
}
