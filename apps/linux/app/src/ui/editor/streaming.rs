use super::stream_pages::{StreamPageCache, StreamTerminal};
use super::*;
use relm4::ComponentSender;

pub(in crate::ui) enum Input {
    Started(StreamStart),
    Page(StreamPageUpdate),
    LoadPage {
        generation: u64,
        index: u64,
        identity: StatementIdentity,
        spool: bookie_app_services::stream_result_spool::StreamResultSpool,
        columns: Vec<bookie_core::ColumnInfo>,
        resident_pages: super::stream_pages::ResidentPageStore,
        lease: bookie_results::stream_page_budget::StreamPageLease,
    },
    PageLoaded {
        generation: u64,
        index: u64,
        identity: StatementIdentity,
        result: Result<std::sync::Arc<QueryResult>, String>,
        resident_pages: super::stream_pages::ResidentPageStore,
        lease: Option<bookie_results::stream_page_budget::StreamPageLease>,
    },
    Finished {
        generation: u64,
        terminal: StreamTerminal,
    },
}

pub(in crate::ui) struct StreamPageUpdate {
    pub(super) generation: u64,
    pub(super) sequence: u64,
    pub(super) page: std::sync::Arc<QueryResult>,
    pub(super) messages: bookie_core::ServerMessages,
    pub(super) spooled: bool,
    pub(super) lease: bookie_results::stream_page_budget::StreamPageLease,
    pub(super) first_row_ms: Option<u128>,
    pub(super) accepted: tokio::sync::oneshot::Sender<bool>,
}

struct SpoolPageLoad {
    generation: u64,
    index: u64,
    identity: StatementIdentity,
    spool: bookie_app_services::stream_result_spool::StreamResultSpool,
    columns: Vec<bookie_core::ColumnInfo>,
    resident_pages: super::stream_pages::ResidentPageStore,
    lease: bookie_results::stream_page_budget::StreamPageLease,
}

pub(in crate::ui) struct StreamStart {
    pub(super) generation: u64,
    pub(super) identity: StatementIdentity,
    pub(super) sql_preview: String,
    pub(super) sql: String,
    pub(super) export_query: Option<bookie_results::stream_export::StreamExportQuery>,
    pub(super) spool: bookie_app_services::stream_result_spool::StreamResultSpool,
    pub(super) query_started: std::time::Instant,
    pub(super) approval_wait_before: std::time::Duration,
    pub(super) accepted: tokio::sync::oneshot::Sender<bool>,
}

pub(super) struct ActiveStream {
    generation: u64,
    identity: StatementIdentity,
    sql_preview: String,
    sql: String,
    export_query: Option<bookie_results::stream_export::StreamExportQuery>,
    spool: bookie_app_services::stream_result_spool::StreamResultSpool,
    cache: StreamPageCache,
    messages: bookie_core::ServerMessages,
    error: Option<String>,
    first_row_ms: Option<u128>,
    query_started: std::time::Instant,
    approval_wait_before: std::time::Duration,
}

impl ActiveStream {
    fn outcome(&mut self, terminal: StreamTerminal) -> StatementOutcome {
        let approval_wait = crate::services::approval_wait::waited().saturating_sub(self.approval_wait_before);
        let elapsed_ms = self.query_started.elapsed().saturating_sub(approval_wait).as_millis();
        let first_row_ms = self.first_row_ms.or_else(|| {
            (matches!(&terminal, StreamTerminal::Complete) && self.cache.total_rows() == 0).then_some(elapsed_ms)
        });
        StatementOutcome {
            identity: self.identity,
            sql_preview: self.sql_preview.clone(),
            sql: self.sql.clone(),
            elapsed_ms,
            kind: StatementOutcomeKind::Streamed(Box::new(self.cache.snapshot_with_spool(
                terminal,
                self.export_query.clone(),
                self.generation,
                Some(self.spool.clone()),
            ))),
            pinned: false,
            detail: super::outcome_detail::OutcomeDetail {
                messages: self.messages.clone(),
                approval_wait_ms: approval_wait.as_millis(),
                first_row_ms,
                ..Default::default()
            },
        }
    }
}

