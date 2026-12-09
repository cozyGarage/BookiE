use std::collections::HashMap;
use std::io::Write;
use std::time::{Duration, Instant};

mod chart;
mod connection;
mod diagram;
mod editor;
mod filter;
mod grid;
mod sidebar;
mod transfer;
mod ui;
mod write;

use chart::chart_plot;
use connection::{
    catalog_nav, connection_bundle_ui, connection_form, external_open_requests, follow_ui, host_key_ui, launch_request,
    mcp_ui, ssh_form,
};
use diagram::{diagram_ddl, diagram_relationship, diagram_scene, diagram_ui, schema_diagram_ui};
use editor::{
    closed_tabs_ui, history_view, params_ui, plan_view, query_execution, replace_query_confirm_ui, run_cursor_ui, runs,
    sql_editor, sql_file_ui,
};
use filter::{filter_rule_ui, saved_filters_ui, server_filter_ui, sort_dialog_ui, value_search_ui};
use grid::{
    binary_mode, choice_edit, column_projection, edit_history, fk_peek_ui, fk_picker, grid_edit, grid_table, insert_ui,
    local_sort, row_inspector_ui, selection_stats_ui, set_cells_ui,
};
#[cfg(test)]
use sidebar::table_menu;
use sidebar::{favorites_ui, sidebar_catalog, sidebar_state};
use transfer::{backup_ui, data_compare_ui, export_file_ui, import_ui, tables_export_ui};
use ui::keys::Surface;
#[cfg(test)]
use ui::render;
#[cfg(test)]
use ui::render_probe;
use ui::{
    assets, audit_page, chrome, keyboard_settings_ui, measure, menus, notifications, palette_state, panel_state,
    picker, surfaces, text_input, ui_theme, update_ui, whats_new_ui,
};
#[cfg(test)]
use ui_tests::{live_ui_tests, test_config};
#[cfg(test)]
use write::save_ui_tests;
use write::{approval_ui, resolve_ui, save_ui, structure_ui, transaction_ui};

