use bookie_gpui::source::ResultSource;

use crate::*;

#[path = "stream_runs.rs"]
mod stream_runs;

type SubmittedQuery = (
    String,
    Option<(String, std::ops::Range<usize>)>,
    Option<(String, bookie_core::NamedParameters)>,
);

const MAX_RESULT_TABS: usize = 64;
const MAX_RETAINED_RESULT_BYTES: usize = 256 * 1024 * 1024;
pub(crate) const RUNNING_STATUS: &str = "Running…";
const FINISHED_STATUS: &str = "Query finished";
const LONG_RUNNING_STATUS_PREFIX: &str = "Query is still running after ";
const RETENTION_FAILED: &str = "Result could not be kept. Close unused result tabs before running more queries.";
const RETENTION_FAILED_KEPT: &str =
    "Result could not be kept. Release a kept result or close unused result tabs before running more queries.";

pub(crate) struct RunSlot {
    pub run: Run,
    pub edits: grid_edit::Edits,
    pub source: Option<Source>,
    pub failure: Option<String>,
    pub messages: bookie_gpui::messages::MessageLog,
    pub error_location: Option<panel_state::ErrorLocation>,
    pub cancelled: bool,
    pub estimated_bytes: usize,
    pub cancel_process: bool,
    pub activity: bool,
    pub pinned: bool,
}

impl RunSlot {
    pub fn streamed(&self) -> Option<&bookie_gpui::streamed_source::StreamedSource> {
        self.source.as_ref()?.streamed()
    }

    fn footer_label(&self) -> String {
        self.streamed()
            .filter(|stream| !stream.is_receiving() && stream.is_partial())
            .map_or_else(|| self.run.label(), ResultSource::origin)
    }

    pub fn new(run: Run, source: Option<Source>) -> Self {
        Self {
            run,
            estimated_bytes: source.as_ref().map_or(0, |source| source.estimated_retained_bytes()),
            edits: grid_edit::Edits::new(),
            source,
            failure: None,
            messages: Default::default(),
            error_location: None,
            cancelled: false,
            cancel_process: false,
            activity: false,
            pinned: false,
        }
    }
}

fn result_evictions(tabs: &panel_state::RunTabs, incoming_bytes: usize) -> Option<Vec<usize>> {
    let mut count = tabs.slots.len() + 1;
    let mut bytes = tabs
        .slots
        .iter()
        .fold(incoming_bytes, |total, slot| total.saturating_add(slot.estimated_bytes));
    let mut evictions = Vec::new();
    for (index, slot) in tabs.slots.iter().enumerate() {
        if count <= MAX_RESULT_TABS && bytes <= MAX_RETAINED_RESULT_BYTES {
            break;
        }
        if index == tabs.active
            || slot.pinned
            || !slot.edits.is_empty()
            || slot
                .source
                .as_ref()
                .is_some_and(|source| std::sync::Arc::strong_count(source) > 1)
        {
            continue;
        }
        count -= 1;
        bytes -= slot.estimated_bytes;
        evictions.push(index);
    }
    (count <= MAX_RESULT_TABS && bytes <= MAX_RETAINED_RESULT_BYTES).then_some(evictions)
}

fn original_error_location(
    mapping: Option<(String, bookie_core::NamedParameters)>,
    sql: &str,
    position: Option<usize>,
) -> (String, Option<usize>) {
    match mapping {
        Some((original, map)) if map.sql == sql => {
            let position = position
                .and_then(|position| map.source_byte_for_position(&original, position))
                .map(|byte| original[..byte].chars().count() + 1);
            (original, position)
        }
        Some((original, _)) => (original, None),
        None => (sql.to_string(), position),
    }
}

impl GridView {
    pub(crate) fn run_query(&mut self, cx: &mut Context<Self>) {
        let sql = self.sql_input.read(cx).text().to_string();
        if self.live.is_some() && sql.trim().is_empty() {
            self.status = "Type a statement first".into();
            return;
        }
        let source = Some((sql.clone(), 0..sql.len()));
        self.run_with_parameters(sql, source, cx);
    }

