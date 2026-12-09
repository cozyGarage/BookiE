use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use bookie_app_services::interactive_session::CursorStreamTerminal;
use bookie_gpui::live::LiveSession;
use bookie_gpui::source::ResultSource;
use bookie_results::stream_page_cache::StreamTerminal;
use tokio::sync::mpsc;

use super::*;

fn stream_error_location(
    submitted: &super::SubmittedQuery,
    failure: &bookie_gpui::live::QueryFailure,
    message_id: u64,
) -> Option<panel_state::ErrorLocation> {
    let (sql, position) = super::original_error_location(submitted.2.clone(), &submitted.0, failure.position);
    Some((sql, position?, message_id, submitted.1.clone()))
}

impl GridView {
    pub(super) fn start_stream_run(
        &mut self,
        execution: crate::query_execution::Execution,
        session: Arc<LiveSession>,
        submitted: SubmittedQuery,
        selected: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let run = Rc::new(Cell::new(None));
        let result_run = run.clone();
        let current_session = session.clone();
        let started = Instant::now();
        let (send, mut inbox) = mpsc::channel(1);
        self.begin_background_with_context(
            Work::Query,
            cx,
            move |cancel| execution.stream(&session, cancel, send),
            move |this, result, cx| {
                if this.is_current_session(&current_session) {
                    this.finish_stream_run(result_run.get(), submitted, started.elapsed(), result, cx);
                }
            },
        );
        let generation = self.queries.generation;
        cx.spawn(async move |entity, cx| {
            while let Some(event) = inbox.recv().await {
                let crate::query_execution::PageEvent {
                    accepted,
                    index,
                    page,
                    source,
                } = event;
                let accepted_page = entity
                    .update(cx, |this, cx| {
                        if this.queries.generation != generation || this.queries.cancel.is_cancelled() {
                            return false;
                        }
                        if let Some(number) = run.get()
                            && !this.runs(cx).slots.iter().any(|slot| slot.run.number == number)
                        {
                            return false;
                        }
                        let messages = page.page.messages.clone();
                        if source.append(index, page).is_err() {
                            source.finish(StreamTerminal::Failed(
                                "The server returned an invalid result page".into(),
                            ));
                            return false;
                        }
                        if !this.show_stream_page(&run, &source, selected, &messages, cx) {
                            return false;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                let _ = accepted.send(accepted_page);
                if !accepted_page {
                    break;
                }
            }
        })
        .detach();
        self.track_running_query_from(started, cx);
    }

    pub(crate) fn show_stream_page(
        &mut self,
        run: &Cell<Option<usize>>,
        source: &Arc<bookie_gpui::streamed_source::StreamedSource>,
        selected: Option<usize>,
        messages: &bookie_core::ServerMessages,
        cx: &mut Context<Self>,
    ) -> bool {
        if run.get().is_none() {
            let activate = self.can_activate_query_result(selected, cx) && self.cell_edit(cx).active.is_none();
            if !self.append_run(Some(source.clone()), false, activate, cx) {
                return false;
            }
            run.set(self.runs(cx).slots.last().map(|slot| slot.run.number));
        }
        let rows = source.total();
        self.update_runs(cx, |runs| {
            if let Some(slot) = runs.slots.iter_mut().find(|slot| Some(slot.run.number) == run.get()) {
                slot.run.rows = rows;
                slot.messages.server_messages(messages);
            }
        });
        if run.get().is_some() && self.runs(cx).shown == run.get() {
            let continuous = self.continuous;
            self.query_pane(cx).update(cx, |pane, _| {
                pane.view
                    .update_pager(continuous, |pager| *pager = pager.with_received_total(rows));
            });
        }
        if self.active_stream_run(cx) == run.get() {
            self.request_visible_stream_rows(cx);
        }
        true
    }

    fn request_visible_stream_rows(&self, cx: &mut Context<Self>) {
        let table = self.query_pane(cx).read(cx).table.clone();
        let visible = table.read(cx).delegate().stream_visible_indices();
        self.request_stream_rows(&visible, cx);
    }

    pub(crate) fn request_stream_rows(&self, indices: &[u64], cx: &mut Context<Self>) {
        let source = self.query_pane(cx).read(cx).view.source.clone();
        let Some(stream) = source.streamed() else {
            return;
        };
        stream.show_rows(indices);
        while let Some(index) = stream.next_request() {
            let source = source.clone();
            cx.spawn(async move |entity, cx| {
                let worker_source = source.clone();
                let result = bookie_app_services::service_runtime::run(async move {
                    if let Some(stream) = worker_source.streamed() {
                        stream.load_requested_page(index).await;
                    }
                })
                .await;
                if result.is_err()
                    && let Some(stream) = source.streamed()
                {
                    stream.fail_page_load(index);
                }
                let _ = entity.update(cx, |view, cx| {
                    if view.grid_is_query && Arc::ptr_eq(&view.query_pane(cx).read(cx).view.source, &source) {
                        view.request_visible_stream_rows(cx);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    fn active_stream_run(&self, cx: &App) -> Option<usize> {
        if !matches!(self.tabs.current(), Tab::Query) {
            return None;
        }
        let runs = self.runs(cx);
        let slot = runs.slots.get(runs.active)?;
        slot.streamed().map(|_| slot.run.number)
    }

    fn finish_stream_run(
        &mut self,
        number: Option<usize>,
        submitted: SubmittedQuery,
        elapsed: Duration,
        result: Result<CursorStreamTerminal, bookie_gpui::live::QueryFailure>,
        cx: &mut Context<Self>,
    ) {
        self.panel.running = None;
        self.panel.long_running_notice_sent = false;
        if number.is_some_and(|number| !self.runs(cx).slots.iter().any(|slot| slot.run.number == number)) {
            return;
        }
        let mut query_failure = None;
        let terminal = match result {
            Ok(CursorStreamTerminal::Complete) => StreamTerminal::Complete,
            Ok(CursorStreamTerminal::TimedOut) => StreamTerminal::TimedOut,
            Ok(CursorStreamTerminal::Cancelled) => StreamTerminal::Cancelled,
            Ok(CursorStreamTerminal::Failed(failure)) => {
                let failure = crate::query_execution::stream_failure(&failure);
                let terminal = StreamTerminal::Failed(failure.message.clone());
                query_failure = Some(failure);
                terminal
            }
            Err(error) if error.cancelled => StreamTerminal::Cancelled,
            Err(error) => {
                self.apply_query_outcome(
                    crate::query_execution::Outcome {
                        sql: submitted.0.clone(),
                        elapsed,
                        result: Err(error),
                    },
                    &submitted,
                    false,
                    matches!(self.tabs.current(), Tab::Query),
                    cx,
                );
                return;
            }
        };
        let active = number.is_some() && self.active_stream_run(cx) == number;
        let Some(index) = self
            .runs(cx)
            .slots
            .iter()
            .position(|slot| Some(slot.run.number) == number)
        else {
            if terminal == StreamTerminal::Cancelled {
                self.add_cancelled_run(&submitted.0, elapsed, cx);
                self.status = "Query cancelled".into();
            } else {
                let detail = match terminal {
                    StreamTerminal::TimedOut => "Query timed out".into(),
                    StreamTerminal::Failed(message) => message,
                    _ => "The server returned no result page".into(),
                };
                if self.append_failed_run(detail.clone(), elapsed, cx) {
                    let error_location = self
                        .update_last_run(cx, |slot| {
                            slot.messages.statement_failed(&submitted.0, &detail, elapsed);
                            slot.error_location = query_failure.as_ref().and_then(|failure| {
                                slot.messages
                                    .entries()
                                    .last()
                                    .and_then(|message| stream_error_location(&submitted, failure, message.id))
                            });
                            slot.error_location.clone()
                        })
                        .flatten();
                    if matches!(self.tabs.current(), Tab::Query)
                        && let Some(failure) = query_failure.as_ref()
                    {
                        self.panel.error_location = error_location;
                        self.show_sql_diagnostic(failure.message.clone(), cx);
                    }
                    if let Some(failure) = query_failure.as_ref() {
                        self.report_failure("complete the query", &failure.message);
                    }
                }
            }
            return;
        };
        let footer = self.update_runs(cx, |runs| {
            let slot = &mut runs.slots[index];
            let source = slot.streamed()?;
            let cancelled = terminal == StreamTerminal::Cancelled;
            source.finish(terminal);
            let partial = source.is_partial();
            let footer = slot.footer_label();
            let rows = source.total();
            let origin = source.origin();
            if cancelled {
                slot.messages.statement_cancelled(&submitted.0, elapsed);
            } else if partial {
                slot.messages.statement_failed(&submitted.0, &origin, elapsed);
                if let Some(failure) = query_failure.as_ref() {
                    slot.error_location = slot
                        .messages
                        .entries()
                        .last()
                        .and_then(|message| stream_error_location(&submitted, failure, message.id));
                }
            } else {
                slot.messages.statement_ok(&submitted.0, rows, false, elapsed);
            }
            slot.run.elapsed_ms = u64::try_from(elapsed.as_millis()).ok();
            Some((footer, slot.error_location.clone()))
        });
        if active && let Some((footer, error_location)) = footer {
            self.status = footer;
            if let Some(failure) = query_failure.as_ref() {
                self.panel.error_location = error_location;
                self.show_sql_diagnostic(failure.message.clone(), cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bookie_app_services::interactive_session::{CursorPageError, CursorStreamFailure, RetainedCursorPage};

    #[gpui::test]
    fn completion_does_not_reopen_a_closed_stream_result(cx: &mut gpui::TestAppContext) {
        let (view, cx, _orders) = crate::live_ui_tests::open_live(cx);
        view.update(cx, |view, cx| {
            let count = view.runs(cx).slots.len();
            let status = view.status.clone();
            view.finish_stream_run(
                Some(usize::MAX),
                ("SELECT 1".into(), None, None),
                Duration::ZERO,
                Ok(CursorStreamTerminal::Cancelled),
                cx,
            );
            assert_eq!(view.runs(cx).slots.len(), count);
            assert_eq!(view.status, status);
        });
    }

    #[gpui::test]
    fn stream_footer_preserves_terminal_status_without_repeating_success_counts(cx: &mut gpui::TestAppContext) {
        let (view, cx, _orders) = crate::live_ui_tests::open_live(cx);
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            for terminal in [CursorStreamTerminal::Complete, CursorStreamTerminal::Cancelled] {
                let cancelled = matches!(terminal, CursorStreamTerminal::Cancelled);
                let sql = "SELECT * FROM orders".to_string();
                let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::default()
                    .create()
                    .unwrap();
                let columns = bookie_gpui::core_bridge::column_infos();
                let result = Arc::new(bookie_core::QueryResult {
                    columns: columns.clone(),
                    rows: vec![bookie_gpui::model::row_at(0)].into(),
                    truncated: false,
                });
                let lease = spool.page_budget().retain(&result).unwrap();
                let page = bookie_app_services::interactive_session::RetainedCursorPage {
                    result,
                    lease,
                    messages: Default::default(),
                    has_next_page: false,
                };
                let source = Arc::new(bookie_gpui::streamed_source::StreamedSource::new(
                    sql.clone(),
                    columns,
                    spool.clone(),
                ));
                bookie_app_services::service_runtime::block_on(async {
                    let page = bookie_app_services::interactive_session::spool_retained_page(&spool, 0, page).await;
                    source.append(0, page).unwrap();
                    Ok::<_, String>(())
                })
                .unwrap();
                assert!(view.append_run(Some(source), false, true, cx));
                let run = view.runs(cx).slots.last().unwrap().run;
                view.finish_stream_run(Some(run.number), (sql, None, None), Duration::ZERO, Ok(terminal), cx);
                if cancelled {
                    assert!(view.status.starts_with("Canceled"));
                    assert!(view.status.contains("received"));
                } else {
                    assert_eq!(view.status, run.label());
                }
                let terminal_status = view.status.clone();
                let stream_index = view.runs(cx).active;
                assert!(view.append_run(None, false, true, cx));
                assert_ne!(view.runs(cx).active, stream_index);
                view.select_run(stream_index, cx);
                assert_eq!(view.status, terminal_status);
            }
        });
    }

    #[gpui::test]
    fn streamed_fetch_error_maps_rewritten_position_to_original_sql(cx: &mut gpui::TestAppContext) {
        let (view, cx, _orders) = crate::live_ui_tests::open_live(cx);
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            let original = "SELECT :id,\n       missing FROM people".to_string();
            let mapping = bookie_core::extract_named_parameters(&original, "postgres");
            let rewritten = mapping.sql.clone();
            let server_position = rewritten.chars().position(|character| character == 'm').unwrap() + 1;
            let source_byte = mapping.source_byte_for_position(&original, server_position).unwrap();
            let expected_position = original[..source_byte].chars().count() + 1;
            let submitted = (
                rewritten.clone(),
                Some((original.clone(), 0..original.len())),
                Some((original.clone(), mapping.clone())),
            );
            for has_partial_rows in [false, true] {
                let number = if has_partial_rows {
                    let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::default()
                        .create()
                        .unwrap();
                    let columns = bookie_gpui::core_bridge::column_infos();
                    let result = Arc::new(bookie_core::QueryResult {
                        columns: columns.clone(),
                        rows: vec![bookie_gpui::model::row_at(0)].into(),
                        truncated: false,
                    });
                    let lease = spool.page_budget().retain(&result).unwrap();
                    let source = Arc::new(bookie_gpui::streamed_source::StreamedSource::new(
                        rewritten.clone(),
                        columns,
                        spool.clone(),
                    ));
                    bookie_app_services::service_runtime::block_on(async {
                        let page = bookie_app_services::interactive_session::spool_retained_page(
                            &spool,
                            0,
                            RetainedCursorPage {
                                result,
                                lease,
                                messages: Default::default(),
                                has_next_page: true,
                            },
                        )
                        .await;
                        source.append(0, page).unwrap();
                        Ok::<_, String>(())
                    })
                    .unwrap();
                    assert!(view.append_run(Some(source), false, true, cx));
                    Some(view.runs(cx).slots.last().unwrap().run.number)
                } else {
                    None
                };
                let error = bookie_core::DriverError::Query {
                    message: "column \"missing\" does not exist".into(),
                    sqlstate: Some("42703".into()),
                    position: Some(server_position),
                    hint: None,
                };
                view.finish_stream_run(
                    number,
                    submitted.clone(),
                    Duration::ZERO,
                    Ok(CursorStreamTerminal::Failed(CursorStreamFailure::Page(
                        CursorPageError::Driver(error),
                    ))),
                    cx,
                );

                let slot = view.runs(cx).slots.last().unwrap();
                let (sql, position, message_id, source) = slot.error_location.as_ref().expect("error location");
                assert_eq!(sql, &original);
                assert_eq!(*position, expected_position);
                assert_eq!(slot.messages.entries().last().unwrap().id, *message_id);
                assert_eq!(
                    source
                        .as_ref()
                        .map(|(snapshot, range)| (snapshot.as_str(), range.clone())),
                    Some((original.as_str(), 0..original.len()))
                );
                assert_eq!(
                    slot.streamed().map(|stream| stream.total()),
                    has_partial_rows.then_some(1)
                );
                assert_eq!(view.panel.error_location.as_ref(), slot.error_location.as_ref());
                assert_eq!(
                    view.panel.diagnostic_message.as_deref(),
                    Some("Query failed (SQLSTATE 42703): column \"missing\" does not exist")
                );
            }
        });
    }
}