use bookie_app_services::result_copy::{self, CopyContext, CopyFormat};
use bookie_gpui::core_bridge::column_infos_for;
use bookie_gpui::font_settings;
use bookie_gpui::keymap::Keymap;
use bookie_gpui::messages::MessageKind;
use bookie_gpui::model::*;
use bookie_gpui::palette::{Action, matches as palette_matches, step as palette_step};
use bookie_gpui::selection::Selection;
use bookie_gpui::shell::{
    Catalog, DEFAULT_RESULT_RATIO, ResultView, Run, Tab, Tabs, next_run, result_ratio_from_drag, table_label,
};
use bookie_gpui::source::{Source, Synthetic};
use bookie_gpui::theme::{Theme, size};
use bookie_results::grid_cursor::Cursor;
use gpui::{
    App, Bounds, ClipboardItem, Context, Div, Entity, FocusHandle, Focusable, MouseButton, ScrollHandle,
    ScrollStrategy, Stateful, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use gpui_kit::component::input::{EditorState, InputEditsEvent};
use text_input::{InputEvent, TextInput};
use tokio_util::sync::CancellationToken;
use ui_theme::ThemeExt;

pub const GUTTER_WIDTH: f32 = 56.0;

type QueryInputs = (
    Entity<TextInput>,
    Entity<EditorState>,
    Entity<EditorState>,
    std::rc::Rc<editor::sql_editor_marks::SqlMarkRevision>,
);

enum Mode {
    All,
    Filtered { kept: std::sync::Arc<Vec<u32>> },
}

#[derive(Clone, Copy)]
enum Work {
    Load,
    Tool(ToolKind),
    Query,
    Scan,
    Count,
    Chart,
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
enum ToolKind {
    SchemaCompare,
    PubSub,
    Kafka,
    Tcp,
    ValueSearch,
    Filter,
    Dictionary,
    Health,
    Replace,
    ServerProcess,
    ClipboardCopy,
    Snapshots,
}

struct Ticket {
    generation: u64,
    cancel: CancellationToken,
}

impl Default for Ticket {
    fn default() -> Self {
        Self::new()
    }
}

impl Ticket {
    fn new() -> Self {
        Self {
            generation: 0,
            cancel: CancellationToken::new(),
        }
    }

    fn invalidate(&mut self) {
        self.generation += 1;
        self.cancel.cancel();
    }

    fn next(&mut self) -> u64 {
        self.invalidate();
        self.generation
    }

    fn is_current(&self, generation: u64) -> bool {
        self.generation == generation
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct SurfaceFocus {
    handles: HashMap<Surface, FocusHandle>,
    returns: HashMap<Surface, (Surface, FocusHandle)>,
    active: Option<Surface>,
    opener: Option<FocusHandle>,
    full_value: FocusHandle,
}

impl SurfaceFocus {
    fn new(cx: &mut Context<GridView>) -> Self {
        Self {
            handles: Surface::ORDER
                .into_iter()
                .map(|surface| (surface, cx.focus_handle()))
                .collect(),
            returns: HashMap::new(),
            active: None,
            opener: None,
            full_value: cx.focus_handle(),
        }
    }
}

struct GridView {
    query_tab: Entity<editor::query_tab::QueryTab>,
    table_panes: Vec<(bookie_core::TableInfo, Entity<grid::grid_pane::GridPane>)>,
    _focus_lost: gpui::Subscription,
    keystroke_hook: Option<gpui::Subscription>,
    focus_editor: bool,
    saved_filters: crate::saved_filters_ui::SavedFilters,
    value_search: crate::value_search_ui::ValueSearchState,
    continuous: bool,
    grid_is_query: bool,
    search: panel_state::SearchState,
    viewport_rows: usize,
    detail_open: bool,
    image_cache: std::cell::RefCell<Option<grid::detail_panel::ImageCacheEntry>>,
    row_detail_open: bool,
    pub(crate) fk_peek: Option<fk_peek_ui::FkPeekState>,
    fk_peek_work: Ticket,
    fk_choices: Option<fk_picker::FkChoices>,
    fk_label_work: Ticket,
    fk_label_requests: grid::fk_labels::LabelRequests,
    connection_info: Option<bookie_gpui::live::ServerInfo>,
    closed_drafts: Option<bookie_app_services::closed_drafts::ClosedDraftStore>,
    workspace: connection::workspace_tabs::WorkspaceSync,
    recovered_query_context: Option<(Option<uuid::Uuid>, Option<String>)>,
    table_sizes: bookie_app_services::table_sizes::SizeIndex,
    row_inspector: row_inspector_ui::RowInspector,
    wrap_text: bool,
    recording_shortcut: Option<bookie_gpui::keymap::Command>,
    replace: crate::grid::replace_ui::ReplaceState,
    pending_sequence: Option<bookie_core::CatalogObject>,
    pending_shortcut: Option<(bookie_gpui::keymap::Command, bookie_gpui::keymap::Chord)>,
    settings_page: (keyboard_settings_ui::SettingsPage, u64),
    row_detail_filter: Entity<TextInput>,
    row_detail_hide_null: bool,
    catalog: Catalog,
    column_widths: Option<bookie_app_services::column_widths::ColumnWidthStore>,
    binary_modes: binary_mode::ColumnModes,
    live: Option<std::sync::Arc<bookie_gpui::live::LiveSession>>,
    schema_context: Option<String>,
    connections: Vec<bookie_app_services::read_session::ConnectionSummary>,
    connection_list: Ticket,
    home_focus: ui::home_page::HomeFocusState,
    keymap: Keymap,
    keymap_ignored: Vec<String>,
    editor_hint: String,
    dark_mode: bool,
    privacy_mode: bool,
    privacy_preference: ui::privacy_preference::PrivacyPreference,
    tabs: Tabs,
    window_title_state: Option<(Tab, bool)>,
    tab_scroll: ScrollHandle,
    bookmarks: editor::bookmarks_ui::BookmarkState,
    pub(crate) sql_snippets: Option<Vec<bookie_app_services::snippets::Snippet>>,
    check_histories: Vec<(String, bookie_app_services::checks::History)>,
    palette: palette_state::PaletteState,
    favorites: favorites_ui::FavoritesState,
    params: params_ui::ParamsState,
    save: save_ui::SaveState,
    approval: approval_ui::ApprovalUi,
    transaction: Option<transaction_ui::TransactionState>,
    transaction_starting: bool,
    transaction_open_work: Ticket,
    host_key: host_key_ui::HostKeyUi,
    insert: insert_ui::InsertState,
    import: import_ui::ImportState,
    connection_bundle: connection_bundle_ui::BundleState,
    structure: structure_ui::StructureState,
    resolve: resolve_ui::ResolveState,
    sidebar: sidebar_state::SidebarState,
    row_menu: Option<menus::RowMenu>,
    connection_form: connection_form::ConnectionForm,
    notices: notifications::Notices,
    history: Vec<bookie_app_services::statement_history::RecentStatement>,
    history_page: history_view::HistoryPage,
    audit_page: audit_page::AuditPage,
    snapshot_page: transfer::snapshots_ui::SnapshotPage,
    mcp: mcp_ui::McpState,
    panel: panel_state::PanelState,
    fonts: panel_state::FontState,
    font_inputs: [Entity<TextInput>; 4],

    export: panel_state::ExportState,
    measure: measure::Measure,
    loads: Ticket,
    table_load_owner: Option<(bookie_core::TableInfo, String)>,
    tool_jobs: HashMap<ToolKind, Ticket>,
    queries: Ticket,
    scans: Ticket,
    counts: Ticket,
    charts: Ticket,
    pending_cancel_process: bool,
    close_confirm: bool,
    cancel_confirm: Option<(i64, String)>,
    discard_draft_confirm: Option<uuid::Uuid>,
    transaction_confirm: Option<run_cursor_ui::PendingTransactionConfirm>,
    replace_query_confirm: Option<replace_query_confirm_ui::PendingReplace>,
    whats_new: Option<whats_new_ui::WhatsNew>,
    status: String,
    status_owner: Option<(Tab, String)>,
    selection_stats_cache: selection_stats_ui::SelectionStatsCache,
    root_focus: FocusHandle,
    queued_drafts: Vec<std::sync::Arc<grid::draft_review::GridDraft>>,
    restore_grid_focus: bool,
    surface_focus: SurfaceFocus,
}

pub(crate) struct Pace {
    step: u32,
    steps: u32,
    begun: Instant,
}

pub(crate) fn editor_placeholder(keymap: &Keymap) -> String {
    keymap.binding(bookie_gpui::keymap::Command::RunAtCursor).map_or_else(
        || "SELECT …".to_string(),
        |chord| format!("SELECT … ({} runs the selection or statement)", chord.label()),
    )
}

use bookie_gpui::counts::thousands;

const UI_FONTS: [&str; 7] = [
    "Inter",
    "SF Pro Text",
    "Segoe UI",
    "Adwaita Sans",
    "Roboto",
    "Noto Sans",
    "Fira Sans",
];

fn installed_font_names(cx: &App) -> Vec<String> {
    let mut names = cx.text_system().all_font_names();
    names.sort();
    names.dedup();
    names
}

fn first_run(total: u64) -> Run {
    Run {
        number: 1,
        rows: total,
        elapsed_ms: None,
        first_row_ms: None,
    }
}

fn default_font(installed: &[String]) -> String {
    let wanted = std::env::var("BOOKIE_PROTOTYPE_FONT").ok();
    wanted
        .iter()
        .map(String::as_str)
        .chain(UI_FONTS)
        .find(|name| installed.iter().any(|font| font == name))
        .unwrap_or_default()
        .to_string()
}

fn env_number<T: std::str::FromStr>(name: &str) -> Option<T> {
    std::env::var(name).ok().and_then(|value| value.parse().ok())
}

impl Focusable for GridView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.root_focus.clone()
    }
}

impl GridView {
    fn new(total: u64, started: Instant, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_source(std::sync::Arc::new(Synthetic::new(total)), started, window, cx)
    }

    fn new_home(started: Instant, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let source = std::sync::Arc::new(catalog_nav::EmptySource("No connection".into()));
        let mut view = Self::with_source(source, started, window, cx);
        view.tabs = Tabs {
            items: vec![Tab::Home],
            active: 0,
        };
        view.table_panes.clear();
        view.catalog.connection.clear();
        view.catalog.database.clear();
        view.catalog.tables.clear();
        view.update_runs(cx, |runs| {
            runs.slots.clear();
            runs.next_number = 1;
        });
        view
    }

    fn init_query_inputs(window: &mut Window, cx: &mut Context<Self>) -> QueryInputs {
        let editor = cx.new(|cx| TextInput::new("", cx).compact().accessibility_label("Edit cell value"));
        cx.subscribe_in(&editor, window, |this, _, event: &InputEvent, window, cx| {
            this.on_editor_event(event, window, cx);
        })
        .detach();
        let owner = cx.entity().downgrade();
        let sql_input = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .language("sql")
                .line_number(true)
                .folding(true)
                .searchable(true)
                .replaceable(true)
                .placeholder(editor_placeholder(&Keymap::default()));
            Self::install_sql_completion(&mut editor, owner);
            editor
        });
        cx.subscribe(
            &sql_input,
            |this, input, event: &gpui_kit::component::input::InputEvent, cx| {
                if matches!(event, gpui_kit::component::input::InputEvent::Change) {
                    let position = input.read(cx).cursor_position();
                    this.query_tab.update(cx, |tab, _| tab.last_edit = Some(position));
                }
                if matches!(
                    event,
                    gpui_kit::component::input::InputEvent::PressEnter { secondary: true, .. }
                ) {
                    this.run_at_cursor(cx);
                }
            },
        )
        .detach();
        cx.subscribe(&sql_input, |this, _, event: &InputEditsEvent, cx| {
            this.update_sql_snippet_edits(event, cx);
        })
        .detach();
        editor::sql_editor::retain_sql_selection(&sql_input, window, cx);
        let sql_mark_revision = Self::observe_sql_marks(&sql_input, cx);
        let value_editor = cx.new(|cx| EditorState::new(window, cx).placeholder("Edit full value"));
        (editor, sql_input, value_editor, sql_mark_revision)
    }

    fn init_chrome_inputs(window: &mut Window, cx: &mut Context<Self>) -> (Entity<TextInput>, Entity<TextInput>) {
        let sidebar_search = cx.new(|cx| TextInput::new("Search tables", cx));
        cx.subscribe(&sidebar_search, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        let palette_input = cx.new(|cx| TextInput::new("Type a command", cx));
        cx.subscribe_in(
            &palette_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Changed => {
                    this.palette.index = 0;
                    this.palette.scroll.scroll_to_item(0, ScrollStrategy::Top);
                    let typed = this.palette.input.read(cx).content().to_string();
                    this.palette.address = bookie_gpui::net_check::parse_address(&typed);
                    this.palette.delimiter = bookie_gpui::csv_delimiter::parse_command(&typed);
                    this.palette.limit = bookie_gpui::export_limit::parse_command(&typed);
                    this.palette.follow = this
                        .live
                        .as_ref()
                        .and_then(|live| bookie_gpui::pubsub_view::parse_follow(&live.driver_id, &typed));
                    this.palette.pattern = this.live.as_ref().and_then(|live| match live.driver_id.as_str() {
                        "redis" => bookie_gpui::pubsub_view::parse_pattern(&typed),
                        "postgres" => bookie_gpui::pubsub_view::parse_channel(&typed),
                        _ => None,
                    });
                    cx.notify();
                }
                InputEvent::Submit => this.run_palette(window, cx),
                InputEvent::Cancel => this.close_palette(window, cx),
            },
        )
        .detach();
        (sidebar_search, palette_input)
    }

    fn new_grid_table(
        owner: gpui::WeakEntity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<gpui_kit::component::table::TableState<grid_table::GridDelegate>> {
        cx.new(|cx| {
            let delegate = grid_table::GridDelegate::new(owner);
            gpui_kit::component::table::TableState::new(delegate, window, cx)
                .sortable(false)
                .cell_selectable(true)
                .row_header(false)
        })
    }

    fn init_grid_pane(
        cell_edit: panel_state::CellEditState,
        view: grid::view_state::ViewState,
        table: Entity<gpui_kit::component::table::TableState<grid_table::GridDelegate>>,
        cx: &mut Context<Self>,
    ) -> Entity<grid::grid_pane::GridPane> {
        let table_focus = gpui::Focusable::focus_handle(table.read(cx), cx);
        let owner = cx.weak_entity();
        let table_events = App::subscribe(cx, &table, move |table, event, cx| {
            let Some(owner) = owner.upgrade() else {
                return;
            };
            cx.with_window(owner.entity_id(), |window, cx| {
                owner.update(cx, |this, cx| this.on_grid_table_event(&table, event, window, cx));
            });
        });
        let filters = grid::filter_state::FilterState::new(
            cx.new(|cx| TextInput::new("Find in loaded rows", cx)),
            cx.new(|cx| TextInput::new("label contains 7", cx)),
        );
        let pane =
            cx.new(|_| grid::grid_pane::GridPane::new(table, table_focus, cell_edit, filters, view, table_events));
        Self::subscribe_filter_inputs(&pane, cx);
        pane
    }

    fn on_grid_table_event(
        &mut self,
        table: &Entity<gpui_kit::component::table::TableState<grid_table::GridDelegate>>,
        event: &gpui_kit::component::table::TableEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = self;
        if &this.table(cx) != table {
            return;
        }
        match event {
            gpui_kit::component::table::TableEvent::ColumnWidthsChanged(widths) => {
                this.remember_grid_widths(widths, cx);
            }
            gpui_kit::component::table::TableEvent::SelectCell(row, column) => {
                let synced = table.update(cx, |table, _| table.delegate_mut().synced_cell.take());
                let column_index = *column;
                let column = table.read(cx).delegate().source_column(*column).unwrap_or(*column);
                let cursor = bookie_results::grid_cursor::Cursor { row: *row, column };
                if synced == Some((*row, column_index)) {
                    this.update_grid(cx, |grid| grid.cell_cursor = Some(cursor));
                    return;
                }
                if this.review_before_selecting(*row, window, cx) {
                    return;
                }
                let follow = this.follows_link(column, window.modifiers(), cx);
                if this.grid(cx).cell_cursor == Some(cursor) && !follow {
                    return;
                }
                this.update_grid(cx, |grid| grid.cell_cursor = Some(cursor));
                let dataset = this.base(cx) + *row as u64;
                this.status = match this.grid(cx).selection {
                    Some(selection) if selection.focus == dataset => selection.label(),
                    _ => cursor.label(&this.column_names(cx), this.base(cx)),
                };
                if follow {
                    this.go_to_referenced_row(cx);
                }
                cx.notify();
            }
            gpui_kit::component::table::TableEvent::RightClickedCell(row, column) => {
                let column = table.read(cx).delegate().source_column(*column).unwrap_or(*column);
                if this.review_before_selecting(*row, window, cx) {
                    return;
                }
                this.update_grid(cx, |grid| {
                    grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: *row, column })
                });
                let dataset = this.base(cx) + *row as u64;
                if !this
                    .grid(cx)
                    .selection
                    .is_some_and(|selection| selection.contains(dataset))
                {
                    this.click_row(dataset, false, cx);
                }
                this.open_cell_menu(window, cx);
            }
            gpui_kit::component::table::TableEvent::DoubleClickedRow(row) => {
                this.edit_clicked_row(*row, None, window, cx);
            }
            gpui_kit::component::table::TableEvent::DoubleClickedCell(row, column) => {
                let source_column = table.read(cx).delegate().source_column(*column).unwrap_or(*column);
                this.edit_clicked_row(*row, Some(source_column), window, cx);
            }
            _ => {}
        }
    }

    fn subscribe_filter_inputs(pane: &Entity<grid::grid_pane::GridPane>, cx: &mut Context<Self>) {
        let (find, filter) = {
            let filters = &pane.read(cx).filters;
            (filters.find.clone(), filters.filter.clone())
        };
        let owner = pane.downgrade();
        cx.subscribe(&find, move |this, _, event: &InputEvent, cx| {
            let Some(pane) = owner.upgrade() else {
                return;
            };
            if pane != this.active_pane(cx) {
                pane.update(cx, |pane, _| pane.filters.cursor = MatchCursor::default());
                return;
            }
            match event {
                InputEvent::Changed => {
                    this.invalidate_scans();
                    this.update_filters(cx, |filters| filters.cursor = MatchCursor::default());
                    this.status.clear();
                    cx.notify();
                }
                InputEvent::Submit => this.run_find(true, cx),
                InputEvent::Cancel => this.status.clear(),
            }
        })
        .detach();
        let owner = pane.downgrade();
        cx.subscribe(&filter, move |this, _, event: &InputEvent, cx| {
            if owner.upgrade() != Some(this.active_pane(cx)) {
                return;
            }
            match event {
                InputEvent::Changed => {
                    this.invalidate_scans();
                    if this.status == "Filtering…" {
                        this.status.clear();
                    }
                }
                InputEvent::Submit => this.apply_filter(cx),
                InputEvent::Cancel => {}
            }
        })
        .detach();
    }

    fn close_blocker(&self) -> Option<&'static str> {
        if self.fonts.save.is_some() {
            Some("Settings are saving; wait for them to finish before closing the window")
        } else if self.transaction_open() {
            Some("Commit or roll back the transaction before closing the window")
        } else if self.save.busy {
            Some("A save is running; wait for it to finish before closing the window")
        } else if self.diagram_draft_open() {
            Some("Finish or cancel the diagram draft before closing the window")
        } else {
            None
        }
    }

    fn should_allow_window_close(&mut self, cx: &mut Context<Self>) -> bool {
        match self.close_blocker() {
            Some(reason) => {
                self.status = reason.into();
                cx.notify();
                false
            }
            None if self.needs_close_confirmation(cx) => {
                self.close_confirm = true;
                cx.notify();
                false
            }
            None => {
                let saved = self.remember_open_query_draft(cx);
                if !saved {
                    cx.notify();
                }
                saved
            }
        }
    }

    pub(crate) fn request_window_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.should_allow_window_close(cx) {
            window.remove_window();
        }
    }

    fn guard_transaction_close(window: &mut Window, cx: &mut Context<Self>) {
        let owner = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            owner
                .update(cx, |view, cx| view.should_allow_window_close(cx))
                .unwrap_or(true)
        });
    }

    fn init_font_inputs(saved: &font_settings::FontSettings, cx: &mut Context<Self>) -> [Entity<TextInput>; 4] {
        let labels = ["UI font", "Editor font", "Messages font", "Result grid font"];
        let inputs = std::array::from_fn(|index| {
            let label = labels[index];
            cx.new(|cx| TextInput::new("", cx).accessibility_label(label))
        });
        for (index, (input, value)) in inputs
            .iter()
            .zip([
                &saved.ui_family,
                &saved.editor_family,
                &saved.messages_family,
                &saved.grid_family,
            ])
            .enumerate()
        {
            input.update(cx, |input, cx| input.set_content_quiet(value, cx));
            cx.subscribe(input, move |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Changed) {
                    let value = input.read(cx).content().to_string();
                    this.edit_fonts(
                        |fonts| {
                            [
                                &mut fonts.ui_family,
                                &mut fonts.editor_family,
                                &mut fonts.messages_family,
                                &mut fonts.grid_family,
                            ][index]
                                .clone_from(&value);
                        },
                        cx,
                    );
                }
            })
            .detach();
        }
        inputs
    }

    fn init_row_detail_filter(cx: &mut Context<Self>) -> Entity<TextInput> {
        let filter = cx.new(|cx| TextInput::new("Filter fields by name or value", cx));
        cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Changed) {
                cx.notify();
            }
        })
        .detach();
        filter
    }

    fn prepare_window(window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(test)]
        test_config::isolate();
        Self::guard_transaction_close(window, cx);
        cx.observe_self(|view, cx| view.queue_workspace_save(cx)).detach();
        cx.on_app_quit(|view, cx| view.finish_workspace_saves(cx)).detach();
        cx.on_app_quit(|view, cx| {
            let pending = view.fonts.save.take().map(|task| {
                drop(task);
                let settings = view.fonts.settings.clone();
                let generation = view.fonts.save_generation.clone();
                let revision = generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                let lock = view.fonts.save_lock.clone();
                cx.background_executor().spawn(async move {
                    if let Err(error) =
                        panel_state::save_if_current(&lock, &generation, revision, || font_settings::save(&settings))
                    {
                        tracing::warn!(%error, "could not save settings on quit");
                    }
                })
            });
            async move {
                if let Some(task) = pending {
                    task.await;
                }
            }
        })
        .detach();
        if !cfg!(test) {
            Self::persist_window_geometry(window, cx);
        }
    }

    fn with_source(source: Source, started: Instant, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::prepare_window(window, cx);
        let total = source.total();
        let (editor, sql_input, value_editor, sql_mark_revision) = Self::init_query_inputs(window, cx);
        let bookmarks = editor::bookmarks_ui::BookmarkState::install(&sql_input, cx);
        let row_detail_filter = Self::init_row_detail_filter(cx);
        let (sidebar_search, palette_input) = Self::init_chrome_inputs(window, cx);
        let saved_fonts = font_settings::load();
        let query_source: Source = std::sync::Arc::new(crate::catalog_nav::EmptySource("Query".into()));
        let query_table = Self::new_grid_table(cx.weak_entity(), window, cx);
        let query_pane = Self::init_grid_pane(
            panel_state::CellEditState::new(editor.clone(), value_editor.clone()),
            grid::view_state::ViewState::new(Pager::new(0).resized(saved_fonts.page_size), query_source),
            query_table,
            cx,
        );
        let first_table = Self::new_grid_table(cx.weak_entity(), window, cx);
        let table_pane = Self::init_grid_pane(
            panel_state::CellEditState::new(editor, value_editor),
            grid::view_state::ViewState::new(Pager::new(total).resized(saved_fonts.page_size), source),
            first_table,
            cx,
        );
        let surface_focus = SurfaceFocus::new(cx);
        let font_names = installed_font_names(cx);
        let font_inputs = Self::init_font_inputs(&saved_fonts, cx);
        for pane in [&query_pane, &table_pane] {
            let table = pane.read(cx).table.clone();
            table.update(cx, |table, _| table.delegate_mut().display = saved_fonts.display);
        }

        let (approval, host_key) = Self::install_prompts(cx);
        let focus_lost = cx.on_focus_lost(window, |this, window, cx| {
            if this.panes(cx).any(|pane| pane.read(cx).focus.is_focused(window)) {
                window.focus(&this.root_focus, cx);
            }
        });
        let query_tab = cx.new(|_| {
            editor::query_tab::QueryTab::new(
                query_pane,
                sql_input,
                sql_mark_revision,
                panel_state::RunTabs::new(runs::RunSlot::new(first_run(total), None)),
            )
        });
        let view = GridView {
            query_tab,
            table_panes: vec![(
                bookie_gpui::shell::table_info(bookie_gpui::shell::DATA_TABLE),
                table_pane,
            )],
            _focus_lost: focus_lost,
            column_widths: bookie_app_services::column_widths::ColumnWidthStore::open(),
            binary_modes: Default::default(),
            root_focus: cx.focus_handle(),
            queued_drafts: Vec::new(),
            surface_focus,
            saved_filters: Default::default(),
            value_search: Default::default(),
            bookmarks,
            palette: palette_state::PaletteState::new(palette_input),
            favorites: favorites_ui::FavoritesState::default(),
            params: params_ui::ParamsState::default(),
            save: save_ui::SaveState::default(),
            approval,
            transaction: None,
            transaction_starting: false,
            transaction_open_work: Ticket::new(),
            host_key,
            insert: insert_ui::InsertState::default(),
            import: import_ui::ImportState::default(),
            connection_bundle: connection_bundle_ui::BundleState::default(),
            structure: structure_ui::StructureState::default(),
            resolve: resolve_ui::ResolveState::default(),
            sidebar: sidebar_state::SidebarState::new(sidebar_search),
            row_menu: None,
            connection_form: connection_form::ConnectionForm::new(cx),
            notices: notifications::Notices::default(),
            history: Vec::new(),
            history_page: history_view::HistoryPage::new(cx),
            audit_page: audit_page::AuditPage::new(cx),
            snapshot_page: transfer::snapshots_ui::SnapshotPage::new(cx),
            mcp: mcp_ui::McpState::default(),
            panel: panel_state::PanelState::new(DEFAULT_RESULT_RATIO),
            fonts: panel_state::FontState::new(saved_fonts, default_font(&font_names).into(), font_names),
            font_inputs,
            export: panel_state::ExportState::default(),
            measure: measure::Measure::new(started),
            keystroke_hook: None,
            selection_stats_cache: selection_stats_ui::SelectionStatsCache::default(),
            focus_editor: false,
            restore_grid_focus: false,
            continuous: false,
            grid_is_query: false,
            search: panel_state::SearchState::new(),
            detail_open: false,
            image_cache: Default::default(),
            row_detail_open: false,
            fk_peek: None,
            fk_peek_work: Ticket::new(),
            fk_choices: None,
            fk_label_work: Ticket::new(),
            fk_label_requests: Default::default(),
            connection_info: None,
            closed_drafts: Self::closed_draft_store(),
            workspace: connection::workspace_tabs::WorkspaceSync::open(),
            recovered_query_context: None,
            table_sizes: Default::default(),
            row_inspector: Default::default(),
            wrap_text: false,
            recording_shortcut: None,
            replace: Default::default(),
            pending_sequence: None,
            pending_shortcut: None,
            settings_page: (keyboard_settings_ui::SettingsPage::Appearance, 0),
            row_detail_filter,
            row_detail_hide_null: false,
            catalog: Catalog::synthetic(),
            live: None,
            schema_context: None,
            keymap: Keymap::default(),
            keymap_ignored: Vec::new(),
            editor_hint: editor_placeholder(&Keymap::default()),
            tabs: Tabs::default(),
            window_title_state: None,
            tab_scroll: ScrollHandle::new(),
            sql_snippets: cfg!(test).then(Vec::new),
            viewport_rows: 10,
            dark_mode: Theme::current(cx).dark,
            privacy_mode: false,
            privacy_preference: Default::default(),
            connections: Vec::new(),
            connection_list: Ticket::new(),
            home_focus: Default::default(),
            check_histories: Vec::new(),
            loads: Ticket::new(),
            table_load_owner: None,
            tool_jobs: HashMap::new(),
            queries: Ticket::new(),
            scans: Ticket::new(),
            counts: Ticket::new(),
            charts: Ticket::new(),
            pending_cancel_process: false,
            close_confirm: false,
            cancel_confirm: None,
            discard_draft_confirm: None,
            transaction_confirm: None,
            replace_query_confirm: None,
            whats_new: None,
            status: String::new(),
            status_owner: None,
        };
        if !cfg!(test) {
            GridView::load_sql_snippets(cx);
        }
        view
    }

    fn closed_draft_store() -> Option<bookie_app_services::closed_drafts::ClosedDraftStore> {
        if cfg!(test) {
            Some(bookie_app_services::closed_drafts::ClosedDraftStore::memory())
        } else {
            bookie_app_services::closed_drafts::ClosedDraftStore::open()
        }
    }

    fn install_prompts(cx: &mut Context<Self>) -> (approval_ui::ApprovalUi, host_key_ui::HostKeyUi) {
        let (approval, approval_inbox) = approval_ui::ApprovalUi::new();
        Self::watch_approvals(approval_inbox, cx);
        let (host_key, host_key_inbox) = host_key_ui::HostKeyUi::new();
        Self::watch_host_keys(host_key_inbox, cx);
        (approval, host_key)
    }

    fn persist_window_geometry(window: &mut Window, cx: &mut Context<Self>) {
        let (sender, receiver) = std::sync::mpsc::channel::<()>();
        let latest = std::sync::Arc::new(std::sync::Mutex::new(
            None::<bookie_gpui::window_geometry::WindowGeometry>,
        ));
        let background_latest = latest.clone();
        std::thread::spawn(move || {
            while receiver.recv().is_ok() {
                while receiver.recv_timeout(std::time::Duration::from_millis(300)).is_ok() {}
                if let Ok(geometry) = background_latest.lock()
                    && let Some(geometry) = *geometry
                    && let Err(error) = geometry.save()
                {
                    tracing::warn!(%error, "could not save window geometry");
                }
            }
        });
        let window_id = window.window_handle().window_id();
        let closing_latest = latest.clone();
        let observer_latest = latest.clone();
        cx.on_window_closed(move |_, id| {
            if id == window_id
                && let Ok(geometry) = closing_latest.lock()
                && let Some(geometry) = *geometry
                && let Err(error) = geometry.save()
            {
                tracing::warn!(%error, "could not save window geometry");
            }
        })
        .detach();
        cx.on_app_quit(move |_, _| {
            if let Ok(geometry) = latest.lock()
                && let Some(geometry) = *geometry
                && let Err(error) = geometry.save()
            {
                tracing::warn!(%error, "could not save window geometry");
            }
            async {}
        })
        .detach();
        cx.observe_window_bounds(window, move |_, window, _| {
            let bounds = window.window_bounds().get_bounds();
            let geometry = bookie_gpui::window_geometry::WindowGeometry {
                x: bounds.origin.x.into(),
                y: bounds.origin.y.into(),
                width: bounds.size.width.into(),
                height: bounds.size.height.into(),
                maximized: matches!(window.window_bounds(), WindowBounds::Maximized(_)),
            };
            if let Ok(mut latest) = observer_latest.lock() {
                *latest = Some(geometry);
                let _ = sender.send(());
            }
        })
        .detach();
    }

    fn dataset_count(&self, cx: &App) -> u64 {
        if matches!(self.tabs.current(), Tab::Query) && self.runs(cx).slots.is_empty() {
            return 0;
        }
        self.grid(cx).dataset_count()
    }

    fn window(&self, cx: &App) -> std::ops::Range<u64> {
        if self.continuous {
            0..self.dataset_count(cx)
        } else {
            self.page_window(cx)
        }
    }

    fn page_window(&self, cx: &App) -> std::ops::Range<u64> {
        let window = self.grid(cx).pager.window();
        let total = self.dataset_count(cx);
        window.start.min(total)..window.end.min(total)
    }

    fn base(&self, cx: &App) -> u64 {
        self.window(cx).start
    }

    fn visible_count(&self, cx: &App) -> usize {
        if let Some(diff) = &self.grid(cx).compare {
            return diff.rows.len();
        }
        let window = self.window(cx);
        (window.end - window.start) as usize
    }

    fn source_row(&self, dataset_index: u64, cx: &App) -> u64 {
        let grid = self.grid(cx);
        if let Some(order) = &grid.local_order {
            return order
                .get(dataset_index as usize)
                .map_or(dataset_index, |index| u64::from(*index));
        }
        match &grid.mode {
            Mode::All => dataset_index,
            Mode::Filtered { kept, .. } => kept
                .get(dataset_index as usize)
                .map_or(dataset_index, |index| u64::from(*index)),
        }
    }

    fn dataset_index_of(&self, source: u64, cx: &App) -> Option<u64> {
        let grid = self.grid(cx);
        if let Some(order) = &grid.local_order {
            return order
                .iter()
                .position(|index| u64::from(*index) == source)
                .map(|index| index as u64);
        }
        match &grid.mode {
            Mode::All => Some(source),
            Mode::Filtered { kept, .. } => kept.binary_search(&(source as u32)).ok().map(|index| index as u64),
        }
    }

    fn click_row(&mut self, dataset_index: u64, shift: bool, cx: &mut App) {
        let selection = self.update_grid(cx, |grid| {
            grid.selection = Some(Selection::after_click(grid.selection, dataset_index, shift));
            grid.selection
        });
        self.status = selection.map(Selection::label).unwrap_or_default();
    }

    fn set_mode(&mut self, mode: Mode, cx: &mut App) {
        self.update_grid(cx, |grid| grid.set_mode(mode));
    }

    fn resize_pages(&mut self, size: u64, cx: &mut App) {
        self.update_all_pagers(|pager| *pager = pager.resized(size), cx);
    }

    fn toggle_append_pages(&mut self, cx: &mut App) {
        let append = !self.grid(cx).pager.append;
        self.update_all_pagers(|pager| pager.append = append, cx);
    }

    fn reset_pane_view(pane: &Entity<grid::grid_pane::GridPane>, source: Source, cx: &mut App) {
        pane.update(cx, |pane, _| pane.view.show_source(source));
    }

    fn note_frame(&mut self) {
        let now = Instant::now();
        if !self.measure.first_frame_reported {
            self.measure.first_frame_reported = true;
            if std::env::var_os("BOOKIE_PROTOTYPE_ROWS").is_some() {
                let _ = writeln!(
                    std::io::stdout(),
                    "PROTOTYPE_FIRST_FRAME ms={}",
                    self.measure.started.elapsed().as_millis()
                );
            }
        }
        if let (true, Some(last)) = (self.measure.measuring, self.measure.last_frame) {
            self.measure.frame_intervals.push(now - last);
        }
        self.measure.last_frame = Some(now);
    }

    fn begin_background<T: Send + 'static>(
        &mut self,
        work_kind: Work,
        cx: &mut Context<Self>,
        work: impl FnOnce(CancellationToken) -> T + Send + 'static,
        apply: impl FnOnce(&mut Self, T) + 'static,
    ) {
        self.begin_background_with_context(work_kind, cx, work, move |this, result, _| apply(this, result));
    }

    fn begin_background_with_context<T: Send + 'static>(
        &mut self,
        work_kind: Work,
        cx: &mut Context<Self>,
        work: impl FnOnce(CancellationToken) -> T + Send + 'static,
        apply: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) {
        let owner_tab = self.tabs.current().clone();
        match work_kind {
            Work::Load => self.invalidate_load(),
            Work::Tool(kind) => self.tool_jobs.entry(kind).or_default().invalidate(),
            Work::Query => self.invalidate_query(cx),
            Work::Scan => self.invalidate_scans(),
            Work::Count => self.counts.invalidate(),
            Work::Chart => self.charts.invalidate(),
        }
        let ticket = match work_kind {
            Work::Load => &mut self.loads,
            Work::Tool(kind) => self.tool_jobs.entry(kind).or_default(),
            Work::Query => &mut self.queries,
            Work::Scan => &mut self.scans,
            Work::Count => &mut self.counts,
            Work::Chart => &mut self.charts,
        };
        let generation = ticket.generation;
        let cancel = CancellationToken::new();
        ticket.cancel = cancel.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { work(cancel) }).await;
            this.update(cx, |this, cx| {
                let current = match work_kind {
                    Work::Load => Some(this.loads.generation),
                    Work::Tool(kind) => this.tool_jobs.get(&kind).map(|ticket| ticket.generation),
                    Work::Query => Some(this.queries.generation),
                    Work::Scan => Some(this.scans.generation),
                    Work::Count => Some(this.counts.generation),
                    Work::Chart => Some(this.charts.generation),
                };
                if current == Some(generation) {
                    if matches!(work_kind, Work::Load) {
                        this.table_load_owner = None;
                    }
                    let still_on_owner_tab = this.tabs.current() == &owner_tab;
                    let status = this.status.clone();
                    let status_owner = this.status_owner.clone();
                    apply(this, result, cx);
                    if !still_on_owner_tab && this.status != status {
                        this.status = status;
                        this.status_owner = status_owner;
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn invalidate_background(&mut self) {
        self.invalidate_load();
        self.invalidate_tools();
        self.clear_fk_peek();
    }

    fn invalidate_tools(&mut self) {
        for ticket in self.tool_jobs.values_mut() {
            ticket.invalidate();
        }
        self.invalidate_snapshot_state();
    }

    fn invalidate_load(&mut self) {
        self.table_load_owner = None;
        self.loads.invalidate();
        self.invalidate_grid_work();
    }

    fn cancel_table_load(&mut self, table: &bookie_core::TableInfo) {
        if let Some((owner, status)) = &self.table_load_owner
            && owner == table
        {
            if &self.status == status {
                self.status.clear();
            }
            self.table_load_owner = None;
            self.loads.invalidate();
        }
    }

    fn invalidate_grid_work(&mut self) {
        self.cancel_fk_labels();
        self.clear_chart();
        self.invalidate_scans();
        self.counts.invalidate();
        self.charts.invalidate();
    }

    fn invalidate_query(&mut self, cx: &App) {
        self.queries.invalidate();
        for stream in self.runs(cx).slots.iter().filter_map(runs::RunSlot::streamed) {
            stream.finish(bookie_results::stream_page_cache::StreamTerminal::Cancelled);
        }
        self.panel.running = None;
        self.panel.long_running_notice_sent = false;
        self.panel.explaining = false;
    }

    fn invalidate_scans(&mut self) {
        self.scans.invalidate();
    }

    fn next_page(&mut self, cx: &mut App) -> bool {
        let continuous = self.continuous;
        self.update_page(cx, |pager| {
            if !continuous && pager.can_next() {
                pager.next();
            }
        })
    }

    fn previous_page(&mut self, cx: &mut App) -> bool {
        let continuous = self.continuous;
        self.update_page(cx, |pager| {
            if !continuous && pager.can_previous() {
                pager.previous();
            }
        })
    }

    fn first_page(&mut self, cx: &mut App) {
        self.update_page(cx, Pager::first);
    }

    fn last_page(&mut self, cx: &mut App) {
        self.update_page(cx, Pager::last);
    }

    fn update_page(&mut self, cx: &mut App, update: impl FnOnce(&mut Pager)) -> bool {
        self.update_grid_pager(update, cx)
    }

    fn update_grid_pager(&mut self, update: impl FnOnce(&mut Pager), cx: &mut App) -> bool {
        let previous_status = self.active_cell_status(cx);
        let continuous = self.continuous;
        let changed = self.update_grid(cx, |grid| grid.update_pager(continuous, update));
        if changed {
            self.restore_active_cell_status(previous_status, cx);
        }
        changed
    }

    fn update_all_pagers(&mut self, update: impl Fn(&mut Pager), cx: &mut App) {
        let previous_status = self.active_cell_status(cx);
        let continuous = self.continuous;
        for pane in self.panes(cx) {
            pane.update(cx, |pane, _| pane.view.update_pager(continuous, |pager| update(pager)));
        }
        self.restore_active_cell_status(previous_status, cx);
    }

    fn active_cell_status(&self, cx: &App) -> Option<String> {
        self.grid(cx)
            .cell_cursor
            .map(|cursor| cursor.label(&self.column_names(cx), self.base(cx)))
    }

    fn restore_active_cell_status(&mut self, previous: Option<String>, cx: &App) {
        if previous.as_deref() == Some(self.status.as_str()) {
            self.status = self.active_cell_status(cx).unwrap_or_default();
        }
    }

    fn active_pane(&self, cx: &App) -> Entity<grid::grid_pane::GridPane> {
        if self.grid_is_query {
            self.query_pane(cx)
        } else {
            self.shown_table_pane(cx)
        }
    }

    fn panes<'a>(&'a self, cx: &App) -> impl Iterator<Item = Entity<grid::grid_pane::GridPane>> + use<'a> {
        std::iter::once(self.query_pane(cx)).chain(self.table_panes.iter().map(|(_, pane)| pane.clone()))
    }

    fn cell_edit<'a>(&self, cx: &'a App) -> &'a panel_state::CellEditState {
        &self.active_pane(cx).read(cx).cell_edit
    }

    fn update_cell_edit<R>(&self, cx: &mut App, update: impl FnOnce(&mut panel_state::CellEditState) -> R) -> R {
        self.active_pane(cx).update(cx, |pane, _| update(&mut pane.cell_edit))
    }

    fn filters<'a>(&self, cx: &'a App) -> &'a grid::filter_state::FilterState {
        &self.active_pane(cx).read(cx).filters
    }

    fn update_filters<R>(&self, cx: &mut App, update: impl FnOnce(&mut grid::filter_state::FilterState) -> R) -> R {
        self.active_pane(cx).update(cx, |pane, _| update(&mut pane.filters))
    }

    fn server_filter<'a>(&self, cx: &'a App) -> &'a server_filter_ui::ServerFilterState {
        &self.shown_table_pane(cx).read(cx).filters.server
    }

    fn update_server_filter<R>(
        &self,
        cx: &mut App,
        update: impl FnOnce(&mut server_filter_ui::ServerFilterState) -> R,
    ) -> R {
        self.shown_table_pane(cx)
            .update(cx, |pane, _| update(&mut pane.filters.server))
    }

    fn grid<'a>(&self, cx: &'a App) -> &'a grid::view_state::ViewState {
        &self.active_pane(cx).read(cx).view
    }

    fn update_grid<R>(&self, cx: &mut App, update: impl FnOnce(&mut grid::view_state::ViewState) -> R) -> R {
        self.active_pane(cx).update(cx, |pane, _| update(&mut pane.view))
    }

    fn table(&self, cx: &App) -> Entity<gpui_kit::component::table::TableState<grid_table::GridDelegate>> {
        self.active_pane(cx).read(cx).table.clone()
    }

    fn table_focus(&self, cx: &App) -> FocusHandle {
        self.active_pane(cx).read(cx).focus.clone()
    }

    fn synced_width(&self, cx: &App) -> f32 {
        self.active_pane(cx).read(cx).synced_width
    }

    fn focus_grid(&self, window: &mut Window, cx: &mut App) {
        let target = if self.shows_grid() {
            self.table_focus(cx)
        } else {
            self.root_focus.clone()
        };
        window.focus(&target, cx);
    }

    fn place_cursor(&mut self, cursor: Option<Cursor>, cx: &mut App) {
        self.update_grid(cx, |grid| grid.cell_cursor = cursor);
        let Some(cursor) = cursor else { return };
        self.status = cursor.label(&self.column_names(cx), self.base(cx));
    }

    fn column_names(&self, cx: &App) -> Vec<String> {
        self.grid(cx)
            .source
            .columns()
            .iter()
            .map(|column| column.name.clone())
            .collect()
    }
}