fn take_stream_for_generation(streaming: &mut Option<ActiveStream>, generation: u64) -> Option<ActiveStream> {
    if streaming.as_ref().is_some_and(|stream| stream.generation == generation) {
        return streaming.take();
    }
    None
}

impl std::fmt::Debug for Input {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("stream input")
    }
}

impl SqlEditor {
    #[cfg(test)]
    pub(super) fn inject_stream_for_test(
        &mut self,
        page: std::sync::Arc<QueryResult>,
        spool: bookie_app_services::stream_result_spool::StreamResultSpool,
        sender: &ComponentSender<Self>,
    ) {
        let generation = self.run_generation.start_new();
        let identity = StatementIdentity::default();
        let sql = "SELECT streamed fixture".to_owned();
        self.set_running(true, false, sender);
        self.executions.insert(
            generation,
            super::ExecutionContext {
                sql: sql.clone(),
                source: None,
                lexical: None,
                metadata: crate::services::database_service::ConnectionMetadata {
                    id: self.connection_id.unwrap_or_default(),
                    name: "stream fixture".into(),
                    driver_id: "postgres".into(),
                    environment: bookie_core::Environment::Local,
                    read_only: false,
                    server_version: None,
                    query_timeout_secs: None,
                },
                started_at: std::time::SystemTime::now(),
                timeout_secs: 30,
            },
        );
        let (accepted, _) = tokio::sync::oneshot::channel();
        self.on_stream_input(
            Input::Started(StreamStart {
                generation,
                identity,
                sql_preview: sql.clone(),
                sql,
                export_query: None,
                spool: spool.clone(),
                query_started: std::time::Instant::now(),
                approval_wait_before: crate::services::approval_wait::waited(),
                accepted,
            }),
            sender,
        );
        let lease = spool.page_budget().retain(&page).expect("test page fits the budget");
        let first_row_ms = (!page.rows.is_empty()).then_some(0);
        let (accepted, _) = tokio::sync::oneshot::channel();
        self.on_stream_input(
            Input::Page(StreamPageUpdate {
                generation,
                sequence: 0,
                page,
                messages: Default::default(),
                spooled: true,
                lease,
                first_row_ms,
                accepted,
            }),
            sender,
        );
        self.on_stream_finished(generation, StreamTerminal::Complete, sender);
    }

    pub(super) fn on_stream_input(&mut self, input: Input, sender: &ComponentSender<Self>) {
        match input {
            Input::Started(start) => self.on_stream_started(start, sender),
            Input::Page(page) => self.on_stream_page(page, sender),
            Input::LoadPage {
                generation,
                index,
                identity,
                spool,
                columns,
                resident_pages,
                lease,
            } => load_stream_page(
                sender,
                SpoolPageLoad {
                    generation,
                    index,
                    identity,
                    spool,
                    columns,
                    resident_pages,
                    lease,
                },
            ),
            Input::PageLoaded {
                generation,
                index,
                identity,
                result,
                resident_pages,
                lease,
            } => super::stream_view::complete_page_load_retained(
                super::stream_view::PageLoadContext {
                    holder: self.results_surface(),
                    generation,
                    index,
                    identity,
                    grid_sender: &self.grid_sender,
                    connection_id: self.connection_id,
                    database: self.database.clone(),
                    settings_store: self.result_view_settings.clone(),
                },
                result,
                resident_pages,
                lease,
            ),
            Input::Finished { generation, terminal } => self.on_stream_finished(generation, terminal, sender),
        }
    }

    pub(super) fn on_stream_started(&mut self, start: StreamStart, sender: &ComponentSender<Self>) {
        let StreamStart {
            generation,
            identity,
            sql_preview,
            sql,
            export_query,
            spool,
            query_started,
            approval_wait_before,
            accepted,
        } = start;
        let page_budget = spool.page_budget();
        if !self.run_generation.accepts(generation) {
            let _ = accepted.send(false);
            return;
        }
        self.streaming = Some(ActiveStream {
            generation,
            identity,
            sql_preview,
            sql,
            export_query,
            spool,
            cache: StreamPageCache::with_budget(page_budget),
            messages: Default::default(),
            error: None,
            first_row_ms: None,
            query_started,
            approval_wait_before,
        });
        self.stream_eviction_cursor = Default::default();
        if self.results_surface().first_child().is_none() {
            let loading = waiting_for_stream_page();
            self.show_pins_above(&loading, sender);
        }
        let _ = accepted.send(true);
    }

