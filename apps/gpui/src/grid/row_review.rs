use gpui::{Context, InteractiveElement, Window};
use gpui_component::Disableable as _;
use gpui_kit::component::button::Button;

use crate::surfaces::{ButtonKind, compact_button};
use crate::{GridView, Tab, Theme};

impl GridView {
    fn row_review_available(&self) -> bool {
        matches!(self.tabs.current(), Tab::Table(table) if *table == self.catalog.grid_table)
            && !self.grid_is_query
            && self.compare.is_none()
            && self.can_save_edits()
    }

    fn row_review_active(&self) -> bool {
        self.cell_edit.row_review && self.row_review_available()
    }

    fn can_change_row_review(&self) -> bool {
        self.cell_edit.active.is_none()
            && self.cell_edit.edits.is_empty()
            && self.save.pending.is_none()
            && !self.save.busy
            && !self.form_open()
    }

    pub(crate) fn row_review_button(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Button> {
        if !self.row_review_available() {
            return None;
        }
        let (label, tooltip) = if self.cell_edit.row_review {
            (
                "Edit: Row",
                "Review changes when leaving an edited row. Switch to Classic.",
            )
        } else {
            ("Edit: Classic", "Review changes when you choose Save. Switch to Row.")
        };
        let enabled = self.can_change_row_review();
        Some(
            compact_button(ButtonKind::Ghost, "row-edit-mode", label, theme)
                .debug_selector(|| "row-edit-mode".into())
                .tooltip(if enabled {
                    tooltip
                } else {
                    "Resolve pending edits before changing modes"
                })
                .disabled(!enabled)
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.row_review_available() && this.can_change_row_review() {
                        this.cell_edit.row_review = !this.cell_edit.row_review;
                        this.reset_edit_history();
                        this.cell_edit.choice_request = this.cell_edit.choice_request.wrapping_add(1);
                        cx.notify();
                    }
                })),
        )
    }

    pub(crate) fn request_close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index != self.tabs.active || !self.review_before_leaving_table_row(None, window, cx) {
            self.close_tab(index, cx);
        }
    }

    pub(crate) fn review_before_selecting(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let target = self.source_row(self.base() + row as u64);
        self.review_before_leaving_table_row(Some(target), window, cx)
    }

    pub(crate) fn review_before_leaving_table_row(
        &mut self,
        target: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.row_review_active()
            && self
                .cell_edit
                .active
                .as_ref()
                .is_some_and(|active| Some(active.row) != target)
        {
            self.commit_edit(window, cx);
        }
        self.review_staged_row(target, cx)
    }

    pub(crate) fn review_staged_row(&mut self, target: Option<u64>, cx: &mut Context<Self>) -> bool {
        if !self.row_review_active() {
            return false;
        }
        if self
            .cell_edit
            .active
            .as_ref()
            .is_some_and(|active| Some(active.row) != target)
        {
            cx.notify();
            return true;
        }
        if !self.cell_edit.edits.keys().any(|&(row, _)| Some(row) != target) {
            let previous = self
                .cell_cursor
                .map(|cursor| self.source_row(self.base() + cursor.row as u64));
            if previous != target {
                self.cell_edit.choice_request = self.cell_edit.choice_request.wrapping_add(1);
            }
            return false;
        }
        if !self.save.busy && self.save.pending.is_none() {
            self.request_save(cx);
        }
        cx.notify();
        true
    }

    pub(crate) fn can_stage_rows(&mut self, rows: impl IntoIterator<Item = u64>, cx: &mut Context<Self>) -> bool {
        if !self.row_review_active() {
            return true;
        }
        let mut rows = rows.into_iter();
        let owner = self.cell_edit.edits.keys().next().map(|&(row, _)| row);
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