pub fn flex_cell(width: f32) -> Div {
    div()
        .flex()
        .items_center()
        .h_full()
        .px_2()
        .flex_basis(px(width))
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .min_w(px(width * 0.4))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

pub fn fixed_cell(width: f32, text: String) -> Div {
    div()
        .flex()
        .items_center()
        .h_full()
        .px_2()
        .w(px(width))
        .flex_none()
        .overflow_hidden()
        .child(text)
}

pub fn cell_div(width: f32, text: String) -> Div {
    flex_cell(width).child(text)
}

fn right_aligned(numeric_column: bool, cell: &Cell) -> bool {
    numeric_cell(cell) || (numeric_column && matches!(cell, Cell::Null))
}

fn numeric_cell(cell: &Cell) -> bool {
    use bookie_gpui::type_colors::{TypeKind, type_kind};
    matches!(type_kind(cell), Some(TypeKind::Integer | TypeKind::Numeric))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_capped_load_is_marked_with_a_plus_in_the_title() {
        assert_eq!(
            render::page_summary(100_000, true, Some((1, 5_000))),
            "Rows 1–5,000 of ≥ 100,000"
        );
        assert_eq!(render::page_summary(40, false, None), "40 rows");
        assert_eq!(render::page_summary(1_500, true, None), "≥ 1,500 rows");
        assert_eq!(render::page_summary(0, false, None), "0 rows");
    }

    #[test]
    fn the_compact_pager_label_keeps_the_range_and_an_honest_total() {
        assert_eq!(
            render::compact_page_summary(1_000_000, true, Some((1, 5_000))),
            "1–5,000 of ≥ 1,000,000"
        );
        assert_eq!(render::compact_page_summary(40, false, Some((1, 20))), "1–20 of 40");
        assert_eq!(render::compact_page_summary(1_500, true, None), "≥ 1,500 rows");
        assert_eq!(render::compact_page_summary(7, false, None), "7 rows");
    }

    #[test]
    fn only_numeric_cells_use_right_alignment() {
        assert!(numeric_cell(&Cell::Int(7)));
        assert!(numeric_cell(&Cell::Float(7.5)));
        assert!(numeric_cell(&Cell::Decimal("7.50".parse().unwrap())));
        assert!(numeric_cell(&bookie_core::Value::Decimal("7.50".parse().unwrap())));
        assert!(!numeric_cell(&Cell::Text("7".into())));
        assert!(!numeric_cell(&Cell::Null));
    }

    #[test]
    fn a_null_in_a_numeric_column_aligns_with_the_numbers() {
        assert!(right_aligned(true, &Cell::Null));
        assert!(!right_aligned(false, &Cell::Null));
        assert!(!right_aligned(true, &Cell::Text("7".into())));
    }
}

fn open_requested_start_tab(view: &Entity<GridView>, name: &str, cx: &mut App) {
    view.update(cx, |view, cx| {
        match name {
            "settings" => view.tabs.open_settings(),
            "query" => view.tabs.open_query(),
            _ => return,
        }
        view.sync_grid_owner(cx);
    });
}

const STATEMENT_LOG_TARGET: &str = "sqlx::query";

fn log_filter(requested: Option<&str>) -> tracing_subscriber::EnvFilter {
    use tracing_subscriber::EnvFilter;
    let filter = requested
        .and_then(|requested| EnvFilter::try_new(requested).ok())
        .unwrap_or_else(|| EnvFilter::new("warn"));
    if requested.is_some_and(|requested| requested.contains(STATEMENT_LOG_TARGET)) {
        return filter;
    }
    match format!("{STATEMENT_LOG_TARGET}=off").parse() {
        Ok(directive) => filter.add_directive(directive),
        Err(_) => filter,
    }
}

fn init_logging() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(log_filter(std::env::var("RUST_LOG").ok().as_deref()))
        .init();
}

