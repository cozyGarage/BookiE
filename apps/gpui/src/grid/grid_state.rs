use crate::{Cursor, Mode, Pager, Selection};

pub(crate) struct GridState {
    pub mode: Mode,
    pub pager: Pager,
    pub selection: Option<Selection>,
    pub cell_cursor: Option<Cursor>,
    pub local_order: Option<std::sync::Arc<Vec<u32>>>,
    pub cell_edit: crate::panel_state::CellEditState,
    pub source: crate::Source,
    pub find: gpui::Entity<crate::text_input::TextInput>,
    pub filter: gpui::Entity<crate::text_input::TextInput>,
    pub filter_visible: bool,
    pub cursor: crate::MatchCursor,
    pub capped: bool,
    pub reset: bool,
    pub saved: crate::saved_filters_ui::SavedFilters,
    pub values: crate::value_search_ui::ValueSearchState,
    pub rule: crate::filter_rule_ui::FilterRuleState,
    pub server: crate::server_filter_ui::ServerFilterState,
    pub sort: crate::sort_dialog_ui::SortDialogState,
    pub compare: Option<std::sync::Arc<crate::Diff>>,
}

impl GridState {
    pub(crate) fn new(
        pager: Pager,
        cell_edit: crate::panel_state::CellEditState,
        source: crate::Source,
        find: gpui::Entity<crate::text_input::TextInput>,
        filter: gpui::Entity<crate::text_input::TextInput>,
    ) -> Self {
        Self {
            mode: Mode::All,
            pager,
            selection: None,
            cell_cursor: None,
            local_order: None,
            cell_edit,
            source,
            compare: None,
            find,
            filter,
            filter_visible: false,
            cursor: crate::MatchCursor::default(),
            capped: false,
            reset: false,
            saved: Default::default(),
            values: Default::default(),
            rule: Default::default(),
            server: Default::default(),
            sort: Default::default(),
        }
    }
}

impl GridState {
    pub(crate) fn park_table_edits(&mut self) {
        self.cell_edit.table = std::mem::take(&mut self.cell_edit.edits);
    }

    pub(crate) fn restore_table_edits(&mut self) {
        self.cell_edit.edits = std::mem::take(&mut self.cell_edit.table);
    }

    pub(crate) fn clear_edits(&mut self) {
        self.cell_edit.edits.clear();
        self.cell_edit.table.clear();
    }

    pub(crate) fn has_parked_table_edits(&self) -> bool {
        !self.cell_edit.table.is_empty()
    }

    pub(crate) fn parked_table_edit_count(&self) -> usize {
        self.cell_edit.table.len()
    }
}