    pub(crate) fn explain_query(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.live.clone() else {
            self.status = "Connect to a database to explain a query".into();
            return;
        };
        let sql = self.sql_input.read(cx).text().to_string();
        if sql.trim().is_empty() {
            self.status = "Type a statement first".into();
            return;
        }
        if !bookie_app_services::query_parameters::statement_names(&sql, &session.driver_id).is_empty() {
            self.status = "Explain does not take parameters yet; put the values in the statement".into();
            return;
        }
        match bookie_core::sql_dialect::explain_statement(&session.driver_id, &sql) {
            Some(statement) => self.run_sql(statement, cx),
            None => self.status = "This database cannot explain a query".into(),
        }
    }

    pub(crate) fn run_sql(&mut self, sql: String, cx: &mut Context<Self>) {
        self.run_sql_with(sql, Vec::new(), cx);
    }

    pub(crate) fn run_sql_with(&mut self, sql: String, params: Vec<bookie_core::Value>, cx: &mut Context<Self>) {
        self.run_sql_with_source(sql, params, None, cx);
    }

    pub(crate) fn run_sql_with_source(
        &mut self,
        sql: String,
        params: Vec<bookie_core::Value>,
        source: Option<(String, std::ops::Range<usize>)>,
        cx: &mut Context<Self>,
    ) {
        self.run_sql_with_mapping(sql, params, source, None, cx);
    }

    fn run_sql_in_open_transaction(&mut self, sql: String, unparameterized: bool, cx: &mut Context<Self>) {
        if !unparameterized {
            self.status = "Parameters are not supported inside a transaction yet".into();
            return;
        }
        if self
            .schema_context
            .as_deref()
            .is_some_and(|schema| !schema.trim().is_empty())
        {
            self.status =
                "Clear the schema context before running in a transaction; it is not applied inside a transaction yet"
                    .into();
            return;
        }
        self.run_in_transaction(sql, cx);
    }

    pub(crate) fn is_activity_statement(&self, sql: &str) -> bool {
        self.search.sql_file.activity_sql.as_deref() == Some(sql)
    }

    pub(crate) fn run_sql_with_mapping(
        &mut self,
        sql: String,
        params: Vec<bookie_core::Value>,
        source: Option<(String, std::ops::Range<usize>)>,
        mapping: Option<(String, bookie_core::NamedParameters)>,
        cx: &mut Context<Self>,
    ) {
        let cancel_process = std::mem::take(&mut self.pending_cancel_process);
        if self.save.busy {
            self.status = "A save is running; wait for it to finish first".into();
            return;
        }
        if self.transaction_open() {
            self.run_sql_in_open_transaction(sql, params.is_empty() && mapping.is_none(), cx);
            return;
        }
        if let Some(session) = self.live.clone() {
            let execution = match crate::query_execution::Execution::plan(
                &sql,
                params,
                &session.driver_id,
                self.schema_context.as_deref().unwrap_or_default(),
            ) {
                Ok(execution) => execution,
                Err(message) => {
                    self.status = message;
                    cx.notify();
                    return;
                }
            };
            if !matches!(self.tabs.current(), Tab::Query) {
                self.tabs.open_query();
                self.sync_grid_owner(cx);
                if !matches!(self.tabs.current(), Tab::Query) {
                    return;
                }
            }
            self.panel.error_location = None;
            self.panel.diagnostic_message = None;
            self.panel.messages = Default::default();
            self.sql_input.update(cx, Self::clear_sql_diagnostics);
            self.status = RUNNING_STATUS.into();
            let explaining = crate::plan_view::typed_explain(&sql);
            let current_session = session.clone();
            let selected = self
                .run_tabs
                .slots
                .get(self.run_tabs.active)
                .map(|slot| slot.run.number);
            let activity = self.is_activity_statement(&sql);
            if !explaining && !activity && !cancel_process && execution.can_stream(&session.driver_id) {
                self.start_stream_run(execution, session, (sql, source, mapping), selected, cx);
                return;
            }
            self.begin_background_with_context(
                Work::Query,
                cx,
                move |cancel| execution.run(&session, cancel),
                move |this, outcomes, cx| {
                    if !this.is_current_session(&current_session) {
                        this.invalidate_query();
                        if query_status_is_running(&this.status) {
                            this.status = FINISHED_STATUS.into();
                        }
                        return;
                    }
                    this.panel.running = None;
                    this.panel.long_running_notice_sent = false;
                    this.panel.explaining = false;
                    let activate = this.can_activate_query_result(selected) && this.cell_edit(cx).active.is_none();
                    let original = (sql, source, mapping);
                    let error_status = outcomes
                        .last()
                        .and_then(|outcome| outcome.result.as_ref().err())
                        .filter(|error| !error.cancelled)
                        .map(|error| format!("Could not complete the query: {}", error.message));
                    let first_new_number = this.run_tabs.next_number;
                    let mut retention_failed = false;
                    for outcome in outcomes {
                        if outcome.result.as_ref().is_err_and(|error| error.cancelled) {
                            retention_failed |= !this.add_cancelled_run(&outcome.sql, outcome.elapsed);
                            this.status = "Query cancelled".into();
                            continue;
                        }
                        retention_failed |= !this.apply_query_outcome(outcome, &original, cancel_process, activate, cx);
                    }
                    if activity {
                        for slot in &mut this.run_tabs.slots {
                            if slot.run.number >= first_new_number {
                                slot.activity = true;
                            }
                        }
                    }
                    if activate && this.run_tabs.next_number != first_new_number {
                        this.activate_run(this.run_tabs.slots.len() - 1, cx);
                        if let Some(message) = error_status {
                            this.status = message;
                        }
                    } else if !activate || this.status.is_empty() || query_status_is_running(&this.status) {
                        this.status = error_status.unwrap_or_else(|| FINISHED_STATUS.into());
                    }
                    if retention_failed {
                        this.status = this.retention_failed_message().into();
                    }
                },
            );
            self.panel.explaining = explaining;
            self.track_running_query(cx);
            return;
        }
        self.status = "Connect to a database before running a query".into();
        cx.notify();
    }