#[cfg(test)]
mod logging_tests {
    use std::sync::{Arc, Mutex};

    struct Capture(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if let Ok(mut buffer) = self.0.lock() {
                buffer.extend_from_slice(bytes);
            }
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn emitted(requested: Option<&str>) -> String {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        let writer = buffer.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || Capture(writer.clone()))
            .with_env_filter(super::log_filter(requested))
            .finish();
        tracing::subscriber::with_default(subscriber, || {
            tracing::warn!(target: "sqlx::query", "SELECT secret FROM accounts");
            tracing::warn!(target: "bookie_gpui", "ordinary warning");
        });
        let bytes = buffer.lock().map(|buffer| buffer.clone()).unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    #[test]
    fn statement_text_is_not_logged_by_default_but_other_warnings_are() {
        let output = emitted(None);
        assert!(!output.contains("SELECT secret"), "{output}");
        assert!(output.contains("ordinary warning"), "{output}");
    }

    #[test]
    fn an_explicit_statement_log_request_is_respected() {
        assert!(emitted(Some("sqlx::query=warn")).contains("SELECT secret"));
    }
}

#[cfg(test)]
mod crypto_provider_tests {
    #[test]
    fn gpui_initializes_rustls_before_a_tls_client_config_is_built() {
        bookie_app_services::initialize_process_crypto();
        let _config = rustls::ClientConfig::builder()
            .with_root_certificates(rustls::RootCertStore::empty())
            .with_no_client_auth();
    }

