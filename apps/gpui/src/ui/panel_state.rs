use bookie_app_services::explain_plan::PlanNode;
use bookie_gpui::messages::MessageLog;
use bookie_gpui::shell::ResultView;

pub(crate) type ErrorLocation = (String, usize, u64, Option<(String, std::ops::Range<usize>)>);

pub(crate) struct PanelState {
    pub view: ResultView,
    pub messages: MessageLog,
    pub error_location: Option<ErrorLocation>,
    pub diagnostic_message: Option<String>,
    pub plan: Vec<PlanNode>,
    pub chart: Option<bookie_gpui::chart_source::ChartState>,
    pub chart_loading: bool,
    pub chart_error: Option<&'static str>,
    pub explaining: bool,
    pub running: Option<(u64, std::time::Instant)>,
    pub long_running_notice_sent: bool,
    pub ratio: f32,
    pub open: bool,
    pub resizing: bool,
    pub follow: Option<crate::follow_ui::FollowState>,
    pub follow_serial: u64,
}

impl PanelState {
    pub fn new(ratio: f32) -> Self {
        Self {
            view: ResultView::Table,
            messages: MessageLog::default(),
            error_location: None,
            diagnostic_message: None,
            plan: Vec::new(),
            chart: None,
            chart_loading: false,
            chart_error: None,
            explaining: false,
            running: None,
            long_running_notice_sent: false,
            ratio,
            open: true,
            resizing: false,
            follow: None,
            follow_serial: 0,
        }
    }
}

pub(crate) struct FontState {
    pub settings: bookie_gpui::font_settings::FontSettings,
    pub current: gpui::SharedString,
    pub names: Vec<String>,
    pub save: Option<gpui::Task<()>>,
}

impl FontState {
    pub fn new(
        settings: bookie_gpui::font_settings::FontSettings,
        current: gpui::SharedString,
        names: Vec<String>,
    ) -> Self {
        Self {
            settings,
            current,
            names,
            save: None,
        }
    }
}

impl crate::GridView {
    pub(crate) fn clear_status_on_tab_change(&mut self) {
        let current = self.tabs.current().clone();
        if let Some((tab, text)) = &self.status_owner
            && *tab != current
            && *text == self.status
        {
            self.status.clear();
        }
        if matches!(current, crate::Tab::Query) && self.status.is_empty() && self.query_running() {
            self.status = crate::editor::runs::RUNNING_STATUS.into();
        }
        self.status_owner = Some((current, self.status.clone()));
    }
}

#[derive(Default)]
pub(crate) struct ExportState {
    pub csv_delimiter: Option<bookie_core::export::CustomDelimiter>,
    pub limit: Option<usize>,
    pub file: crate::export_file_ui::ExportFileState,
}

pub(crate) struct SearchState {
    pub find: gpui::Entity<crate::text_input::TextInput>,
    pub filter: gpui::Entity<crate::text_input::TextInput>,
    pub filter_visible: bool,
    pub cursor: crate::MatchCursor,
    pub capped: bool,
    pub reset: bool,
    pub saved: crate::saved_filters_ui::SavedFilters,
    pub values: crate::value_search_ui::ValueSearchState,
    pub diagram: crate::schema_diagram_ui::SchemaDiagramState,
    pub rule: crate::filter_rule_ui::FilterRuleState,
    pub server: crate::server_filter_ui::ServerFilterState,
    pub sort: crate::sort_dialog_ui::SortDialogState,
    pub backup: crate::backup_ui::BackupState,
    pub sql_file: crate::sql_file_ui::SqlFileState,
    pub closed: crate::closed_tabs_ui::ClosedTabs,
    pub recent: crate::closed_tabs_ui::TabRecency,
    pub origin: Option<bookie_gpui::live::Origin>,
    pub tables_export: crate::tables_export_ui::TablesExportState,
    pub data_compare: crate::data_compare_ui::DataCompareState,
}

impl SearchState {
    pub fn new(
        find: gpui::Entity<crate::text_input::TextInput>,
        filter: gpui::Entity<crate::text_input::TextInput>,
    ) -> Self {
        Self {
            find,
            filter,
            filter_visible: false,
            cursor: crate::MatchCursor::default(),
            capped: false,
            reset: false,
            saved: crate::saved_filters_ui::SavedFilters::default(),
            values: Default::default(),
            diagram: Default::default(),
            rule: Default::default(),
            server: Default::default(),
            sort: Default::default(),
            backup: Default::default(),
            sql_file: Default::default(),
            closed: Default::default(),
            recent: Default::default(),
            origin: None,
            tables_export: Default::default(),
            data_compare: Default::default(),
        }
    }
}

pub(crate) struct CellEditState {
    pub editor: gpui::Entity<crate::text_input::TextInput>,
    pub value_editor: gpui::Entity<gpui_kit::component::input::EditorState>,
    pub value_wrap: bool,
    pub active: Option<crate::grid_edit::Editing>,
    pub choice_request: u64,
    pub send_mode: crate::grid::row_review::EditSendMode,
    pub drafts: Vec<std::sync::Arc<crate::grid::draft_review::GridDraft>>,
    pub edits: crate::grid_edit::Edits,
    pub table: crate::grid_edit::Edits,
    pub undo: Vec<crate::edit_history::EditOp>,
    pub redo: Vec<crate::edit_history::EditOp>,
    pub set: crate::set_cells_ui::SetCellsState,
}

impl CellEditState {
    pub fn new(
        editor: gpui::Entity<crate::text_input::TextInput>,
        value_editor: gpui::Entity<gpui_kit::component::input::EditorState>,
    ) -> Self {
        Self {
            editor,
            value_editor,
            value_wrap: true,
            active: None,
            choice_request: 0,
            send_mode: Default::default(),
            drafts: Vec::new(),
            edits: Default::default(),
            table: Default::default(),
            undo: Vec::new(),
            redo: Vec::new(),
            set: Default::default(),
        }
    }
}

pub(crate) struct RunTabs {
    pub slots: Vec<crate::runs::RunSlot>,
    pub active: usize,
    pub scroll: gpui::ScrollHandle,
    pub next_number: usize,
}

impl RunTabs {
    pub fn new(first: crate::runs::RunSlot) -> Self {
        Self {
            slots: vec![first],
            active: 0,
            scroll: gpui::ScrollHandle::new(),
            next_number: 2,
        }
    }
}