    pub(super) fn on_stream_page(&mut self, page: StreamPageUpdate, sender: &ComponentSender<Self>) {
        let StreamPageUpdate {
            generation,
            sequence,
            page,
            messages,
            spooled,
            lease,
            first_row_ms,
            accepted,
        } = page;
        if !self.run_generation.accepts(generation) {
            let _ = accepted.send(false);
            return;
        }
        let (outcome, total_rows) = {
            let Some(stream) = self.streaming.as_mut().filter(|stream| stream.generation == generation) else {
                let _ = accepted.send(false);
                return;
            };
            if stream.first_row_ms.is_none() {
                stream.first_row_ms = first_row_ms;
            }
            stream.messages.extend(messages);
            if let Err(error) = stream.cache.append_with_lease(sequence, page, spooled, lease) {
                let message = match error {
                    stream_pages::PageAppendError::OutOfOrder => {
                        bookie_app_services::tr!("A streamed result page arrived out of order.")
                    }
                    stream_pages::PageAppendError::SchemaChanged => {
                        bookie_app_services::tr!("The result columns changed between pages.")
                    }
                    stream_pages::PageAppendError::InvalidRowWidth => {
                        bookie_app_services::tr!("A result page did not match its columns.")
                    }
                    stream_pages::PageAppendError::RetentionLimit => {
                        bookie_app_services::tr!(
                            "The result memory budget is full and temporary storage is unavailable."
                        )
                    }
                    stream_pages::PageAppendError::StorageIncomplete => {
                        bookie_app_services::tr!(
                            "Temporary result storage is incomplete; no more pages can be accepted."
                        )
                    }
                };
                stream.error = Some(message);
                let _ = accepted.send(false);
                return;
            }
            if !spooled {
                stream.error = Some(bookie_app_services::tr!(
                    "BookiE could not keep the complete result in temporary storage. The received rows remain available."
                ));
            }
            (stream.outcome(StreamTerminal::Loading), stream.cache.total_rows())
        };
        self.show_stream_page(outcome, total_rows, sender);
        let _ = accepted.send(true);
    }

    fn show_stream_page(&mut self, outcome: StatementOutcome, total_rows: usize, sender: &ComponentSender<Self>) {
        self.pinned.set_latest(outcome);
        self.refresh_pin_button();
        let target = super::stream_view::LiveStreamTarget {
            grid_sender: &self.grid_sender,
            connection_id: self.connection_id,
            database: self.database.clone(),
            settings_store: self.result_view_settings.clone(),
        };
        let surface = self.results_surface().clone();
        let updated = if let Some(outcome) = self.pinned.latest().last() {
            match &outcome.kind {
                StatementOutcomeKind::Streamed(result) => super::stream_view::update_live_stream(
                    &surface,
                    outcome,
                    result,
                    &target,
                    &mut self.stream_eviction_cursor,
                ),
                _ => false,
            }
        } else {
            false
        };
        if !updated {
            self.clear_result_surface();
            let shown = self.pinned.displayed();
            render_outcomes(
                self.results_surface(),
                &shown,
                &self.grid_sender,
                self.connection_id,
                self.database.clone(),
                self.result_view_settings.clone(),
                Some(sender),
            );
        }
        self.status.set_label(
            &bookie_app_services::tr!("Received {n} rows")
                .replace("{n}", &crate::ui::count_format::format_thousands(total_rows as u128)),
        );
    }

