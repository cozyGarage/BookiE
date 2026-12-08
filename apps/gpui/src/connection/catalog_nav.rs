use std::sync::Arc;

use bookie_app_services::sort_keys::SortKeys;
use bookie_app_services::structure_change_plan::StructureChangeKind;
use bookie_core::TableInfo;
use bookie_gpui::live::{LiveSession, LiveTable, Origin, ROW_CAP};
use bookie_gpui::model::{Cell, ColumnMeta, Diff, FindResult, Predicate};
use bookie_gpui::shell::{Catalog, Tab, table_info, table_label};
use bookie_gpui::source::{ResultSource, Source};
use gpui::{Context, Window};
use tokio_util::sync::CancellationToken;

use crate::{GridView, Mode, Work};

fn sort_label(keys: &SortKeys) -> String {
    keys.keys()
        .iter()
        .map(|key| key.column.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) enum TableOpenAction {
    Data,
    Structure,
    CreateScript,
    Export,
    ReviewDraft(uuid::Uuid),
    Empty,
    Drop,
}

impl GridView {
    pub(crate) fn table_sort<'a>(&'a self, table: &TableInfo, cx: &'a gpui::App) -> Option<&'a SortKeys> {
        self.table_pane_for(table)?.read(cx).view.table_sort.as_ref()
    }

    pub(crate) fn remember_table_sort(&mut self, table: &TableInfo, sort: Option<SortKeys>, cx: &mut gpui::App) {
        if let Some(pane) = self.table_pane_for(table) {
            pane.update(cx, |pane, _| {
                pane.view.table_sort = sort.filter(|sort| !sort.is_empty())
            });
        }
    }

    pub(crate) fn reject_table_edits(&mut self, cx: &gpui::App) -> bool {
        if self.save.busy {
            self.status = "A save is running; wait for it to finish first".into();
            return true;
        }
        if !Self::pane_has_edits(&self.shown_table_pane(cx), cx) {
            return false;
        }
        self.status = "Discard all view-only edits using Commands before reloading or sorting".into();
        true
    }

    fn uses_local_sort(&self) -> bool {
        self.grid_is_query
            || self
                .live
                .as_ref()
                .is_some_and(|session| !bookie_gpui::live::supports_server_table_sort(&session.driver_id))
    }

    pub(crate) fn sort_current_column(
        &mut self,
        column_index: usize,
        column: &str,
        ascending: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        let keys = SortKeys::replaced_by(column, ascending);
        self.apply_sort_keys(keys, Some(column_index), cx);
    }

    pub(crate) fn click_sort_column(
        &mut self,
        column_index: usize,
        column: &str,
        add_key: bool,
        cx: &mut Context<Self>,
    ) {
        let current = self.current_sort(cx).cloned().unwrap_or_default();
        if add_key {
            match current.cycled(column) {
                Ok(keys) => self.apply_sort_keys(keys, Some(column_index), cx),
                Err(error) => {
                    self.status = error.to_string();
                    cx.notify();
                }
            }
            return;
        }
        let next = match current.ascending_for(column) {
            None => Some(true),
            Some(true) => Some(false),
            Some(false) => None,
        };
        self.sort_current_column(column_index, column, next, cx);
    }

    pub(crate) fn apply_sort_keys(&mut self, keys: SortKeys, hint: Option<usize>, cx: &mut Context<Self>) {
        if self.uses_local_sort() {
            self.sort_current_result(keys, hint, cx);
        } else {
            self.sort_current_table(keys, cx);
        }
    }

    fn sort_current_table(&mut self, keys: SortKeys, cx: &mut Context<Self>) {
        self.table(cx).update(cx, |table, cx| table.refresh(cx));
        let Some(session) = self
            .live
            .clone()
            .filter(|session| bookie_gpui::live::supports_server_table_sort(&session.driver_id))
        else {
            self.status = "Server-side table sorting is not available for this connection".into();
            return;
        };
        let Tab::Table(table) = self.tabs.current().clone() else {
            return;
        };
        if self.reject_table_edits(cx) {
            cx.notify();
            return;
        }
        let pane = self.shown_table_pane(cx);
        let label = sort_label(&keys);
        let sort = (!keys.is_empty()).then(|| keys.clone());
        let current_session = session.clone();
        let current_table = table.clone();
        let requested_sort = sort.clone();
        let active_tab = self.tabs.current().clone();
        let where_sql = self.table_where(&table, cx);
        let sorting_status = format!("Sorting {label}…");
        self.status.clone_from(&sorting_status);
        let owner = (table.clone(), sorting_status.clone());
        self.begin_background_with_context(
            Work::Load,
            cx,
            move |cancel| {
                session
                    .load_table_where_controlled(&table, ROW_CAP, sort.as_ref(), &where_sql, &cancel)
                    .map(|loaded| Arc::new(loaded) as Source)
            },
            move |this, result, cx| {
                if !this.is_current_session(&current_session)
                    || this.table_pane_for(&current_table) != Some(&pane)
                    || this.grid_is_query
                    || this.tabs.current() != &active_tab
                {
                    if this.status == sorting_status {
                        this.status.clear();
                    }
                    return;
                }
                match result {
                    Ok(source) => {
                        if this.reject_table_edits(cx) {
                            return;
                        }
                        this.remember_table_sort(&current_table, requested_sort, cx);
                        if this.show_loaded_table(current_table, source, cx) {
                            this.start_fk_labels(cx);
                        }
                    }
                    Err(message) => this.report_failure(&format!("sort {label}"), &message),
                }
            },
        );
        self.table_load_owner = Some(owner);
    }

    fn sort_current_result(&mut self, keys: SortKeys, hint: Option<usize>, cx: &mut Context<Self>) {
        if self.grid(cx).compare.is_some() {
            self.status = "Sorting is not available in a comparison view".into();
            cx.notify();
            return;
        }
        if keys.is_empty() {
            self.update_grid(cx, |grid| grid.set_local_order(None, None));
            self.status = "Restored the result's original row order".into();
            self.table(cx).update(cx, |table, cx| table.refresh(cx));
            cx.notify();
            return;
        }
        let order = match crate::local_sort::resolve_keys(self.grid(cx).source.columns(), &keys, hint) {
            Ok(order) => order,
            Err(message) => {
                self.report_failure("sort", &message);
                cx.notify();
                return;
            }
        };
        if self.grid(cx).source.is_partial() {
            self.status = "This result is partial; sorting it could imply an incomplete order".into();
            cx.notify();
            return;
        }
        let row_count = self.dataset_count(cx);
        if row_count > crate::local_sort::MAX_LOCAL_SORT_ROWS {
            self.status = format!(
                "Local sorting is limited to {} rows; this result has {}",
                crate::thousands(crate::local_sort::MAX_LOCAL_SORT_ROWS),
                crate::thousands(row_count)
            );
            cx.notify();
            return;
        }
        let source_indices = match &self.grid(cx).mode {
            Mode::All => (0..row_count).map(|index| index as u32).collect(),
            Mode::Filtered { kept, .. } => kept.as_ref().clone(),
        };
        let source = self.grid(cx).source.clone();
        let source_for_apply = source.clone();
        let pane = self.active_pane(cx);
        let label = sort_label(&keys);
        self.status = format!("Sorting {label}…");
        self.begin_background_with_context(
            Work::Scan,
            cx,
            move |cancel| crate::local_sort::sorted_source_indices(source.as_ref(), source_indices, &order, &cancel),
            move |this, result, cx| {
                let view = &pane.read(cx).view;
                if this.active_pane(cx) != pane
                    || view.compare.is_some()
                    || !this.uses_local_sort()
                    || !std::sync::Arc::ptr_eq(&view.source, &source_for_apply)
                {
                    return;
                }
                match result {
                    Ok(order) => {
                        pane.update(cx, |pane, _| {
                            pane.view.set_local_order(Some(std::sync::Arc::new(order)), Some(keys));
                        });
                        this.status = format!(
                            "Sorted {} by {label}",
                            bookie_gpui::counts::count_noun(row_count, "row", "rows")
                        );
                    }
                    Err(message) => this.report_failure(&format!("sort {label}"), message),
                }
            },
        );
    }

    pub(crate) fn count_table_rows(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self
            .live
            .clone()
            .filter(|_| !self.grid_is_query && self.grid(cx).compare.is_none() && !self.grid_table().name.is_empty())
        else {
            return;
        };
        let table = self.grid_table().clone();
        let current_session = session.clone();
        let current_table = table.clone();
        let where_sql = self.table_where(&table, cx);
        let counted_filter = where_sql.clone();
        let scope = if where_sql.is_empty() {
            ""
        } else {
            " matching the WHERE filter"
        };
        self.status = format!("Counting all rows in {}…", table.name);
        self.begin_background_with_context(
            Work::Count,
            cx,
            move |cancel| session.count_table_rows(&table, &where_sql, &cancel),
            move |this, result, cx| {
                if this.grid_is_query
                    || this.grid_table() != &current_table
                    || !matches!(this.tabs.current(), Tab::Table(table) if table == &current_table)
                    || this.table_where(&current_table, cx) != counted_filter
                    || !this
                        .live
                        .as_ref()
                        .is_some_and(|live| Arc::ptr_eq(live, &current_session))
                {
                    return;
                }
                match result {
                    Ok(count) => {
                        this.status = format!(
                            "Database table {} has {}{scope} at count time",
                            current_table.name,
                            bookie_gpui::counts::count_noun(count, "row", "rows")
                        )
                    }
                    Err(message) => this.report_failure(&format!("count rows in {}", current_table.name), &message),
                }
            },
        );
    }

    pub(crate) fn attach_live(&mut self, table: Arc<LiveTable>, cx: &mut gpui::App) {
        let session = table.session().clone();
        let Some(identity) = table.table_info().cloned() else {
            self.status = "The loaded result has no table identity".into();
            return;
        };
        self.tabs.items[1] = Tab::Table(identity.clone());
        self.attach_session(session, identity, cx);
    }

    pub(crate) fn attach_live_and_start_fk_labels(&mut self, table: Arc<LiveTable>, cx: &mut Context<Self>) {
        self.attach_live(table, cx);
        self.grid_is_query = false;
        self.start_fk_labels(cx);
    }

    pub(crate) fn refresh_editor_catalog(&mut self, live: Arc<LiveSession>, cx: &mut Context<Self>) {
        let epoch = live.begin_inventory_refresh();
        let hidden_schemas = self.sidebar.hidden_schemas.iter().cloned().collect::<Vec<_>>();
        live.forget_columns();
        cx.spawn(async move |this, cx| {
            let current_session = live.clone();
            let inventory = cx
                .background_executor()
                .spawn(async move { live.read_table_inventory(&hidden_schemas) })
                .await;
            this.update(cx, |this, cx| {
                if this.is_current_session(&current_session) && current_session.is_current_inventory_refresh(epoch) {
                    current_session.forget_columns();
                    this.apply_table_inventory(&current_session, inventory, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn apply_table_inventory(
        &mut self,
        live: &LiveSession,
        inventory: Result<bookie_core::CatalogListing<TableInfo>, String>,
        cx: &mut Context<Self>,
    ) {
        match inventory {
            Ok(tables) => {
                self.catalog.tables.clone_from(&tables.items);
                live.publish_table_inventory(tables.items, tables.truncated);
                self.sidebar.fields.clear();
            }
            Err(_) => self.push_notice(
                "Could not refresh the table list after the schema change".into(),
                crate::notifications::NoticeKind::Warning,
                cx,
            ),
        }
    }

    pub(crate) fn is_current_session(&self, session: &Arc<LiveSession>) -> bool {
        self.live.as_ref().is_some_and(|live| Arc::ptr_eq(live, session))
    }

    pub(crate) fn shows_live_table(&self) -> bool {
        self.live.is_some() && !self.grid_is_query
    }

    pub(crate) fn is_writable(&self) -> bool {
        self.live.as_ref().is_some_and(|live| live.writable.is_some())
    }

    pub(crate) fn saved_connection(&self) -> Option<&(uuid::Uuid, String)> {
        self.live.as_ref()?.saved.as_ref()
    }

    pub(crate) fn saved_connection_id(&self) -> Option<uuid::Uuid> {
        self.saved_connection().map(|(id, _)| *id)
    }

    pub(crate) fn supports_schema_context(&self) -> bool {
        self.live
            .as_ref()
            .is_some_and(|live| bookie_app_services::schema_context::supports_schema_context(&live.driver_id))
    }

    fn attach_session(&mut self, session: Arc<LiveSession>, table: TableInfo, cx: &mut gpui::App) {
        self.clear_fk_peek();
        self.row_inspector.reset();
        if !self.live.as_ref().is_some_and(|live| Arc::ptr_eq(live, &session)) {
            self.invalidate_query(cx);
            self.invalidate_tools();
            self.invalidate_grid_work();
            self.params.rows.clear();
            self.params.remembered.clear();
            self.schema_context = None;
            self.panel.messages = Default::default();
            self.panel.error_location = None;
            self.status.clear();
            self.reset_diagram();
            self.search.closed = Default::default();
            self.search.recent = Default::default();
            self.search.data_compare = Default::default();
        }
        self.mcp.register(session.database_service());
        self.connection_info = None;
        self.table_sizes = Default::default();
        self.rekey_shown_table_pane(table, cx);
        self.update_server_filter(cx, |server| {
            server.applied.clear();
            server.shown_for = None;
        });
        self.edits_changed();
        self.reset_all_edit_history(cx);
        self.close_insert_form();
        self.close_import_bar();
        self.close_structure_bar();
        self.catalog = Catalog {
            connection: format!("{} · {}", session.driver_id, session.label),
            database: session.database_label().into(),
            tables: session.tables().as_ref().clone(),
        };
        self.live = Some(session);
        self.panel.follow = None;
        self.sidebar.catalog.clear();
        self.sidebar.fields.clear();
        self.sidebar.collapsed_schemas = Default::default();
        self.sidebar.hidden_schemas.clear();
        self.update_runs(cx, |runs| {
            runs.slots.clear();
            runs.active = 0;
            runs.next_number = 1;
        });
        self.clear_query_pane(cx);
        self.clear_result_plan();
    }

    pub(crate) fn connect(&mut self, origin: Origin, cx: &mut Context<Self>) {
        self.connect_preferring(origin, None, cx);
    }

    pub(crate) fn connect_preferring(&mut self, origin: Origin, prefer: Option<TableInfo>, cx: &mut Context<Self>) {
        if self.transaction_open() {
            self.status = "Commit or roll back the transaction before switching connections".into();
            cx.notify();
            return;
        }
        if self.reject_view_edits(cx) {
            cx.notify();
            return;
        }
        self.clear_fk_peek();
        self.status = "Connecting…".into();
        let requested = origin.clone();
        let prompter = Arc::new(bookie_app_services::ssh_prompt::ChannelSshPrompter::new(
            self.host_key.tx.clone(),
        ));
        self.begin_background_with_context(
            Work::Load,
            cx,
            move |cancel| open_first_table(&requested, prefer.as_ref(), &cancel, Some(prompter)),
            move |this, opened, cx| match opened {
                Ok(table) => {
                    let diagram = this.save.diagram_after_reconnect.take();
                    let retained_query = this.live.is_some()
                        && this.search.origin.as_ref() != Some(&origin)
                        && !this.sql_input(cx).read(cx).value().trim().is_empty();
                    if this.connect_live(table, cx) {
                        this.sidebar.failed_connect = None;
                        this.search.origin = Some(origin);
                        if retained_query {
                            let warning =
                                "The editor kept a query from the previous connection. Check it before running";
                            this.status = warning.into();
                            this.notices
                                .push(warning.into(), crate::notifications::NoticeKind::Warning);
                        }
                        this.request_connection_info(cx);
                        if let Some(scope) = diagram {
                            this.load_schema_diagram(scope, cx);
                        }
                    }
                }
                Err(message) => {
                    this.save.diagram_after_reconnect = None;
                    this.sidebar.failed_connect = Some((origin, message.clone()));
                    this.notices
                        .push(message.clone(), crate::notifications::NoticeKind::Error);
                    this.status = message;
                }
            },
        );
    }

    fn connect_live(&mut self, opened: Opened, cx: &mut Context<Self>) -> bool {
        if self.transaction_open() || self.reject_view_edits(cx) {
            return false;
        }
        self.clear_edits(cx);
        Self::reset_find_cursor(&self.query_pane(cx), cx);
        self.tabs = bookie_gpui::shell::Tabs::default();
        match opened {
            Opened::Table(table) => {
                let identity = table.table_info().cloned().unwrap_or_else(|| table_info(""));
                self.replace_table_panes(&identity, table.clone(), cx);
                self.attach_live_and_start_fk_labels(table, cx);
            }
            Opened::Empty(session) => {
                let origin = format!("{} · {} · read-only", session.driver_id, session.label);
                let source: Source = Arc::new(EmptySource(origin));
                self.table_panes.clear();
                Self::reset_pane_view(&self.query_pane(cx), source, cx);
                self.update_runs(cx, |runs| runs.shown = None);
                self.tabs.items.truncate(1);
                self.tabs.open_query();
                self.attach_session(session, table_info(""), cx);
                self.grid_is_query = true;
            }
        }
        self.tabs.active = 1;
        self.sidebar.connection_open = true;
        self.sidebar.database_open = true;
        self.status = "Connected".into();
        self.begin_workspace_restore(cx);
        true
    }

    pub(crate) fn has_view_edits(&self, cx: &gpui::App) -> bool {
        self.panes(cx).any(|pane| {
            let edit = &pane.read(cx).cell_edit;
            edit.active.is_some() || !edit.edits.is_empty()
        }) || self.runs(cx).slots.iter().any(|slot| !slot.edits.is_empty())
    }

    pub(crate) fn reject_view_edits(&mut self, cx: &gpui::App) -> bool {
        if self.save.busy {
            self.status = "A save is running; wait for it to finish first".into();
            return true;
        }
        if !self.has_view_edits(cx) {
            return false;
        }
        self.status = "Discard all view-only edits using Commands before closing or switching".into();
        true
    }

    pub(crate) fn discard_view_edits(&mut self, cx: &mut gpui::App) {
        self.edits_changed();
        self.reset_all_edit_history(cx);
        self.save.checks.clear();
        self.update_cell_edit(cx, |edit| edit.active = None);
        self.clear_edits(cx);
        self.update_runs(cx, |runs| {
            for slot in &mut runs.slots {
                slot.edits.clear();
            }
        });
        self.status = "Discarded all view-only edits".into();
    }

    pub(crate) fn open_table_named(&mut self, table: &TableInfo, window: &mut Window, cx: &mut Context<Self>) {
        self.open_table_for(table, TableOpenAction::Data, window, cx);
    }

    pub(crate) fn open_table_for(
        &mut self,
        table: &TableInfo,
        action: TableOpenAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.catalog.tables.is_empty() {
            return;
        }
        let Some(session) = self.live.clone().filter(|_| self.table_pane_for(table).is_none()) else {
            self.tabs.open_table(table);
            self.sync_grid_owner(cx);
            if self.shows_table_grid_for(table) {
                self.focus_grid(window, cx);
                self.complete_table_open(action, cx);
            }
            return;
        };
        if self.review_before_leaving_table_row(None, window, cx) {
            cx.notify();
            return;
        }
        if let Some(refusal) = self.grid_switch_refusal(cx) {
            self.status = refusal.into();
            cx.notify();
            return;
        }
        self.clear_fk_peek();
        let loading_status = format!("Loading {}…", table_label(table));
        self.status.clone_from(&loading_status);
        let wanted = table.clone();
        let where_sql = self.table_where(&wanted, cx);
        let active_tab = self.tabs.current().clone();
        self.begin_background_with_context(
            Work::Load,
            cx,
            move |cancel| load(&session, &wanted, None, &where_sql, &cancel),
            move |this, loaded, cx| {
                let navigation_unchanged = this.tabs.current() == &active_tab;
                match loaded {
                    Ok((name, table)) => {
                        let shown = navigation_unchanged && this.show_loaded_table(name.clone(), table.clone(), cx);
                        if !shown {
                            if this.status == loading_status {
                                this.status.clear();
                            }
                            if this.table_pane_for(&name).is_none() {
                                this.cache_loaded_table(name, table, cx);
                            }
                            return;
                        }
                        this.start_fk_labels(cx);
                        this.complete_table_open(action, cx);
                    }
                    Err(message) => {
                        if navigation_unchanged {
                            this.report_failure("open table", &message);
                        } else if this.status == loading_status {
                            this.status.clear();
                        }
                    }
                }
            },
        );
        self.table_load_owner = Some((table.clone(), self.status.clone()));
    }

    fn complete_table_open(&mut self, action: TableOpenAction, cx: &mut Context<Self>) {
        match action {
            TableOpenAction::Data => {}
            TableOpenAction::Structure => self.show_structure(cx),
            TableOpenAction::CreateScript => self.show_create_table(cx),
            TableOpenAction::Export => self.open_export_file_bar(cx),
            TableOpenAction::ReviewDraft(id) => self.prepare_grid_draft(id, cx),
            TableOpenAction::Empty => self.open_structure_bar(StructureChangeKind::TruncateTable, cx),
            TableOpenAction::Drop => self.open_structure_bar(StructureChangeKind::DropTable, cx),
        }
    }

    pub(crate) fn reload_after_save(&mut self, wanted: TableInfo, done: String, cx: &mut Context<Self>) {
        let Some(session) = self.live.clone() else {
            self.save.busy = false;
            let checks = std::mem::take(&mut self.save.checks);
            if !checks.is_empty() {
                self.status = format!(
                    "Saved, but {} was closed before its rows could be read back to verify the save",
                    table_label(&wanted)
                );
            }
            return;
        };
        let Some(pane) = self.table_pane_for(&wanted).cloned() else {
            self.save.busy = false;
            self.request_table_sizes(cx);
            if !std::mem::take(&mut self.save.checks).is_empty() {
                self.status = format!(
                    "Saved, but {} was closed before its rows could be read back to verify the save",
                    table_label(&wanted)
                );
            }
            return;
        };
        self.save.busy = true;
        pane.update(cx, |pane, _| pane.cell_edit.edits.clear());
        self.edits_changed();
        let checks = std::mem::take(&mut self.save.checks);
        let write = self.save.write.as_ref().map(|(_, session)| session.clone());
        let reopen_read_session = session.reopen_read_session_after_write;
        let origin = self
            .search
            .origin
            .clone()
            .or_else(|| session.saved.as_ref().map(|(id, _)| Origin::Saved(id.to_string())));
        let prompter = Arc::new(bookie_app_services::ssh_prompt::ChannelSshPrompter::new(
            self.host_key.tx.clone(),
        ));
        let table_name = table_label(&wanted);
        let reloaded = wanted.clone();
        let sort = pane.read(cx).view.table_sort.clone();
        let where_sql = self.table_where(&wanted, cx);
        self.invalidate_load();
        let generation = self.loads.generation;
        self.table_load_owner = Some((wanted.clone(), self.status.clone()));
        let cancel = CancellationToken::new();
        self.loads.cancel = cancel.clone();
        let current_session = session.clone();
        cx.spawn(async move |this, cx| {
            let (read_session, loaded, checked) = cx
                .background_executor()
                .spawn(async move {
                    let read_session = if reopen_read_session {
                        origin
                            .as_ref()
                            .ok_or_else(|| "the connection origin is unavailable".to_string())
                            .and_then(|origin| {
                                LiveSession::open_controlled_with_prompter(origin, &cancel, Some(prompter))
                            })
                    } else {
                        Ok(session)
                    };
                    let read_session = match read_session {
                        Ok(session) => session,
                        Err(error) => {
                            let checked = (!checks.is_empty()).then(|| bookie_gpui::save_check::SaveCheck {
                                unseen: checks.len(),
                                ..Default::default()
                            });
                            return (
                                None,
                                Err(format!("could not reopen the database after saving: {error}")),
                                checked,
                            );
                        }
                    };
                    let loaded = load(&read_session, &wanted, sort.as_ref(), &where_sql, &cancel);
                    let direct = write
                        .filter(|_| !checks.is_empty())
                        .map(|session| session.verify_saved_cells(&wanted, &checks));
                    let checked = direct.or_else(|| {
                        (!checks.is_empty()).then(|| match &loaded {
                            Ok((_, source)) => bookie_gpui::save_check::verify(source.as_ref(), &checks),
                            Err(_) => bookie_gpui::save_check::SaveCheck {
                                unseen: checks.len(),
                                ..Default::default()
                            },
                        })
                    });
                    (Some(read_session), loaded, checked)
                })
                .await;
            this.update(cx, |this, cx| {
                this.save.busy = false;
                if this.is_current_session(&current_session) && this.loads.generation == generation {
                    if let Some(read_session) = read_session {
                        if !Arc::ptr_eq(&current_session, &read_session) {
                            this.replace_live_session_after_save(read_session, cx);
                        } else {
                            this.request_table_sizes(cx);
                        }
                    } else {
                        this.request_table_sizes(cx);
                    }
                }
                let current_load = this.loads.generation == generation && this.is_open_table_pane(&pane);
                if this.loads.generation == generation {
                    this.table_load_owner = None;
                }
                let shown = this.shows_table_grid_for(&reloaded) && this.shown_table_pane(cx) == pane;
                if current_load && shown {
                    this.show_reload_after_save(done, checked, loaded, cx);
                    this.start_fk_labels(cx);
                } else {
                    this.finish_background_save_reload(
                        format!("{done} in {table_name}"),
                        checked,
                        loaded,
                        current_load,
                        cx,
                    );
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn replace_live_session_after_save(&mut self, session: Arc<LiveSession>, cx: &mut Context<Self>) {
        self.mcp.register(session.database_service());
        self.catalog = Catalog {
            connection: format!("{} · {}", session.driver_id, session.label),
            database: session.database_label().into(),
            tables: session.tables().as_ref().clone(),
        };
        self.live = Some(session);
        self.connection_info = None;
        self.sidebar.catalog.clear();
        self.sidebar.fields.clear();
        self.request_connection_info(cx);
    }

    fn finish_background_save_reload(
        &mut self,
        done: String,
        checked: Option<bookie_gpui::save_check::SaveCheck>,
        loaded: Result<(TableInfo, Source), String>,
        current_load: bool,
        cx: &mut Context<Self>,
    ) {
        self.report_save_check(checked, done, false);
        if current_load && let Ok((identity, table)) = loaded {
            self.cache_loaded_table(identity, table, cx);
        }
    }

    fn show_reload_after_save(
        &mut self,
        done: String,
        checked: Option<bookie_gpui::save_check::SaveCheck>,
        loaded: Result<(TableInfo, Source), String>,
        cx: &mut Context<Self>,
    ) {
        match loaded {
            Ok((name, table)) => {
                if !self.show_loaded_table(name, table, cx) {
                    self.status =
                        format!("{done}. The table was not reloaded; discard the view-only edits, then refresh it");
                    self.report_save_check(checked, done, false);
                    return;
                }
                self.report_save_check(checked, done, true);
            }
            Err(message) => {
                let done = format!("{done}, but the table could not be reloaded: {message}");
                self.report_save_check(checked, done, true);
            }
        }
    }

    pub(crate) fn cache_loaded_table(&mut self, identity: TableInfo, table: Source, cx: &mut Context<Self>) -> bool {
        if self.refuse_reload_over_edits(&identity, cx) {
            return false;
        }
        let shown = !self.grid_is_query && self.grid_table() == &identity;
        if self.fill_table_pane(&identity, table, cx).is_none() {
            return false;
        }
        if shown {
            self.cancel_fk_labels();
            self.row_inspector.reset();
            self.sidebar.fields.clear();
        }
        true
    }

    pub(crate) fn show_loaded_table(&mut self, identity: TableInfo, table: Source, cx: &mut Context<Self>) -> bool {
        if self.save.busy {
            self.status = "A save is running; wait for it to finish first".into();
            return false;
        }
        if self
            .table_pane_for(&identity)
            .is_some_and(|pane| Self::pane_has_edits(pane, cx))
        {
            self.status = "Discard all view-only edits using Commands before reloading the table".into();
            return false;
        }
        let switches_grid = self.grid_is_query || self.grid_table() != &identity;
        if switches_grid && let Some(refusal) = self.grid_switch_refusal(cx) {
            self.status = refusal.into();
            return false;
        }
        if self.fill_table_pane(&identity, table, cx).is_none() {
            return false;
        }
        if switches_grid {
            self.invalidate_grid_work();
        }
        self.cancel_fk_labels();
        self.clear_fk_peek();
        self.row_inspector.reset();
        self.edits_changed();
        self.close_insert_form();
        self.close_import_bar();
        self.close_structure_bar();
        self.sidebar.fields.clear();
        self.tabs.open_table(&identity);
        self.bring_table_pane_forward(&identity);
        self.grid_is_query = false;
        self.sync_grid_owner(cx);
        self.status.clear();
        true
    }
}

pub(crate) fn load(
    session: &Arc<LiveSession>,
    table: &TableInfo,
    sort: Option<&bookie_app_services::sort_keys::SortKeys>,
    where_sql: &str,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<(TableInfo, Source), String> {
    let loaded = session.load_table_where_controlled(table, ROW_CAP, sort, where_sql, cancellation)?;
    Ok((table.clone(), Arc::new(loaded)))
}

enum Opened {
    Table(Arc<LiveTable>),
    Empty(Arc<LiveSession>),
}

fn open_first_table(
    origin: &Origin,
    prefer: Option<&TableInfo>,
    cancellation: &CancellationToken,
    prompter: Option<Arc<dyn bookie_app_services::ssh_prompt::Prompter>>,
) -> Result<Opened, String> {
    let session = LiveSession::open_controlled_with_prompter(origin, cancellation, prompter)?;
    if cancellation.is_cancelled() {
        return Err("Canceled the operation".into());
    }
    let tables = session.tables();
    match prefer
        .and_then(|wanted| tables.iter().find(|table| *table == wanted))
        .or(tables.first())
    {
        Some(first) => Ok(Opened::Table(Arc::new(session.load_table_controlled(
            first,
            ROW_CAP,
            cancellation,
        )?))),
        None => Ok(Opened::Empty(session)),
    }
}

pub(crate) struct EmptySource(pub(crate) String);

impl ResultSource for EmptySource {
    fn columns(&self) -> &[ColumnMeta] {
        &[]
    }
    fn origin(&self) -> String {
        self.0.clone()
    }
    fn total(&self) -> u64 {
        0
    }
    fn row(&self, _index: u64) -> Vec<Cell> {
        Vec::new()
    }
    fn find(&self, _query: &str, _cap: usize, _cancel: &CancellationToken) -> Result<FindResult, &'static str> {
        Err("No result is loaded")
    }
    fn filter(&self, _predicate: &Predicate, _cancel: &CancellationToken) -> Result<Vec<u32>, &'static str> {
        Err("No result is loaded")
    }
    fn compare(&self, _keyed: bool, _cancel: &CancellationToken) -> Result<Diff, &'static str> {
        Err("No result is loaded")
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[gpui::test]
    fn reloading_a_table_discards_references_from_its_previous_rows(cx: &mut gpui::TestAppContext) {
        let path = crate::ui_tests::test_kit::orders();
        let (view, cx) = crate::save_ui_tests::saving_view(cx, &path);
        view.update(cx, |view, cx| {
            let table = view.grid_table().clone();
            let source = view.grid(cx).source.clone();
            view.row_inspector
                .references
                .push(crate::row_inspector_ui::ReferenceCount {
                    label: "old row".into(),
                    count: Ok((2, false)),
                    sql: "SELECT 1".into(),
                    params: Vec::new(),
                });
            assert!(view.show_loaded_table(table, source, cx));
            assert!(view.row_inspector.references.is_empty());
            view.row_inspector
                .references
                .push(crate::row_inspector_ui::ReferenceCount {
                    label: "old row".into(),
                    count: Ok((2, false)),
                    sql: "SELECT 1".into(),
                    params: Vec::new(),
                });
            view.cache_loaded_table(
                view.grid_table().clone(),
                view.shown_table_pane(cx).read(cx).view.source.clone(),
                cx,
            );
            assert!(view.row_inspector.references.is_empty());
        });
    }

    #[gpui::test]
    fn reloading_the_same_table_recounts_database_references(cx: &mut gpui::TestAppContext) {
        use crate::ui_tests::test_kit::until;
        let path = crate::ui_tests::test_kit::orders();
        let writer = crate::save_ui_tests::write_session(&path, false);
        let cancel = CancellationToken::new();
        for sql in [
            "CREATE TABLE notes(id INTEGER PRIMARY KEY, order_id INTEGER REFERENCES orders(id))",
            "INSERT INTO notes VALUES (1, 1)",
        ] {
            writer
                .apply(
                    &bookie_core::TableInfo {
                        schema: None,
                        name: "orders".into(),
                    },
                    &bookie_app_services::write_capabilities::TableWriteIntent::Other,
                    &[(sql.into(), Vec::new())],
                    &[],
                    &cancel,
                )
                .ok()
                .expect("prepare fixture");
        }
        let (view, cx) = crate::save_ui_tests::saving_view(cx, &path);
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 0 })
            });
            view.row_detail_open = true;
            cx.notify();
        });
        until(&view, cx, "initial references", |view| {
            view.row_inspector
                .references
                .first()
                .is_some_and(|reference| reference.count == Ok((1, false)))
        });
        writer
            .apply(
                &bookie_core::TableInfo {
                    schema: None,
                    name: "notes".into(),
                },
                &bookie_app_services::write_capabilities::TableWriteIntent::Other,
                &[("INSERT INTO notes VALUES (2, 1)".into(), Vec::new())],
                &[],
                &cancel,
            )
            .ok()
            .expect("add reference");
        let (session, table) = view.read_with(cx, |view, _| (view.live.clone().unwrap(), view.grid_table().clone()));
        let source = session.load_table_controlled(&table, 100, &cancel).unwrap();
        view.update(cx, |view, cx| {
            assert!(view.show_loaded_table(table, Arc::new(source), cx));
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 0 })
            });
            view.row_detail_open = true;
            cx.notify();
        });
        until(&view, cx, "refreshed references", |view| {
            view.row_inspector
                .references
                .first()
                .is_some_and(|reference| reference.count == Ok((2, false)))
        });
    }

    #[test]
    fn a_cancelled_connection_request_does_not_open_its_file() {
        let cancellation = tokio_util::sync::CancellationToken::new();
        cancellation.cancel();
        let path = std::env::temp_dir().join(format!("bookie-cancelled-open-{}.sqlite", uuid::Uuid::new_v4()));
        let result = open_first_table(&Origin::File(PathBuf::from(&path)), None, &cancellation, None);
        let was_opened = path.exists();
        let _ = std::fs::remove_file(path);
        assert!(result.is_err(), "cancelled request succeeded");
        assert!(!was_opened, "cancelled request created its database file");
    }

    #[test]
    fn duplicate_result_names_keep_the_requested_column_index() {
        let columns = ["id", "id"]
            .into_iter()
            .map(|name| ColumnMeta {
                name: name.into(),
                width: 100.0,
                numeric: false,
                data_type: String::new(),
                primary_key: false,
            })
            .collect::<Vec<_>>();

        let keys = bookie_app_services::sort_keys::SortKeys::single("id", true);
        assert_eq!(
            crate::local_sort::resolve_keys(&columns, &keys, Some(1)),
            Ok(vec![(1, true)])
        );
        assert!(crate::local_sort::resolve_keys(&columns, &keys, None).is_err());
        let other = bookie_app_services::sort_keys::SortKeys::single("other", true);
        assert!(crate::local_sort::resolve_keys(&columns, &other, Some(1)).is_err());
    }
}