    #[test]
    fn main_initializes_the_crypto_provider_first() {
        let source = include_str!("main.rs");
        let body = source.split("\nfn main() {\n").nth(1).expect("main exists");
        let first = body.lines().next().expect("main has a body").trim();
        assert_eq!(first, "bookie_app_services::initialize_process_crypto();");
    }
}

fn main() {
    bookie_app_services::initialize_process_crypto();
    bookie_app_services::use_user_state();
    let started = Instant::now();
    init_logging();
    let (open_inbox, open_requests) = external_open_requests::Inbox::new();
    #[cfg(target_os = "linux")]
    let instance_shutdown = {
        let arguments = std::env::args_os().skip(1).collect::<Vec<_>>();
        match external_open_requests::linux::start_or_forward(&arguments, open_inbox.clone()) {
            Ok(external_open_requests::linux::InstanceRole::Forwarded) => return,
            Ok(external_open_requests::linux::InstanceRole::Primary(shutdown)) => Some(shutdown),
            Err(error) => {
                tracing::warn!(%error, "could not forward open requests to a running instance");
                None
            }
        }
    };
    let total = rows_from(std::env::var("BOOKIE_PROTOTYPE_ROWS").ok().as_deref());
    let synthetic = std::env::var_os("BOOKIE_PROTOTYPE_ROWS").is_some();
    let live = live_source();
    let privacy = bookie_app_services::gpui_config_path("screen-sharing-privacy.json")
        .ok()
        .map(|path| {
            let initial = ui::privacy_preference::PrivacyPreference::initial(&path);
            (path, initial)
        });
    let (keymap, keymap_ignored) = load_keymap();
    let connections = if live.is_some() {
        Vec::new()
    } else {
        bookie_gpui::live::saved_connections().unwrap_or_else(|error| {
            tracing::warn!(%error, "saved connections unavailable");
            Vec::new()
        })
    };
    let autoscroll: u32 = env_number("BOOKIE_PROTOTYPE_AUTOSCROLL").unwrap_or(0);
    let width: f32 = env_number("BOOKIE_PROTOTYPE_WIDTH").unwrap_or(1100.0);
    let height: f32 = env_number("BOOKIE_PROTOTYPE_HEIGHT").unwrap_or(800.0);
    let explicit_window_size =
        std::env::var_os("BOOKIE_PROTOTYPE_WIDTH").is_some() || std::env::var_os("BOOKIE_PROTOTYPE_HEIGHT").is_some();
    let application = gpui_platform::application().with_assets(assets::Assets);
    let url_inbox = open_inbox.clone();
    application.on_open_urls(move |urls| {
        url_inbox.enqueue(urls.into_iter().map(std::ffi::OsString::from).collect());
    });
    application.run(move |cx: &mut App| {
        #[cfg(target_os = "linux")]
        if let Some(shutdown) = instance_shutdown {
            cx.on_app_quit(move |_| {
                shutdown.stop();
                async {}
            })
            .detach();
        }
        gpui_kit::init(cx);
        text_input::bind_keys(cx);
        cx.bind_keys([gpui::KeyBinding::new(
            "ctrl-space",
            gpui_kit::component::input::ShowCompletions,
            Some("Input && mode == editor"),
        )]);
        ui_theme::load_bundled_themes(cx);
        let settings = font_settings::load();
        ui_theme::apply_editor_size(settings.editor_size, cx);
        match std::env::var("BOOKIE_PROTOTYPE_THEME").ok() {
            Some(name) => Theme::named(Some(&name)).install(cx),
            None if picker::install_theme(&settings.theme, cx) => {}
            None => Theme::named(None).install(cx),
        }
        let saved = if explicit_window_size {
            None
        } else {
            bookie_gpui::window_geometry::WindowGeometry::load()
        };
        let saved = saved.filter(|saved| {
            cx.displays().iter().any(|display| {
                let bounds = display.bounds();
                let x = f32::from(bounds.origin.x);
                let y = f32::from(bounds.origin.y);
                saved.visible_on(x, y, bounds.size.width.into(), bounds.size.height.into())
            })
        });
        let initial_window_size = if explicit_window_size {
            size(px(width), px(height))
        } else {
            cx.primary_display().map_or_else(
                || size(px(width), px(height)),
                |display| {
                    let display_size = display.bounds().size;
                    let (width, height) = bookie_gpui::window_geometry::initial_size(
                        f32::from(display_size.width),
                        f32::from(display_size.height),
                    );
                    size(px(width), px(height))
                },
            )
        };
        let bounds = saved.map_or_else(
            || Bounds::centered(None, initial_window_size, cx),
            |saved| {
                Bounds::new(
                    gpui::point(px(saved.x), px(saved.y)),
                    size(px(saved.width), px(saved.height)),
                )
            },
        );
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(if saved.is_some_and(|saved| saved.maximized) {
                    WindowBounds::Maximized(bounds)
                } else {
                    WindowBounds::Windowed(bounds)
                }),
                app_id: Some("com.bookie.linux".into()),
                ..Default::default()
            },
            move |window, cx| {
                let view = cx.new(|cx| match live.clone() {
                    Some(table) => {
                        let mut view = GridView::with_source(table.clone(), started, window, cx);
                        view.attach_live_and_start_fk_labels(table, cx);
                        view
                    }
                    None if synthetic => GridView::new(total, started, window, cx),
                    None => GridView::new_home(started, window, cx),
                });
                view.update(cx, |view, cx| view.request_connection_info(cx));
                view.update(cx, |view, cx| view.focus_grid(window, cx));
                launch_request::subscribe_external_requests(&view, open_inbox, open_requests, cx);
                view.update(cx, |view, cx| {
                    if let Some((path, initial)) = &privacy {
                        view.watch_privacy(path.clone(), *initial, cx);
                    }
                    view.reload_history(cx);
                    view.refresh_favorites(cx);
                    view.apply_loaded_keymap(keymap.clone(), keymap_ignored.clone());
                    view.connections = connections.clone();
                    launch_request::apply_launch_options(view, live.is_some(), cx);
                    view.announce_whats_new(cx);
                });
                if let Ok(start_tab) = std::env::var("BOOKIE_PROTOTYPE_START") {
                    open_requested_start_tab(&view, &start_tab, cx);
                }
                if autoscroll > 0 {
                    view.update(cx, |view, cx| view.start_autoscroll(autoscroll, cx));
                }
                cx.new(|cx| gpui_kit::base::Root::new(view, window, cx))
            },
        );
        if let Err(error) = opened {
            tracing::error!(%error, "could not open a window");
            std::process::exit(2);
        }
    });
}

