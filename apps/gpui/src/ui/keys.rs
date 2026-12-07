use bookie_gpui::font_settings;
use bookie_gpui::keymap::{Chord, Command};
use bookie_results::grid_cursor::{Cursor, move_cursor};
use gpui::{App, Context, Focusable, KeyDownEvent, KeystrokeEvent, ScrollStrategy, Window};

use super::palette_actions::command_palette_row_for_selection;
use crate::palette_state::PaletteMode;
use crate::{GridView, Tab, palette_step};

impl GridView {
    pub(crate) fn intercept_key(&mut self, event: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let top = self.top_surface(cx);
        if self.ssh_secret_has_keyboard(cx) {
            if key == "escape" {
                self.surface_key(key, cx);
                cx.stop_propagation();
            }
            return;
        }
        if top.is_some_and(Surface::blocks_keys) {
            if key == "escape"
                || (key == "enter"
                    && (matches!(top, Some(Surface::TransactionConfirm | Surface::WhatsNew))
                        || top == Some(Surface::SaveReview)
                            && self.save.pending.as_ref().is_some_and(|pending| !pending.destructive)))
            {
                self.surface_key(key, cx);
                cx.stop_propagation();
            } else if !matches!(key, "tab" | "enter" | "space") {
                cx.stop_propagation();
            }
            return;
        }
        if key == "escape"
            && self
                .cell_edit(cx)
                .active
                .as_ref()
                .is_some_and(|editing| editing.full_value)
        {
            self.cancel_active_cell_edit(window, cx);
            cx.stop_propagation();
            return;
        }
        if self.record_shortcut_key(&event.keystroke, cx) {
            cx.stop_propagation();
            return;
        }
        if let Some(surface) = top {
            if self.surface_key(key, cx) {
                cx.stop_propagation();
            }
            if surface != Surface::Notifications || key == "escape" {
                return;
            }
        }
        if self.palette.open {
            if palette_navigation_key(key, event.keystroke.modifiers) {
                self.move_palette_selection(key, cx);
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }
        if key == "tab"
            && self.sql_input.read(cx).focus_handle(cx).is_focused(window)
            && self.move_sql_snippet_tab_stop(event.keystroke.modifiers.shift, cx)
        {
            cx.stop_propagation();
            return;
        }
        if key == "escape" && self.can_stop_query() && self.sql_input.read(cx).focus_handle(cx).is_focused(window) {
            self.stop_query();
            cx.stop_propagation();
            cx.notify();
            return;
        }
        self.intercept_grid_key(event, window, cx);
    }

    fn intercept_grid_key(&mut self, event: &KeystrokeEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        let control = control_modifier(modifiers);
        if !self.grid_key_ready(window, control || modifiers.alt, cx) {
            return;
        }
        let key = event.keystroke.key.as_str();
        if modifiers.shift && matches!(key, "up" | "down") {
            self.extend_selection_with_arrow(key, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let plain = !(modifiers.shift || control || modifiers.alt);
        if plain && self.cross_page_edge(key, cx) {
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn surface_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        match key {
            "escape" => self.close_top_surface(cx),
            "enter" => {
                let submitted = self.submit_top_surface(cx);
                cx.notify();
                submitted
            }
            _ => false,
        }
    }

    pub(crate) fn top_surface(&self, cx: &App) -> Option<Surface> {
        Surface::ORDER
            .iter()
            .copied()
            .find(|surface| self.surface_open(*surface, cx))
    }

    pub(crate) fn surface_open(&self, surface: Surface, cx: &App) -> bool {
        match surface {
            Surface::Approval => self.approval.current.is_some(),
            Surface::HostKey => self.host_key.current.is_some(),
            Surface::CloseConfirm => self.close_confirm,
            Surface::CancelProcess => self.cancel_confirm.is_some(),
            Surface::TransactionConfirm => self.transaction_confirm.is_some(),
            Surface::ReplaceQuery => self.replace_query_confirm.is_some(),
            Surface::DiscardDraft => self.discard_draft_confirm.is_some(),
            Surface::WhatsNew => self.whats_new.is_some(),
            Surface::DeleteConnection => self.connection_form.open && self.connection_form.confirm_delete,
            Surface::Notifications => self.notices.open,
            Surface::ConnectionForm => self.connection_form.open,
            Surface::SaveReview => self.save.pending.is_some(),
            Surface::Import => self.import.open,
            Surface::ExportFile => self.export.file.open,
            Surface::SchemaDiagram => self.search.diagram.open,
            Surface::Insert => self.insert.open,
            Surface::DataCompare => self.search.data_compare.open,
            Surface::Structure => self.structure.open,
            Surface::SetCells => self.cell_edit(cx).set.open,
            Surface::Replace => self.replace.open,
            Surface::Resolve => self.resolve.open,
            Surface::Backup => self.search.backup.open || self.search.backup.running.is_some(),
            Surface::SqlFile => self.search.sql_file.open,
            Surface::TablesExport => self.search.tables_export.open,
            Surface::ConnectionBundle => {
                self.connection_bundle.pending.is_some() || self.connection_bundle.encrypted.is_some()
            }
            Surface::StructureInfo => self.structure.info.is_some(),
            Surface::FilterRule => self.filters(cx).rule.open,
            Surface::SortBy => self.filters(cx).sort.open,
            Surface::ValueSearch => self.value_search.open && !matches!(self.tabs.current(), Tab::Query),
            Surface::DiagramDraft => self.diagram_draft_open(),
            Surface::SnapshotConfirm => self.snapshot_confirmation_open(),
        }
    }

    pub(crate) fn close_top_surface(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(surface) = self.top_surface(cx) else {
            return false;
        };
        self.close_surface(surface, cx);
        cx.notify();
        true
    }

    pub(crate) fn submit_top_surface(&mut self, cx: &mut Context<Self>) -> bool {
        self.top_surface(cx)
            .is_some_and(|surface| self.submit_surface(surface, cx))
    }

    fn close_surface(&mut self, surface: Surface, cx: &mut Context<Self>) {
        match surface {
            Surface::Approval => self.answer_approval(bookie_app_services::approval_prompt::ApprovalOutcome::Deny, cx),
            Surface::HostKey => self.answer_host_key(false, cx),
            Surface::CloseConfirm => self.keep_editing(cx),
            Surface::CancelProcess => self.keep_process_running(cx),
            Surface::TransactionConfirm => self.cancel_transaction_boundary(cx),
            Surface::ReplaceQuery => self.keep_query_editor(cx),
            Surface::DiscardDraft => self.keep_draft(cx),
            Surface::WhatsNew => self.close_whats_new(cx),
            Surface::DeleteConnection => self.cancel_delete_connection(cx),
            Surface::Notifications => self.close_notifications(cx),
            Surface::ConnectionForm => self.close_connection_dialog(cx),
            Surface::SaveReview => self.cancel_save(cx),
            Surface::Import => self.cancel_import_bar(cx),
            Surface::ExportFile => self.close_export_file_bar(),
            Surface::SchemaDiagram => self.close_schema_diagram_export(),
            Surface::Insert => self.cancel_insert_form(cx),
            Surface::DataCompare => self.close_data_compare(cx),
            Surface::Structure => self.cancel_structure_bar(cx),
            Surface::SetCells => self.close_set_cells_bar(cx),
            Surface::Replace => self.close_replace_bar(),
            Surface::Resolve => self.close_resolve_panel(),
            Surface::Backup => self.cancel_backup(),
            Surface::SqlFile => self.search.sql_file.open = false,
            Surface::TablesExport => self.search.tables_export.open = false,
            Surface::ConnectionBundle => self.cancel_connection_import(cx),
            Surface::StructureInfo => self.structure.info = None,
            Surface::FilterRule => self.update_filters(cx, |filters| filters.rule.open = false),
            Surface::SortBy => self.update_filters(cx, |filters| filters.sort.open = false),
            Surface::ValueSearch => self.value_search.open = false,
            Surface::DiagramDraft => {
                self.search.diagram.ddl = None;
                self.search.diagram.relationship = None;
            }
            Surface::SnapshotConfirm => self.cancel_snapshot_confirmation(),
        }
    }

    fn submit_surface(&mut self, surface: Surface, cx: &mut Context<Self>) -> bool {
        match surface {
            Surface::TransactionConfirm => self.confirm_transaction_boundary(cx),
            Surface::WhatsNew => self.close_whats_new(cx),
            Surface::SaveReview if self.save.pending.as_ref().is_some_and(|pending| !pending.destructive) => {
                self.confirm_save(cx)
            }
            Surface::Import => self.review_import(cx),
            Surface::ExportFile => self.write_export_file(cx),
            Surface::SchemaDiagram => self.write_schema_diagram(cx),
            Surface::Insert => self.review_insert(cx),
            Surface::Structure => self.review_structure(cx),
            Surface::SetCells => self.apply_set_cells(false, cx),
            Surface::Replace => self.apply_replace(cx),
            Surface::Backup if !self.search.backup.restore => self.start_backup_job(cx),
            Surface::SqlFile => self.run_sql_file(cx),
            Surface::TablesExport => self.start_tables_export(cx),
            Surface::ConnectionBundle if self.connection_bundle.pending.is_none() => self.unlock_connection_import(cx),
            Surface::FilterRule => self.run_filter_rule(cx),
            Surface::SortBy => self.apply_sort_dialog(cx),
            Surface::ValueSearch => self.run_value_search(cx),
            Surface::DiagramDraft => self.submit_diagram_draft(cx),
            Surface::Notifications | Surface::ConnectionForm | Surface::StructureInfo | Surface::SnapshotConfirm => {
                return false;
            }
            _ => {}
        }
        true
    }

    fn move_palette_selection(&mut self, key: &str, cx: &mut Context<Self>) {
        let (count, command_rows) = if self.palette.mode == PaletteMode::Commands {
            let (_, rows, count) = self.palette_command_display(cx);
            (count, Some(rows))
        } else {
            (self.palette_len(cx), None)
        };
        self.palette.index = self.palette.index.min(count.saturating_sub(1));
        self.palette.index = match key {
            "home" => 0,
            "end" => count.saturating_sub(1),
            "pageup" => self.palette.index.saturating_sub(10),
            "pagedown" => self.palette.index.saturating_add(10).min(count.saturating_sub(1)),
            _ => palette_step(self.palette.index, count, key == "down"),
        };
        if count > 0 {
            let row = command_rows.as_deref().map_or(self.palette.index, |rows| {
                command_palette_row_for_selection(rows, self.palette.index)
            });
            self.palette.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
        }
    }

    fn grid_key_ready(&self, window: &Window, blocked: bool, cx: &App) -> bool {
        !blocked
            && self.table_focus(cx).is_focused(window)
            && self.cell_edit(cx).active.is_none()
            && self.grid(cx).compare.is_none()
            && !self.continuous
            && !self.palette.open
            && self.tabs.shows_grid_for(&self.catalog.grid_table)
    }

    fn extend_selection_with_arrow(&mut self, key: &str, cx: &mut Context<Self>) {
        if let (None, Some(cursor)) = (self.grid(cx).selection, self.grid(cx).cell_cursor) {
            self.click_row(self.base(cx) + cursor.row as u64, false, cx);
        }
        let page = self.grid(cx).pager.page();
        if self.cross_page_edge(key, cx) {
            if self.grid(cx).pager.page() != page
                && let Some(cursor) = self.grid(cx).cell_cursor
            {
                self.click_row(self.base(cx) + cursor.row as u64, true, cx);
            }
            return;
        }
        let projection = self.table(cx).read(cx).delegate().clone_projection();
        let current = self.grid(cx).cell_cursor.map(|cursor| Cursor {
            row: cursor.row,
            column: projection.visible_index(cursor.column).unwrap_or(0),
        });
        let Some(mut next) = move_cursor(
            current,
            key,
            self.visible_count(cx),
            projection.len(),
            self.viewport_rows,
            false,
        ) else {
            return;
        };
        next.column = projection.source_index(next.column).unwrap_or(0);
        if self.review_staged_row(Some(self.source_row(self.base(cx) + next.row as u64, cx)), cx) {
            return;
        }
        self.place_cursor(Some(next), cx);
        self.click_row(self.base(cx) + next.row as u64, true, cx);
    }

    pub(crate) fn cross_page_edge(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(cursor) = self.grid(cx).cell_cursor.filter(|_| !self.continuous) else {
            return false;
        };
        let rows = self.visible_count(cx);
        let crossing = match key {
            "down" => cursor.row + 1 == rows && self.grid(cx).pager.can_next(),
            "up" => cursor.row == 0 && self.grid(cx).pager.can_previous(),
            _ => false,
        };
        if crossing && self.review_staged_row(None, cx) {
            return true;
        }
        match key {
            "down" if cursor.row + 1 == rows && self.next_page(cx) => {
                let row = if self.grid(cx).pager.append { rows } else { 0 };
                self.place_cursor(
                    Some(Cursor {
                        row,
                        column: cursor.column,
                    }),
                    cx,
                );
                true
            }
            "up" if cursor.row == 0 && self.previous_page(cx) => {
                let row = self.visible_count(cx).saturating_sub(1);
                self.place_cursor(
                    Some(Cursor {
                        row,
                        column: cursor.column,
                    }),
                    cx,
                );
                true
            }
            _ => false,
        }
    }

    pub(crate) fn modal_open(&self, cx: &App) -> bool {
        self.top_surface(cx)
            .is_some_and(|surface| surface != Surface::Notifications)
            || self
                .cell_edit(cx)
                .active
                .as_ref()
                .is_some_and(|editing| editing.full_value)
    }

    fn typing_target_focused(&self, window: &Window, cx: &App) -> bool {
        self.cell_edit(cx).active.is_some()
            || self.sql_input.read(cx).focus_handle(cx).is_focused(window)
            || self.filters(cx).find.read(cx).focus_handle(cx).is_focused(window)
            || self.filters(cx).filter.read(cx).focus_handle(cx).is_focused(window)
            || self.palette.input.read(cx).focus_handle(cx).is_focused(window)
            || self.sidebar.search.read(cx).focus_handle(cx).is_focused(window)
            || self.row_detail_filter.read(cx).focus_handle(cx).is_focused(window)
            || self.cell_edit(cx).editor.read(cx).focus_handle(cx).is_focused(window)
            || self
                .cell_edit(cx)
                .value_editor
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
    }

    pub(crate) fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.ssh_secret_has_keyboard(cx) {
            return;
        }
        if self.approval.current.is_some() || self.save.pending.is_some() {
            if !matches!(event.keystroke.key.as_str(), "tab" | "enter" | "space") {
                cx.stop_propagation();
            }
            return;
        }
        if self.modal_open(cx) {
            return;
        }
        let stroke = &event.keystroke;
        let modifiers = stroke.modifiers;
        let control = control_modifier(modifiers);
        let key = stroke.key.as_str();
        if Chord::new(control, modifiers.shift, modifiers.alt, key) == bookie_gpui::keymap::last_edit_chord() {
            self.go_to_last_edit(window, cx);
            cx.notify();
            return;
        }
        if self.palette.open {
            match key {
                key if palette_navigation_key(key, modifiers) => {
                    self.move_palette_selection(key, cx);
                    cx.stop_propagation();
                    cx.notify();
                }
                "escape" => self.close_palette(window, cx),
                _ => {}
            }
            return;
        }
        if self.table_focus(cx).is_focused(window)
            && !control
            && matches!(
                key,
                "up" | "down" | "left" | "right" | "home" | "end" | "pageup" | "pagedown"
            )
        {
            return;
        }
        if control
            && matches!(self.tabs.current(), Tab::Query)
            && let Some(delta) = zoom_key(key)
        {
            self.zoom_editor(delta, cx);
            return;
        }
        let chord = Chord::new(control, modifiers.shift, modifiers.alt, key);
        if self.editor_search_key(&chord, window, cx) {
            return;
        }
        if let Some(command) = self.keymap.resolve(&chord) {
            if !chord.allows_while_typing() && self.typing_target_focused(window, cx) {
                return;
            }
            self.run_command(command, window, cx);
            cx.notify();
            return;
        }
        if control && !matches!(key, "home" | "end") {
            cx.notify();
            return;
        }
        if self.table_focus(cx).is_focused(window)
            && self.cell_edit(cx).active.is_none()
            && self.grid(cx).compare.is_none()
            && self.tabs.shows_grid_for(&self.catalog.grid_table)
        {
            if chord == bookie_gpui::keymap::full_value_chord() {
                self.open_value_editor(window, cx);
            } else {
                self.grid_key(key, modifiers.shift, control, window, cx);
            }
        }
    }

    fn editor_search_key(&mut self, chord: &Chord, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !matches!(self.tabs.current(), Tab::Query) || !self.sql_input.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        let replace = if chord.ctrl && !chord.shift && !chord.alt && chord.key == "h" {
            true
        } else if self.keymap.resolve(chord) == Some(Command::Filter) {
            false
        } else {
            return false;
        };
        self.sql_input.update(cx, |editor, cx| editor.open_search(replace, cx));
        cx.notify();
        true
    }

    pub(crate) fn run_command(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        match command {
            Command::Palette => self.open_palette(window, cx),
            Command::QuickSwitcher => self.open_picker(PaletteMode::Tables, window, cx),
            Command::JumpColumn => self.open_picker(PaletteMode::Columns, window, cx),
            Command::RevealInSidebar => self.reveal_in_sidebar(cx),
            Command::Shortcuts => self.open_picker(PaletteMode::Shortcuts, window, cx),
            Command::SaveFavorite => self.save_favorite(cx),
            Command::Favorites => self.open_picker(PaletteMode::Favorites, window, cx),
            Command::SaveChanges => self.request_save(cx),
            Command::DeleteRows if self.table_focus(cx).is_focused(window) => self.request_delete(cx),
            Command::DeleteRows => {}
            Command::InsertRow if self.table_focus(cx).is_focused(window) => self.open_insert_form(cx),
            Command::InsertRow => {}
            Command::Undo if self.table_focus(cx).is_focused(window) => self.undo_edit(cx),
            Command::Redo if self.table_focus(cx).is_focused(window) => self.redo_edit(cx),
            Command::Undo | Command::Redo => {}
            Command::Filter => self.show_filter_input(window, cx),
            Command::CopyCells if self.table_focus(cx).is_focused(window) => self.copy_selection(false, cx),
            Command::CopyCellsWithHeaders if self.table_focus(cx).is_focused(window) => self.copy_selection(true, cx),
            Command::CopyCells | Command::CopyCellsWithHeaders => {}
            Command::PasteCells
                if self.table_focus(cx).is_focused(window)
                    && self.tabs.shows_grid_for(&self.catalog.grid_table)
                    && self.cell_edit(cx).active.is_none() =>
            {
                self.paste_cells(cx)
            }
            Command::PasteCells => {}
            Command::ToggleSidebar => self.toggle_sidebar(),
            Command::TogglePrivacy => self.toggle_privacy(cx),
            Command::NewQuery => self.open_query_tab(window, cx),
            Command::RunAtCursor if matches!(self.tabs.current(), Tab::Query) => self.run_at_cursor(cx),
            Command::RunAtCursor => {}
            Command::RunQuery if matches!(self.tabs.current(), Tab::Query) => self.run_query(cx),
            Command::RunQuery => {}
            Command::ToggleResults => self.toggle_results(),
            Command::ToggleDetail => self.toggle_detail(),
            Command::CloseTab => {
                let index = self.tabs.active;
                self.request_close_tab(index, window, cx);
                self.show_current_table(window, cx);
            }
            Command::ReopenTab => self.reopen_closed_tab(window, cx),
            Command::RecentTab => self.switch_to_previous_tab(window, cx),
            Command::ToggleBookmark => self.toggle_bookmark(cx),
            Command::NextBookmark => self.jump_bookmark(true, window, cx),
            Command::PreviousBookmark => self.jump_bookmark(false, window, cx),
            Command::GoToTab1
            | Command::GoToTab2
            | Command::GoToTab3
            | Command::GoToTab4
            | Command::GoToTab5
            | Command::GoToTab6
            | Command::GoToTab7
            | Command::GoToTab8
            | Command::GoToLastTab => self.go_to_strip_tab(command.tab_position().flatten(), window, cx),
        }
    }

    pub(crate) fn grid_key(&mut self, key: &str, shift: bool, ctrl: bool, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.visible_count(cx);
        if self.cross_page_edge(key, cx) {
            cx.notify();
            return;
        }
        match key {
            "space" => {
                if let Some(cursor) = self.grid(cx).cell_cursor {
                    if self.toggle_boolean_at_cursor(window, cx) {
                        return;
                    }
                    self.click_row(self.base(cx) + cursor.row as u64, false, cx);
                }
            }
            "enter" | "f2" => {
                if let Some(cursor) = self.grid(cx).cell_cursor {
                    let source = self.source_row(self.base(cx) + cursor.row as u64, cx);
                    self.start_edit(source, cursor.column, window, cx);
                }
            }
            _ => {
                let projection = self.table(cx).read(cx).delegate().clone_projection();
                let current = self.grid(cx).cell_cursor.map(|cursor| Cursor {
                    row: cursor.row,
                    column: projection.visible_index(cursor.column).unwrap_or(0),
                });
                let Some(mut next) = move_cursor(current, key, rows, projection.len(), self.viewport_rows, ctrl) else {
                    return;
                };
                next.column = projection.source_index(next.column).unwrap_or(0);
                if self.review_staged_row(Some(self.source_row(self.base(cx) + next.row as u64, cx)), cx) {
                    return;
                }
                self.place_cursor(Some(next), cx);
                if shift && matches!(key, "up" | "down") {
                    self.click_row(self.base(cx) + next.row as u64, true, cx);
                }
            }
        }
        cx.notify();
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Surface {
    Approval,
    HostKey,
    CloseConfirm,
    CancelProcess,
    TransactionConfirm,
    ReplaceQuery,
    DiscardDraft,
    WhatsNew,
    DeleteConnection,
    Notifications,
    ConnectionForm,
    SaveReview,
    Import,
    ExportFile,
    SchemaDiagram,
    Insert,
    DataCompare,
    Structure,
    SetCells,
    Replace,
    Resolve,
    Backup,
    SqlFile,
    TablesExport,
    ConnectionBundle,
    StructureInfo,
    FilterRule,
    SortBy,
    ValueSearch,
    DiagramDraft,
    SnapshotConfirm,
}

impl Surface {
    pub(crate) const ORDER: [Surface; 31] = [
        Surface::CancelProcess,
        Surface::TransactionConfirm,
        Surface::ReplaceQuery,
        Surface::DiscardDraft,
        Surface::WhatsNew,
        Surface::CloseConfirm,
        Surface::SnapshotConfirm,
        Surface::HostKey,
        Surface::Approval,
        Surface::DeleteConnection,
        Surface::ConnectionForm,
        Surface::Notifications,
        Surface::SaveReview,
        Surface::Import,
        Surface::ExportFile,
        Surface::SchemaDiagram,
        Surface::Insert,
        Surface::DataCompare,
        Surface::Structure,
        Surface::SetCells,
        Surface::Replace,
        Surface::Resolve,
        Surface::Backup,
        Surface::SqlFile,
        Surface::TablesExport,
        Surface::ConnectionBundle,
        Surface::StructureInfo,
        Surface::FilterRule,
        Surface::SortBy,
        Surface::ValueSearch,
        Surface::DiagramDraft,
    ];

    fn blocks_keys(self) -> bool {
        matches!(
            self,
            Surface::Approval
                | Surface::HostKey
                | Surface::CloseConfirm
                | Surface::SnapshotConfirm
                | Surface::CancelProcess
                | Surface::TransactionConfirm
                | Surface::ReplaceQuery
                | Surface::DiscardDraft
                | Surface::WhatsNew
                | Surface::DeleteConnection
                | Surface::SaveReview
        )
    }
}

fn control_modifier(modifiers: gpui::Modifiers) -> bool {
    modifiers.control || (cfg!(target_os = "macos") && modifiers.platform)
}

fn palette_navigation_key(key: &str, modifiers: gpui::Modifiers) -> bool {
    matches!(key, "up" | "down" | "home" | "end" | "pageup" | "pagedown")
        && !(modifiers.shift || modifiers.control || modifiers.alt || modifiers.platform)
}

fn zoom_key(key: &str) -> Option<Option<i32>> {
    match key {
        "=" | "+" | "add" => Some(Some(1)),
        "-" | "subtract" => Some(Some(-1)),
        "0" => Some(None),
        _ => None,
    }
}

impl GridView {
    pub(crate) fn zoom_editor(&mut self, delta: Option<i32>, cx: &mut Context<Self>) {
        let current = self.fonts.settings.editor_size;
        let next = delta.map_or(font_settings::DEFAULT_ZOOM_SIZE, |delta| {
            font_settings::zoom_step(current, delta)
        });
        if next != current {
            self.edit_fonts(|fonts| fonts.editor_size = next, cx);
        }
    }
}

#[cfg(test)]
mod zoom_tests {
    use super::zoom_key;

    #[test]
    fn plus_minus_and_zero_are_the_zoom_keys() {
        assert_eq!(zoom_key("="), Some(Some(1)));
        assert_eq!(zoom_key("+"), Some(Some(1)));
        assert_eq!(zoom_key("-"), Some(Some(-1)));
        assert_eq!(zoom_key("0"), Some(None));
        assert_eq!(zoom_key("a"), None);
    }
}