    fn apply_query_outcome(
        &mut self,
        outcome: crate::query_execution::Outcome,
        (submitted, source, mapping): &SubmittedQuery,
        cancel_process: bool,
        activate: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let crate::query_execution::Outcome { sql, elapsed, result } = outcome;
        match result {
            Ok(tables) => {
                let mut retained = true;
                for table in tables {
                    let rows = bookie_gpui::source::ResultSource::total(&table);
                    let truncated = bookie_gpui::source::ResultSource::is_partial(&table);
                    let messages = table.messages.clone();
                    if let Some(slot) = self.append_run(Some(std::sync::Arc::new(table)), cancel_process, false, cx) {
                        slot.messages.statement_ok(&sql, rows, truncated, elapsed);
                        slot.messages.server_messages(&messages);
                        slot.run.elapsed_ms = Some(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX));
                    } else {
                        retained = false;
                    }
                }
                retained
            }
            Err(error) => {
                let detail = match error.hint.as_deref() {
                    Some(hint) if !hint.is_empty() => format!("{} · Hint: {hint}", error.message),
                    _ => error.message.clone(),
                };
                let retained = self.append_failed_run(detail.clone(), elapsed);
                if retained && let Some(slot) = self.run_tabs.slots.last_mut() {
                    slot.messages.statement_failed(&sql, &detail, elapsed);
                    let matches = &sql == submitted;
                    let (original, position) =
                        original_error_location(if matches { mapping.clone() } else { None }, &sql, error.position);
                    slot.error_location = position.zip(slot.messages.entries().last()).map(|(position, message)| {
                        (
                            original,
                            position,
                            message.id,
                            if matches { source.clone() } else { None },
                        )
                    });
                    if activate {
                        self.panel.error_location = slot.error_location.clone();
                    }
                }
                self.report_failure("complete the query", &error.message);
                if activate {
                    self.show_sql_diagnostic(error.message.clone(), cx);
                }
                retained
            }
        }
    }

    pub(crate) fn add_cancelled_run(&mut self, sql: &str, elapsed: Duration) -> bool {
        let mut run = next_run(self.run_tabs.next_number);
        run.rows = 0;
        run.elapsed_ms = Some(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX));
        let source: Source = std::sync::Arc::new(crate::catalog_nav::EmptySource("Cancelled query".into()));
        let mut slot = RunSlot::new(run, Some(source));
        slot.cancelled = true;
        slot.messages.statement_cancelled(sql, elapsed);
        self.retain_result(slot)
    }

    pub(crate) fn query_running(&self) -> bool {
        self.panel
            .running
            .is_some_and(|(generation, _)| generation == self.queries.generation)
            && !self.queries.cancel.is_cancelled()
    }

    pub(crate) fn can_stop_query(&self) -> bool {
        self.query_running()
            || self
                .transaction_statement()
                .is_some_and(|statement| !statement.cancel.is_cancelled())
    }

    fn track_running_query(&mut self, cx: &mut Context<Self>) {
        self.track_running_query_from(Instant::now(), cx);
    }

    pub(crate) fn track_running_query_from(&mut self, started: Instant, cx: &mut Context<Self>) {
        let running = (self.queries.generation, started);
        self.panel.running = Some(running);
        self.panel.long_running_notice_sent = false;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let still_running = this
                    .update(cx, |view, cx| {
                        let still_running = view.panel.running == Some(running);
                        if still_running {
                            view.announce_long_running_query(running, cx);
                            if matches!(view.tabs.current(), Tab::Query) {
                                cx.notify();
                            }
                        }
                        still_running
                    })
                    .unwrap_or(false);
                if !still_running {
                    break;
                }
            }
        })
        .detach();
    }

    fn announce_long_running_query(&mut self, running: (u64, Instant), cx: &mut Context<Self>) {
        let deadline = Duration::from_secs(u64::from(crate::editor::query_execution::QUERY_READ_DEADLINE_SECS));
        if self.panel.running != Some(running)
            || self.panel.long_running_notice_sent
            || !self.query_running()
            || running.1.elapsed() < deadline
        {
            return;
        }
        self.panel.long_running_notice_sent = true;
        let seconds = crate::editor::query_execution::QUERY_READ_DEADLINE_SECS;
        if self.status == RUNNING_STATUS && matches!(self.tabs.current(), Tab::Query) {
            self.status = format!("Query is still running after {seconds} seconds");
        }
        self.notices.push(
            format!(
                "Query has been running for {seconds} seconds. Writes can continue after a read timeout; use Stop to request cancellation."
            ),
            crate::notifications::NoticeKind::LongRunning,
        );
        cx.notify();
    }

    pub(crate) fn stop_query(&mut self) {
        if self.stop_transaction_statement() {
            return;
        }
        if self.query_running() {
            self.queries.cancel.cancel();
            self.status = "Cancellation requested…".into();
        }
    }

    pub(crate) fn show_data_dictionary(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.live.clone() else {
            self.status = "Connect to a database to read its data dictionary".into();
            return;
        };
        let Some(driver) = drivers_registry::default_registry().get(&session.driver_id) else {
            self.status = "This database has no data dictionary".into();
            return;
        };
        let capabilities = driver.capabilities();
        self.tabs.open_query();
        self.sync_grid_owner(cx);
        if !self.grid_is_query {
            return;
        }
        self.status = "Reading the data dictionary…".into();
        self.begin_background_with_context(
            Work::Tool(crate::ToolKind::Dictionary),
            cx,
            move |cancel| {
                let started = Instant::now();
                let result = session.data_dictionary_controlled(capabilities, &cancel);
                (started.elapsed(), result)
            },
            |this, (elapsed, result), cx| match result {
                Ok(table) => {
                    let activate = this.grid_is_query;
                    if let Some(slot) = this.append_run(Some(std::sync::Arc::new(table)), false, activate, cx) {
                        slot.run.elapsed_ms = Some(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX));
                    }
                }
                Err(message) => this.status = message,
            },
        );
    }

    pub(crate) fn add_run(&mut self, source: Option<Source>, cx: &mut App) -> bool {
        self.add_run_with_activity(source, false, cx)
    }

    pub(crate) fn add_run_with_activity(&mut self, source: Option<Source>, activity: bool, cx: &mut App) -> bool {
        let Some(slot) = self.append_run(source, false, self.grid_is_query, cx) else {
            return false;
        };
        slot.activity = activity;
        true
    }

    fn can_activate_query_result(&self, selected: Option<usize>) -> bool {
        matches!(self.tabs.current(), Tab::Query)
            && self
                .run_tabs
                .slots
                .get(self.run_tabs.active)
                .is_none_or(|slot| Some(slot.run.number) == selected)
    }

    fn append_run(
        &mut self,
        source: Option<Source>,
        cancel_process: bool,
        activate: bool,
        cx: &mut App,
    ) -> Option<&mut RunSlot> {
        let mut run = next_run(self.run_tabs.next_number);
        if let Some(source) = &source {
            run.rows = source.total();
        }
        let mut slot = RunSlot::new(run, source);
        slot.cancel_process = cancel_process;
        if !self.retain_result(slot) {
            return None;
        }
        if activate {
            self.activate_run(self.run_tabs.slots.len() - 1, cx);
        }
        self.run_tabs.slots.last_mut()
    }

    fn retain_result(&mut self, slot: RunSlot) -> bool {
        let Some(evictions) = result_evictions(&self.run_tabs, slot.estimated_bytes) else {
            let message = self.retention_failed_message().to_string();
            self.notices.push(message.clone(), notifications::NoticeKind::Error);
            self.status = message;
            return false;
        };
        if !evictions.is_empty() {
            self.notices.push(
                format!(
                    "Closed {} to stay within the retention limit",
                    bookie_gpui::messages::plural(evictions.len(), "older result tab", "older result tabs")
                ),
                notifications::NoticeKind::Success,
            );
        }
        for index in evictions.into_iter().rev() {
            self.run_tabs.slots.remove(index);
            if index < self.run_tabs.active {
                self.run_tabs.active -= 1;
            }
        }
        self.run_tabs.slots.push(slot);
        self.run_tabs.next_number += 1;
        true
    }

    #[cfg(test)]
    pub(crate) fn add_failed_run(&mut self, detail: String, elapsed: std::time::Duration, cx: &mut App) {
        if self.append_failed_run(detail, elapsed) && self.cell_edit(cx).active.is_none() {
            self.activate_run(self.run_tabs.slots.len() - 1, cx);
        }
    }

    fn append_failed_run(&mut self, detail: String, elapsed: std::time::Duration) -> bool {
        let mut run = next_run(self.run_tabs.next_number);
        run.rows = 0;
        run.elapsed_ms = Some(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX));
        let source: Source = std::sync::Arc::new(crate::catalog_nav::EmptySource("Failed query".into()));
        let mut slot = RunSlot::new(run, Some(source));
        slot.failure = Some(detail);
        self.retain_result(slot)
    }

    pub(crate) fn close_tab(&mut self, index: usize, cx: &mut gpui::App) {
        let closing_query = matches!(self.tabs.items.get(index), Some(Tab::Query));
        if self
            .tabs
            .items
            .get(index)
            .is_some_and(|tab| self.table_tab_has_view_edits(tab, cx))
        {
            self.status = "Finish, save or discard the table edits before closing the tab".into();
            return;
        }
        if closing_query && self.transaction_open() {
            self.status = "Commit or roll back the open transaction before closing the query tab".into();
            return;
        }
        if closing_query && self.query_has_view_edits(cx) && self.reject_view_edits(cx) {
            return;
        }
        if closing_query && !self.remember_query_draft(cx) {
            return;
        }
        if index == self.tabs.active
            && matches!(self.tabs.items.get(index), Some(Tab::Table(_) | Tab::Query))
            && let Some(refusal) = self.active_grid_close_refusal()
        {
            self.status = refusal.into();
            return;
        }
        if let Some(Tab::Table(table)) = self.tabs.items.get(index).cloned() {
            self.cancel_table_load(&table);
        }
        self.remember_closed_tab(index);
        if matches!(self.tabs.items.get(index), Some(Tab::Diagram)) {
            self.reset_diagram();
        }
        self.tabs.close(index);
        self.drop_closed_table_panes();
        self.sync_grid_owner(cx);
        if !closing_query {
            return;
        }
        self.invalidate_query();
        self.params.rows.clear();
        self.panel.error_location = None;
        if self.grid_is_query {
            self.invalidate_grid_work();
            self.grid_is_query = false;
        }
        self.clear_query_pane(cx);
        self.clear_result_plan();
        let released = std::mem::take(&mut self.run_tabs.slots);
        cx.background_executor().spawn(async move { drop(released) }).detach();
        self.run_tabs.active = 0;
        self.run_tabs.next_number = 1;
    }

    pub(crate) fn table_tab_has_view_edits(&self, tab: &Tab, cx: &App) -> bool {
        match tab {
            Tab::Table(name) => self
                .table_pane_for(name)
                .is_some_and(|pane| Self::pane_has_edits(pane, cx)),
            _ => false,
        }
    }

    pub(crate) fn query_has_view_edits(&self, cx: &App) -> bool {
        let query = &self.query_pane.read(cx).cell_edit;
        query.active.is_some()
            || !query.edits.is_empty()
            || self.run_tabs.slots.iter().any(|slot| !slot.edits.is_empty())
    }

    pub(crate) fn sync_grid_owner(&mut self, cx: &mut App) {
        self.tab_scroll.scroll_to_item(strip_position(self.tabs.active));
        let target = match self.tabs.current().clone() {
            Tab::Query => None,
            Tab::Table(name) if self.table_pane_for(&name).is_some() => Some(name),
            Tab::Home | Tab::Settings | Tab::History | Tab::AuditLog | Tab::Diagram | Tab::Snapshots => {
                self.cancel_fk_labels();
                return;
            }
            Tab::Table(_) => {
                self.invalidate_grid_work();
                return;
            }
        };
        let unchanged = match &target {
            None => self.grid_is_query,
            Some(name) => !self.grid_is_query && self.grid_table() == name,
        };
        if target.is_none() {
            self.clear_fk_peek();
        }
        if unchanged {
            return;
        }
        if let Some(refusal) = self.grid_switch_refusal(cx) {
            self.status = refusal.into();
            let shown = if self.grid_is_query {
                Tab::Query
            } else {
                Tab::Table(self.grid_table().clone())
            };
            if let Some(index) = self.tabs.items.iter().position(|tab| *tab == shown) {
                self.tabs.active = index;
                self.tab_scroll.scroll_to_item(strip_position(index));
            }
            return;
        }
        self.invalidate_grid_work();
        let query = target.is_none();
        if let Some(name) = target {
            self.clear_fk_peek();
            self.row_inspector.reset();
            self.bring_table_pane_forward(&name);
        }
        self.grid_is_query = query;
        if query {
            self.show_active_run(cx);
        } else {
            self.status.clear();
        }
    }

    fn show_active_run(&mut self, cx: &mut App) {
        let index = self.run_tabs.active;
        match self.run_tabs.slots.get(index).map(|slot| slot.run) {
            Some(run) if self.run_tabs.shown == Some(run.number) => self.show_run_status(index, run, cx),
            Some(run) => self.show_run(index, run, cx),
            None => {
                self.clear_query_pane(cx);
                self.status.clear();
            }
        }
    }

    pub(crate) fn clear_query_pane(&mut self, cx: &mut App) {
        self.run_tabs.shown = None;
        self.query_pane.update(cx, |pane, _| {
            pane.cell_edit.active = None;
            pane.cell_edit.edits.clear();
        });
        Self::reset_pane_history(&self.query_pane, cx);
        Self::reset_find_cursor(&self.query_pane, cx);
        Self::reset_pane_view(
            &self.query_pane,
            std::sync::Arc::new(crate::catalog_nav::EmptySource("Query".into())),
            cx,
        );
    }

    pub(crate) fn active_result_messages(&self) -> &bookie_gpui::messages::MessageLog {
        if self.grid_is_query
            && let Some(slot) = self.run_tabs.slots.get(self.run_tabs.active)
        {
            return &slot.messages;
        }
        &self.panel.messages
    }

    pub(crate) fn active_result_error_location(&self) -> Option<&panel_state::ErrorLocation> {
        if self.grid_is_query
            && let Some(slot) = self.run_tabs.slots.get(self.run_tabs.active)
        {
            return slot.error_location.as_ref();
        }
        self.panel.error_location.as_ref()
    }

    pub(crate) fn activate_run(&mut self, index: usize, cx: &mut App) {
        let Some(run) = self.run_tabs.slots.get(index).map(|slot| slot.run) else {
            return;
        };
        if index != self.run_tabs.active && self.cell_edit(cx).active.is_some() {
            self.status = "Finish or discard the active cell edit using Commands before switching results".into();
            return;
        }
        self.invalidate_grid_work();
        if let Some(previous) = self.run_tabs.slots.get_mut(self.run_tabs.active) {
            previous.edits = self
                .query_pane
                .update(cx, |pane, _| std::mem::take(&mut pane.cell_edit.edits));
        }
        self.show_run(index, run, cx);
    }

    pub(crate) fn select_run(&mut self, index: usize, cx: &mut App) {
        if index != self.run_tabs.active {
            self.activate_run(index, cx);
        }
    }

    pub(crate) fn show_run(&mut self, index: usize, run: Run, cx: &mut App) {
        self.run_tabs.scroll.scroll_to_item(index);
        let edits = std::mem::take(&mut self.run_tabs.slots[index].edits);
        self.query_pane.update(cx, |pane, _| {
            pane.cell_edit.edits = edits;
            pane.cell_edit.active = None;
        });
        Self::reset_pane_history(&self.query_pane, cx);
        self.run_tabs.active = index;
        self.run_tabs.shown = Some(run.number);
        let source = self
            .run_tabs
            .slots
            .get(index)
            .and_then(|slot| slot.source.clone())
            .unwrap_or_else(|| std::sync::Arc::new(Synthetic::new(run.rows)));
        Self::reset_pane_view(&self.query_pane, source, cx);
        Self::reset_find_cursor(&self.query_pane, cx);
        self.show_run_status(index, run, cx);
    }

    fn show_run_status(&mut self, index: usize, run: Run, cx: &App) {
        self.run_tabs.scroll.scroll_to_item(index);
        let source = self.query_pane.read(cx).view.source.clone();
        self.show_plan_of(source.as_ref());
        if self.run_tabs.slots[index].failure.is_some() {
            self.panel.view = ResultView::Messages;
            self.status = format!("{} · failed", run.label());
        } else if self.run_tabs.slots[index].cancelled {
            self.panel.view = ResultView::Messages;
            self.status = format!("{} · cancelled", run.label());
        } else {
            if self.panel.view == ResultView::Messages {
                self.panel.view = ResultView::Table;
            }
            self.status = self.run_tabs.slots[index].footer_label();
        }
    }

    fn retention_failed_message(&self) -> &'static str {
        if self.run_tabs.slots.iter().any(|slot| slot.pinned) {
            RETENTION_FAILED_KEPT
        } else {
            RETENTION_FAILED
        }
    }

    pub(crate) fn toggle_run_pin(&mut self) {
        let Some(slot) = self.run_tabs.slots.get_mut(self.run_tabs.active) else {
            return;
        };
        slot.pinned = !slot.pinned;
        self.status = if slot.pinned {
            format!("Keeping {}; newer results will not close it", slot.run.label())
        } else {
            format!("{} can be closed to make room again", slot.run.label())
        };
    }

    pub(crate) fn close_run(&mut self, index: usize, cx: &mut App) {
        if index >= self.run_tabs.slots.len() {
            return;
        }
        let query = &self.query_pane.read(cx).cell_edit;
        let drops_edits = !self.run_tabs.slots[index].edits.is_empty()
            || (index == self.run_tabs.active && (query.active.is_some() || !query.edits.is_empty()));
        if drops_edits && self.reject_view_edits(cx) {
            return;
        }
        if self.run_tabs.slots[index]
            .streamed()
            .is_some_and(|stream| stream.is_receiving())
        {
            self.invalidate_query();
        }
        self.run_tabs.slots.remove(index);
        if index < self.run_tabs.active {
            self.run_tabs.active -= 1;
            return;
        }
        if index != self.run_tabs.active {
            return;
        }
        self.invalidate_grid_work();
        self.query_pane.update(cx, |pane, _| pane.cell_edit.edits.clear());
        Self::reset_pane_history(&self.query_pane, cx);
        if self.run_tabs.slots.is_empty() {
            self.clear_result_plan();
            self.clear_query_pane(cx);
            self.status = "No results".into();
            return;
        }
        let next = index.min(self.run_tabs.slots.len() - 1);
        self.show_run(next, self.run_tabs.slots[next].run, cx);
    }
}