#[cfg(test)]
mod ui_tests;

fn load_keymap() -> (Keymap, Vec<String>) {
    let Some(path) = bookie_app_services::config_io::xdg_config_path("gpui-keymap.json") else {
        return (Keymap::default(), Vec::new());
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return (Keymap::default(), Vec::new());
    };
    Keymap::load_overrides(&text).unwrap_or_else(|error| {
        tracing::warn!(%error, path = %path.display(), "ignoring file");
        (Keymap::default(), Vec::new())
    })
}

fn launch_origin() -> Option<bookie_gpui::live::Origin> {
    use bookie_gpui::live::Origin;
    match (
        std::env::var("BOOKIE_PROTOTYPE_FILE").ok(),
        std::env::var("BOOKIE_PROTOTYPE_CONNECTION").ok(),
    ) {
        (Some(path), _) => Some(Origin::File(path.into())),
        (None, Some(connection)) => Some(Origin::Saved(connection)),
        (None, None) => None,
    }
}

fn live_source() -> Option<std::sync::Arc<bookie_gpui::live::LiveTable>> {
    use bookie_gpui::live::{LiveSession, Origin};
    let table = std::env::var("BOOKIE_PROTOTYPE_TABLE").ok()?;
    let origin = match (
        std::env::var("BOOKIE_PROTOTYPE_FILE").ok(),
        std::env::var("BOOKIE_PROTOTYPE_CONNECTION").ok(),
    ) {
        (Some(path), _) => Origin::File(path.into()),
        (None, Some(connection)) => Origin::Saved(connection),
        (None, None) => return None,
    };
    let session = match LiveSession::open(&origin) {
        Ok(session) => session,
        Err(error) => {
            tracing::error!(%error, "could not open live source");
            std::process::exit(2);
        }
    };
    let tables = session.tables();
    let Some(target) = tables
        .iter()
        .find(|candidate| candidate.name == table || table_label(candidate) == table)
    else {
        tracing::error!(%table, "could not find table");
        std::process::exit(2);
    };
    match session.load_table(target, bookie_gpui::live::ROW_CAP) {
        Ok(live) => Some(std::sync::Arc::new(live)),
        Err(error) => {
            tracing::error!(%table, %error, "could not read table");
            std::process::exit(2);
        }
    }
}
