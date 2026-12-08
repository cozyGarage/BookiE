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

pub(crate) fn save_revision_is_current(generation: &std::sync::atomic::AtomicU64, revision: u64) -> bool {
    generation.load(std::sync::atomic::Ordering::SeqCst) == revision
}

pub(crate) fn save_if_current<T>(
    lock: &std::sync::Mutex<()>,
    generation: &std::sync::atomic::AtomicU64,
    revision: u64,
    save: impl FnOnce() -> std::io::Result<T>,
) -> std::io::Result<Option<T>> {
    let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if !save_revision_is_current(generation, revision) {
        return Ok(None);
    }
    save().map(Some)
}

pub(crate) struct FontState {
    pub settings: bookie_gpui::font_settings::FontSettings,
    pub current: gpui::SharedString,
    pub names: Vec<String>,
    pub save: Option<gpui::Task<()>>,
    pub save_generation: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub save_lock: std::sync::Arc<std::sync::Mutex<()>>,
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
            save_generation: Default::default(),
            save_lock: Default::default(),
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
    pub diagram: crate::schema_diagram_ui::SchemaDiagramState,
    pub backup: crate::backup_ui::BackupState,
    pub sql_file: crate::sql_file_ui::SqlFileState,
    pub closed: crate::closed_tabs_ui::ClosedTabs,
    pub recent: crate::closed_tabs_ui::TabRecency,
    pub origin: Option<bookie_gpui::live::Origin>,
    pub tables_export: crate::tables_export_ui::TablesExportState,
    pub data_compare: crate::data_compare_ui::DataCompareState,
}

impl SearchState {
    pub fn new() -> Self {
        Self {
            diagram: Default::default(),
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
    pub edits: crate::grid_edit::Edits,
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
            edits: Default::default(),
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
    pub shown: Option<usize>,
}

impl RunTabs {
    pub fn new(first: crate::runs::RunSlot) -> Self {
        Self {
            slots: vec![first],
            active: 0,
            scroll: gpui::ScrollHandle::new(),
            next_number: 2,
            shown: None,
        }
    }
}

#[cfg(test)]
mod font_save_order_tests {
    use super::{save_if_current, save_revision_is_current};
    use std::sync::{Mutex, atomic::AtomicU64};

    #[test]
    fn stale_save_completion_is_not_current() {
        let generation = AtomicU64::new(2);
        assert!(!save_revision_is_current(&generation, 1));
        assert!(save_revision_is_current(&generation, 2));
    }

    #[test]
    fn stale_save_does_not_overwrite_newer_settings() {
        let lock = Mutex::new(());
        let generation = AtomicU64::new(2);
        let saved = Mutex::new(String::new());
        save_if_current(&lock, &generation, 2, || {
            *saved.lock().unwrap() = "new".into();
            Ok(())
        })
        .unwrap();
        save_if_current(&lock, &generation, 1, || {
            *saved.lock().unwrap() = "old".into();
            Ok(())
        })
        .unwrap();
        assert_eq!(*saved.lock().unwrap(), "new");
    }

    #[test]
    fn newer_save_follows_an_older_write_already_in_progress() {
        use std::sync::{Arc, atomic::Ordering, mpsc};
        let lock = Arc::new(Mutex::new(()));
        let generation = Arc::new(AtomicU64::new(1));
        let saved = Arc::new(Mutex::new(String::new()));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        std::thread::scope(|scope| {
            let old_lock = lock.clone();
            let old_generation = generation.clone();
            let old_saved = saved.clone();
            let old = scope.spawn(move || {
                save_if_current(&old_lock, &old_generation, 1, || {
                    entered_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    *old_saved.lock().unwrap() = "old".into();
                    Ok(())
                })
                .unwrap();
            });
            entered_rx.recv().unwrap();
            generation.store(2, Ordering::SeqCst);
            let new_lock = lock.clone();
            let new_generation = generation.clone();
            let new_saved = saved.clone();
            let new = scope.spawn(move || {
                save_if_current(&new_lock, &new_generation, 2, || {
                    *new_saved.lock().unwrap() = "new".into();
                    Ok(())
                })
                .unwrap();
            });
            release_tx.send(()).unwrap();
            old.join().unwrap();
            new.join().unwrap();
        });
        assert_eq!(*saved.lock().unwrap(), "new");
    }

    #[test]
    fn current_save_failure_is_returned() {
        let error = save_if_current(&Mutex::new(()), &AtomicU64::new(1), 1, || {
            Err::<(), _>(std::io::Error::other("disk error"))
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "disk error");
    }
}