fn query_status_is_running(status: &str) -> bool {
    status == RUNNING_STATUS || status.starts_with(LONG_RUNNING_STATUS_PREFIX)
}

fn strip_position(tab_index: usize) -> usize {
    tab_index.saturating_sub(1)
}

#[cfg(test)]
mod retention_tests {
    use super::*;

    #[test]
    fn result_retention_protects_the_selected_result_and_in_flight_sources() {
        let held: Source = std::sync::Arc::new(crate::catalog_nav::EmptySource("Held".into()));
        let mut tabs = panel_state::RunTabs::new(RunSlot::new(next_run(1), None));
        tabs.slots[0].estimated_bytes = MAX_RETAINED_RESULT_BYTES / 2;
        let mut owned = RunSlot::new(next_run(2), Some(held.clone()));
        owned.estimated_bytes = MAX_RETAINED_RESULT_BYTES / 4;
        tabs.slots.push(owned);
        let mut idle = RunSlot::new(next_run(3), None);
        idle.estimated_bytes = MAX_RETAINED_RESULT_BYTES / 4;
        tabs.slots.push(idle);

        assert_eq!(result_evictions(&tabs, MAX_RETAINED_RESULT_BYTES / 4), Some(vec![2]));
        assert_eq!(result_evictions(&tabs, MAX_RETAINED_RESULT_BYTES / 2), None);
        drop(held);
        assert_eq!(result_evictions(&tabs, MAX_RETAINED_RESULT_BYTES / 2), Some(vec![1, 2]));
    }