    pub(super) fn on_stream_finished(
        &mut self,
        generation: u64,
        terminal: StreamTerminal,
        sender: &ComponentSender<Self>,
    ) {
        let Some((run_terminal, context)) = self.finish_run(generation, sender) else {
            return;
        };
        let visible_page = self.visible_stream_page(generation);
        let elapsed = SystemTime::now()
            .duration_since(context.started_at)
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0);
        let timed_out = (context.timeout_secs, context.sql.clone());
        let (terminal, rows, mut outcomes) =
            finish_stream_outcomes(take_stream_for_generation(&mut self.streaming, generation), terminal);
        let outcome_elapsed = outcomes
            .first()
            .map_or(elapsed.max(0) as u128, |outcome| outcome.elapsed_ms)
            .min(i64::MAX as u128) as i64;
        super::error_navigation::locate(generation, &context, &mut outcomes);
        self.mark_statements(&context, run_terminal.replace_ui, &outcomes);
        self.finish_stream_history(context, outcome_elapsed, rows, &terminal);
        if !run_terminal.replace_ui {
            return;
        }
        self.cancel_token = None;
        self.apply_stream_status(&terminal, outcome_elapsed, timed_out);
        let (timing, _) = super::outcome_detail::totals(&outcomes);
        self.status.set_tooltip_text(Some(&timing.tooltip()));
        let shown = self.pinned.show(outcomes);
        self.refresh_pin_button();
        self.clear_result_surface();
        render_outcomes(
            self.results_surface(),
            &shown,
            &self.grid_sender,
            self.connection_id,
            self.database.clone(),
            self.result_view_settings.clone(),
            Some(sender),
        );
        self.decide_result_edits(&shown, sender);
        self.restore_stream_page(generation, visible_page);
    }

    fn finish_stream_history(
        &mut self,
        context: super::ExecutionContext,
        elapsed: i64,
        rows: Option<i64>,
        terminal: &StreamTerminal,
    ) {
        let history_outcome = match terminal {
            StreamTerminal::Complete => Outcome::Success,
            StreamTerminal::Cancelled => Outcome::Cancelled,
            StreamTerminal::TimedOut => Outcome::Error(bookie_app_services::tr!("Query timed out")),
            StreamTerminal::Failed(message) => Outcome::Error(message.to_string()),
            StreamTerminal::Loading => Outcome::Error(bookie_app_services::tr!("Stream ended before completion")),
        };
        if self.ends_quiet_run() {
            let _ = context;
            return;
        }
        self.record_history(context, elapsed, rows.filter(|rows| *rows > 0), history_outcome);
    }

    fn apply_stream_status(&mut self, terminal: &StreamTerminal, elapsed: i64, timed_out: (u32, String)) {
        match terminal {
            StreamTerminal::Complete => self
                .status
                .set_label(&bookie_app_services::tr!("done in {ms} ms").replace("{ms}", &elapsed.max(0).to_string())),
            StreamTerminal::Cancelled => self.status.set_label(&bookie_app_services::tr!("cancelled")),
            StreamTerminal::TimedOut => {
                self.status.set_label(&bookie_app_services::tr!("timed out"));
                self.offer_longer_timeout(timed_out.0, timed_out.1);
            }
            StreamTerminal::Failed(message) => self.status.set_label(message),
            StreamTerminal::Loading => self.status.set_label(&bookie_app_services::tr!("error")),
        }
    }

    fn visible_stream_page(&self, generation: u64) -> Option<u64> {
        let root = self.results_surface().clone().upcast::<gtk::Widget>();
        super::stream_view::visible_page_index(&root, generation)
    }

    fn restore_stream_page(&self, generation: u64, page_index: Option<u64>) {
        if let Some(page_index) = page_index {
            super::stream_view::restore_page_selection(self.results_surface(), generation, page_index);
        }
    }
}

fn finish_stream_outcomes(
    stream: Option<ActiveStream>,
    terminal: StreamTerminal,
) -> (StreamTerminal, Option<i64>, Vec<StatementOutcome>) {
    let terminal = stream
        .as_ref()
        .and_then(|stream| stream.error.clone())
        .map_or(terminal, |message| StreamTerminal::Failed(message.into()));
    let terminal = stream.as_ref().map_or_else(
        || terminal.clone(),
        |stream| stream.cache.honest_terminal(terminal.clone()),
    );
    let rows = stream.as_ref().map(|stream| stream.cache.total_rows() as i64);
    let outcome = stream.map(|mut stream| stream.outcome(terminal.clone()));
    (terminal, rows, outcome.into_iter().collect())
}