    #[test]
    fn an_inactive_stream_can_be_evicted_once_its_last_worker_releases_it() {
        use bookie_gpui::streamed_source::StreamedSource;
        let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::default()
            .create()
            .unwrap();
        let source = std::sync::Arc::new(StreamedSource::new("SELECT 1".into(), vec![], spool));
        let mut tabs = panel_state::RunTabs::new(RunSlot::new(next_run(1), None));
        let mut stream = RunSlot::new(next_run(2), Some(source.clone()));
        stream.estimated_bytes = MAX_RETAINED_RESULT_BYTES;
        tabs.slots.push(stream);

        assert_eq!(result_evictions(&tabs, 1), None);
        drop(source);
        assert!(tabs.slots[1].streamed().is_some());
        assert_eq!(result_evictions(&tabs, 1), Some(vec![1]));
    }

    #[test]
    fn result_retention_bounds_even_empty_results() {
        let mut tabs = panel_state::RunTabs::new(RunSlot::new(next_run(1), None));
        for number in 2..=MAX_RESULT_TABS {
            tabs.slots.push(RunSlot::new(next_run(number), None));
        }
        tabs.active = 1;
        assert_eq!(result_evictions(&tabs, 0), Some(vec![0]));
    }

    #[test]
    fn a_kept_result_is_never_chosen_for_eviction() {
        let mut tabs = panel_state::RunTabs::new(RunSlot::new(next_run(1), None));
        for number in 2..=MAX_RESULT_TABS {
            tabs.slots.push(RunSlot::new(next_run(number), None));
        }
        tabs.active = 1;
        tabs.slots[0].pinned = true;
        assert_eq!(
            result_evictions(&tabs, 0),
            Some(vec![2]),
            "the next oldest goes instead"
        );
        for slot in tabs.slots.iter_mut() {
            slot.pinned = true;
        }
        assert_eq!(
            result_evictions(&tabs, 0),
            None,
            "with everything kept there is no room"
        );
    }
}