fn load_stream_page(sender: &ComponentSender<SqlEditor>, request: SpoolPageLoad) {
    let SpoolPageLoad {
        generation,
        index,
        identity,
        spool,
        columns,
        resident_pages,
        mut lease,
    } = request;
    let loader = sender.clone();
    sender.command(move |_, shutdown| {
        shutdown
            .register(async move {
                let result = spool
                    .load_page_retained(index, columns, lease.clone())
                    .await
                    .map_err(|_| bookie_app_services::tr!("The saved result page could not be read.").to_string())
                    .and_then(|page| {
                        if lease.resize_page(&page) {
                            Ok(page)
                        } else {
                            Err(bookie_app_services::tr!("The result memory budget is full.").to_string())
                        }
                    });
                let lease = result.as_ref().ok().map(|_| lease);
                loader.input(SqlEditorInput::Stream(Input::PageLoaded {
                    generation,
                    index,
                    identity,
                    result,
                    resident_pages,
                    lease,
                }));
            })
            .drop_on_shutdown()
    });
}

fn waiting_for_stream_page() -> adw::StatusPage {
    adw::StatusPage::builder()
        .title(bookie_app_services::tr!("Waiting for result pages"))
        .icon_name("content-loading-symbolic")
        .vexpand(true)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stale_run_completion_keeps_the_newer_stream() {
        let mut streaming = Some(ActiveStream {
            generation: 2,
            identity: StatementIdentity::default(),
            sql_preview: "SELECT 2".into(),
            sql: "SELECT 2".into(),
            export_query: None,
            spool: bookie_app_services::stream_result_spool::StreamResultSpoolManager::default()
                .create()
                .expect("test spool"),
            cache: StreamPageCache::default(),
            messages: Default::default(),
            error: None,
            first_row_ms: None,
            query_started: std::time::Instant::now(),
            approval_wait_before: crate::services::approval_wait::waited(),
        });

        assert!(take_stream_for_generation(&mut streaming, 1).is_none());
        assert_eq!(streaming.as_ref().map(|stream| stream.generation), Some(2));
    }

    #[test]
    fn an_unspooled_result_reports_failure_to_history_and_status() {
        let mut cache = StreamPageCache::default();
        let page = std::sync::Arc::new(bookie_core::QueryResult {
            columns: Vec::new(),
            rows: Default::default(),
            truncated: false,
        });
        cache.append_with_storage_status(0, page, false).unwrap();
        let stream = ActiveStream {
            generation: 1,
            identity: StatementIdentity::default(),
            sql_preview: "SELECT 1".into(),
            sql: "SELECT 1".into(),
            export_query: None,
            spool: bookie_app_services::stream_result_spool::StreamResultSpoolManager::default()
                .create()
                .unwrap(),
            cache,
            messages: Default::default(),
            error: None,
            first_row_ms: None,
            query_started: std::time::Instant::now(),
            approval_wait_before: crate::services::approval_wait::waited(),
        };
        let (terminal, _, outcomes) = finish_stream_outcomes(Some(stream), StreamTerminal::Complete);
        assert!(matches!(terminal, StreamTerminal::Failed(_)));
        assert!(
            matches!(&outcomes[0].kind, StatementOutcomeKind::Streamed(result) if matches!(result.terminal, StreamTerminal::Failed(_)))
        );
    }

    #[test]
    fn an_empty_completed_stream_uses_completion_time_instead_of_first_row_time() {
        let spool = bookie_app_services::stream_result_spool::StreamResultSpoolManager::default()
            .create()
            .expect("test spool");
        let mut stream = ActiveStream {
            generation: 1,
            identity: StatementIdentity::default(),
            sql_preview: "SELECT 1 WHERE false".into(),
            sql: "SELECT 1 WHERE false".into(),
            export_query: None,
            spool,
            cache: StreamPageCache::default(),
            messages: Default::default(),
            error: None,
            first_row_ms: None,
            query_started: std::time::Instant::now(),
            approval_wait_before: crate::services::approval_wait::waited(),
        };

        let outcome = stream.outcome(StreamTerminal::Complete);
        assert_eq!(outcome.detail.first_row_ms, Some(outcome.elapsed_ms));
    }

    #[test]
    #[ignore = "requires an isolated GTK display"]
    fn a_stream_waits_with_a_loading_status_page() {
        relm4::adw::init().unwrap();
        let page = waiting_for_stream_page();

        assert_eq!(page.title(), "Waiting for result pages");
        assert_eq!(page.icon_name().as_deref(), Some("content-loading-symbolic"));
    }
}
