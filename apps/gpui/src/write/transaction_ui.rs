use std::sync::Arc;
use std::time::Instant;

use bookie_app_services::interactive_session::{CommitSessionError, SharedSession};
use bookie_gpui::live::WriteSession;

use crate::surfaces::{ButtonKind, button};
use crate::*;

pub(crate) struct TransactionState {
    pub write: Arc<WriteSession>,
    pub shared: SharedSession,
    pub started: Instant,
    pub last_activity: Instant,
    pub statements: usize,
    pub finishing: bool,
    pub running: Option<RunningStatement>,
}

pub(crate) struct RunningStatement {
    pub started: Instant,
    pub cancel: CancellationToken,
    pub long_running_notice_sent: bool,
    activity: bool,
}

impl RunningStatement {
    pub(crate) fn start() -> Self {
        Self {
            started: Instant::now(),
            cancel: CancellationToken::new(),
            long_running_notice_sent: false,
            activity: false,
        }
    }
}

fn ended_status(failure: Option<&str>, cleanup: Option<String>) -> String {
    match (failure, cleanup) {
        (Some(message), None) => format!(
            "The statement failed and the transaction session ended: {message}; check the database before retrying"
        ),
        (Some(message), Some(cleanup)) => format!(
            "The statement failed and the transaction session ended: {message}; closing it also failed: {cleanup}; check the database before retrying"
        ),
        (None, None) => "The transaction ended".into(),
        (None, Some(cleanup)) => format!("The transaction ended; closing its session failed: {cleanup}"),
    }
}

impl GridView {
    pub(crate) fn transaction_open(&self) -> bool {
        self.transaction_starting || self.transaction.is_some()
    }

    pub(crate) fn begin_transaction(&mut self, cx: &mut Context<Self>) {
        if self.transaction_open() {
            return;
        }
        if self.save.busy {
            self.status = "Wait for the save to finish before starting a transaction".into();
            return;
        }
        if self.save.pending.is_some() || self.form_open() || self.modal_open(cx) {
            self.status = "Finish or cancel the open form or save review before starting a transaction".into();
            return;
        }
        let Some((connection_id, opened_with)) = self
            .live
            .as_ref()
            .and_then(|live| live.saved.as_ref().map(|(id, _)| (*id, live.stamp.clone())))
        else {
            self.status = "Transactions need a saved connection".into();
            return;
        };
        let approvals = self.approval.tx.clone();
        let host_key = Arc::new(bookie_app_services::ssh_prompt::ChannelSshPrompter::new(
            self.host_key.tx.clone(),
        ));
        self.status = "Starting a transaction…".into();
        self.transaction_starting = true;
        self.invalidate_background();
        self.transaction_open_work.invalidate();
        let cancel = CancellationToken::new();
        self.transaction_open_work.cancel = cancel.clone();
        cx.spawn(async move |this, cx| {
            let mut opened = Some(
                cx.background_executor()
                    .spawn(async move {
                        let write = Arc::new(WriteSession::open_saved_controlled(
                            connection_id,
                            approvals,
                            opened_with.as_deref(),
                            Some(host_key),
                            &cancel,
                        )?);
                        let shared = write.begin_transaction_controlled(&cancel)?;
                        Ok::<_, String>((write, shared))
                    })
                    .await,
            );
            let applied = this.update(cx, |this, cx| {
                this.transaction_starting = false;
                match opened.take() {
                    Some(Ok((write, shared))) => {
                        this.transaction = Some(TransactionState {
                            write,
                            shared,
                            started: Instant::now(),
                            last_activity: Instant::now(),
                            statements: 0,
                            finishing: false,
                            running: None,
                        });
                        this.refresh_while_transaction_open(cx);
                        this.status = "Transaction open: statements run in it until you commit or roll back".into();
                    }
                    Some(Err(message)) => this.report_failure("start a transaction", &message),
                    None => return,
                }
                cx.notify();
            });
            if applied.is_err()
                && let Some(Ok((write, shared))) = opened
            {
                cx.background_executor()
                    .spawn(async move { write.close_transaction(&shared) })
                    .await;
            }
        })
        .detach();
    }

    pub(crate) fn run_in_transaction(&mut self, sql: String, cx: &mut Context<Self>) {
        if self.transaction_starting {
            self.status = "Wait for the transaction to start".into();
            return;
        }
        let activity = self.is_activity_statement(&sql);
        let (Some(transaction), Some(live)) = (self.transaction.as_mut(), self.live.clone()) else {
            return;
        };
        if transaction.finishing {
            self.status = "Wait for the transaction to finish".into();
            return;
        }
        if transaction.running.is_some() {
            self.status = "Wait for the transaction statement to finish".into();
            return;
        }
        let statement = RunningStatement {
            activity,
            ..RunningStatement::start()
        };
        let cancel = statement.cancel.clone();
        transaction.running = Some(statement);
        let (write, shared) = (transaction.write.clone(), transaction.shared.clone());
        self.status = "Running in the transaction…".into();
        self.invalidate_background();
        let owner = shared.clone();
        let submitted = sql.clone();
        cx.spawn(async move |this, cx| {
            let (ran, ended, cleanup) = cx
                .background_executor()
                .spawn(async move {
                    let result = write.run_in_transaction(&shared, &sql, &cancel);
                    let before_dispatch = matches!(
                        &result,
                        Err(bookie_gpui::live::TransactionStatementError::BeforeDispatch(_))
                    );
                    let ran = result
                        .map_err(bookie_gpui::live::TransactionStatementError::message)
                        .and_then(|result| live.table_from_result(result, &sql, &cancel));
                    let ended = !before_dispatch && !write.transaction_is_open(&shared);
                    let cleanup = if ended { write.close_transaction(&shared) } else { None };
                    (ran, ended, cleanup)
                })
                .await;
            this.update(cx, |this, cx| {
                this.finish_transaction_statement(&owner, &submitted, ran, ended.then_some(cleanup), cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.tick_transaction_statement(cx);
    }

    fn finish_transaction_statement(
        &mut self,
        owner: &SharedSession,
        sql: &str,
        ran: Result<bookie_gpui::live::LiveTable, String>,
        ended: Option<Option<String>>,
        cx: &mut Context<Self>,
    ) {
        let Some(transaction) = self.transaction.as_mut().filter(|t| t.shared.ptr_eq(owner)) else {
            return;
        };
        let running = transaction.running.take();
        let activity = running.as_ref().is_some_and(|statement| statement.activity);
        let elapsed = running
            .as_ref()
            .map_or_else(std::time::Duration::default, |statement| statement.started.elapsed());
        let cancelled = running
            .as_ref()
            .is_some_and(|statement| statement.cancel.is_cancelled() && ran.is_err());
        let failure_retained = if cancelled {
            None
        } else if let Err(message) = &ran {
            Some(self.add_transaction_failed_run(sql, message.clone(), elapsed, cx))
        } else {
            None
        };
        if cancelled {
            self.add_cancelled_transaction_run(sql, elapsed, cx);
        }
        if let Some(cleanup) = ended {
            self.transaction = None;
            self.sync_idle_notice(cx);
            let failed = ran.is_err() || cleanup.is_some();
            self.status = ended_status(ran.as_ref().err().map(String::as_str), cleanup);
            if failed {
                self.push_notice(self.status.clone(), crate::notifications::NoticeKind::Error, cx);
            }
            return;
        }
        if ran.is_ok()
            && let Some(transaction) = self.transaction.as_mut()
        {
            transaction.statements += 1;
            transaction.last_activity = Instant::now();
        }
        match ran {
            Ok(table) => {
                if self.add_run_with_activity(Some(Arc::new(table)), activity, cx) {
                    self.status = "Ran in the transaction (not committed yet)".into();
                } else {
                    self.status = "Statement ran in the transaction (not committed yet), but its result could not be kept. Close unused result tabs.".into();
                    self.push_notice(self.status.clone(), crate::notifications::NoticeKind::Warning, cx);
                }
            }
            Err(message) if cancelled => {
                self.status = format!("The transaction statement was cancelled: {message}");
            }
            Err(message) => {
                if failure_retained != Some(false) {
                    self.status = format!("The statement failed inside the transaction: {message}");
                }
                self.push_notice(self.status.clone(), crate::notifications::NoticeKind::Error, cx);
            }
        }
    }

    fn add_cancelled_transaction_run(&mut self, sql: &str, elapsed: std::time::Duration, cx: &mut gpui::App) {
        if self.add_cancelled_run(sql, elapsed, cx) && self.grid_is_query {
            self.activate_run(self.runs(cx).slots.len() - 1, cx);
        }
    }

    pub(crate) fn tick_transaction_statement(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(1)).await;
                let running = this
                    .update(cx, |view, cx| {
                        let running = view.transaction_statement_running();
                        if let Some(seconds) = view.mark_long_transaction_statement()
                            && running
                        {
                            if view.status == "Running in the transaction…" {
                                view.status = format!(
                                    "Transaction statement is still running after {seconds} seconds"
                                );
                            }
                            view.push_notice(
                                format!(
                                    "A transaction statement passed {seconds} seconds without finishing. Use Stop to request cancellation while it is active."
                                ),
                                crate::notifications::NoticeKind::LongRunning,
                                cx,
                            );
                        }
                        if running && matches!(view.tabs.current(), Tab::Query) {
                            cx.notify();
                        }
                        running
                    })
                    .unwrap_or(false);
                if !running {
                    break;
                }
            }
        })
        .detach();
    }

    fn mark_long_transaction_statement(&mut self) -> Option<u64> {
        let deadline =
            std::time::Duration::from_secs(u64::from(crate::editor::query_execution::QUERY_READ_DEADLINE_SECS));
        let statement = self.transaction.as_mut()?.running.as_mut()?;
        if statement.long_running_notice_sent
            || statement.cancel.is_cancelled()
            || statement.started.elapsed() < deadline
        {
            return None;
        }
        statement.long_running_notice_sent = true;
        Some(statement.started.elapsed().as_secs())
    }

    pub(crate) fn transaction_statement_running(&self) -> bool {
        self.transaction
            .as_ref()
            .is_some_and(|transaction| transaction.running.is_some())
    }

    pub(crate) fn transaction_statement(&self) -> Option<&RunningStatement> {
        self.transaction.as_ref()?.running.as_ref()
    }

    pub(crate) fn stop_transaction_statement(&mut self) -> bool {
        let Some(cancel) = self.transaction_statement().map(|statement| statement.cancel.clone()) else {
            return false;
        };
        if !cancel.is_cancelled() {
            cancel.cancel();
            self.status = "Cancellation requested…".into();
        }
        true
    }

    pub(crate) fn end_transaction(&mut self, commit: bool, cx: &mut Context<Self>) {
        let Some(transaction) = self.transaction.as_mut() else {
            return;
        };
        if transaction.finishing || transaction.running.is_some() {
            self.status = "Wait for the transaction operation to finish".into();
            return;
        }
        transaction.finishing = true;
        let (write, shared) = (transaction.write.clone(), transaction.shared.clone());
        let live = self.live.clone();
        let refresh = transaction.statements > 0;
        self.status = if commit { "Committing…" } else { "Rolling back…" }.into();
        cx.spawn(async move |this, cx| {
            let (result, open, cleanup) = cx
                .background_executor()
                .spawn(async move {
                    let result = if commit {
                        write
                            .commit_transaction(&shared)
                            .map(|(outcome, close)| (Some(outcome), close))
                    } else {
                        write
                            .rollback_transaction(&shared)
                            .map(|()| (None, None))
                            .map_err(|error| CommitSessionError::Session(bookie_core::DriverError::Internal(error)))
                    };
                    let before_dispatch = commit && matches!(&result, Err(CommitSessionError::BeforeDispatch(_)));
                    let open = before_dispatch || write.transaction_is_open(&shared);
                    let keep = before_dispatch
                        || (commit
                            && open
                            && matches!(
                                &result,
                                Err(CommitSessionError::Session(bookie_core::DriverError::PolicyDenied(_)))
                            ));
                    let cleanup = if result.is_err() && !keep {
                        write.close_transaction(&shared)
                    } else {
                        None
                    };
                    (result, open, cleanup)
                })
                .await;
            this.update(cx, |this, cx| {
                match result {
                    Ok((outcome, close)) => {
                        this.transaction = None;
                        this.sync_idle_notice(cx);
                        if let Some(live) = live.as_ref().filter(|live| this.is_current_session(live))
                            && outcome.is_some()
                        {
                            if refresh && outcome == Some(bookie_core::SessionCommitOutcome::Committed) {
                                this.refresh_editor_catalog(live.clone(), cx);
                            } else {
                                live.forget_columns();
                            }
                        }
                        let message = match outcome {
                            Some(bookie_core::SessionCommitOutcome::Committed) => "Transaction committed",
                            Some(bookie_core::SessionCommitOutcome::RolledBack) => {
                                "Transaction rolled back by the server"
                            }
                            None => "Transaction rolled back",
                        };
                        if let Some(error) = close {
                            this.status = format!("{message}; closing the session failed: {error}");
                            this.push_notice(this.status.clone(), crate::notifications::NoticeKind::Error, cx);
                        } else if matches!(outcome, Some(bookie_core::SessionCommitOutcome::RolledBack)) {
                            this.status = message.into();
                            this.push_notice(this.status.clone(), crate::notifications::NoticeKind::Error, cx);
                        } else {
                            this.report_success(message.into());
                        }
                    }
                    Err(CommitSessionError::BeforeDispatch(error)) if commit => {
                        if let Some(transaction) = this.transaction.as_mut() {
                            transaction.finishing = false;
                        }
                        this.status = format!("Commit was not sent: {error}. Check the session before retrying");
                        this.push_notice(this.status.clone(), crate::notifications::NoticeKind::Error, cx);
                    }
                    Err(CommitSessionError::Session(bookie_core::DriverError::PolicyDenied(message)))
                        if commit && open =>
                    {
                        if let Some(transaction) = this.transaction.as_mut() {
                            transaction.finishing = false;
                        }
                        this.status = format!("Commit failed: {message}");
                        this.push_notice(this.status.clone(), crate::notifications::NoticeKind::Error, cx);
                    }
                    Err(CommitSessionError::Session(bookie_core::DriverError::TransactionRolledBackByServer {
                        reason,
                    })) => {
                        this.transaction = None;
                        this.sync_idle_notice(cx);
                        this.status = format!("Transaction rolled back by the server before Commit: {reason}");
                        this.push_notice(this.status.clone(), crate::notifications::NoticeKind::Error, cx);
                    }
                    Err(error) => {
                        this.transaction = None;
                        this.sync_idle_notice(cx);
                        this.status =
                            format!("Transaction outcome may be unknown: {error}; check the database before retrying");
                        if let Some(cleanup) = cleanup {
                            this.status
                                .push_str(&format!("; closing the session failed: {cleanup}"));
                        }
                        this.push_notice(
                            this.status.clone(),
                            crate::notifications::NoticeKind::UnknownOutcome,
                            cx,
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn refresh_while_transaction_open(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_secs(30)).await;
                let open = this
                    .update(cx, |this, cx| {
                        this.sync_idle_notice(cx);
                        cx.notify();
                        this.transaction.is_some()
                    })
                    .unwrap_or(false);
                if !open {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn sync_idle_notice(&mut self, cx: &mut Context<Self>) {
        use crate::notifications::NoticeKind;
        let present = self
            .notices
            .items
            .iter()
            .any(|notice| notice.kind == NoticeKind::IdleTransaction);
        match self.transaction_idle_warning() {
            Some(text) if !present => self.push_notice(text, NoticeKind::IdleTransaction, cx),
            None if present => self
                .notices
                .items
                .retain(|notice| notice.kind != NoticeKind::IdleTransaction),
            _ => {}
        }
    }

    pub(crate) fn transaction_idle_warning(&self) -> Option<String> {
        self.transaction.as_ref().and_then(|transaction| {
            bookie_app_services::transaction_idle::idle_warning(transaction.last_activity.elapsed())
        })
    }

    pub(crate) fn transaction_controls(&self, theme: Theme, compact: bool, cx: &mut Context<Self>) -> Div {
        let Some(transaction) = self.transaction.as_ref() else {
            if !self
                .live
                .as_ref()
                .is_some_and(|live| live.saved.is_some() && live.supports_interactive_transactions)
            {
                return div();
            }
            let label = if compact { "Begin" } else { "Begin transaction" };
            return div().child(
                button(ButtonKind::Ghost, "begin-transaction", label, theme)
                    .accessibility_label("Begin transaction")
                    .tooltip("Begin transaction")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.begin_transaction(cx);
                        cx.notify();
                    })),
            );
        };
        div()
            .flex()
            .min_w_0()
            .items_center()
            .gap_2()
            .child(self.transaction_badge(transaction, theme, compact))
            .when(compact, |bar| bar.child(transaction_actions_menu(theme, cx)))
            .when(!compact, |bar| {
                bar.child(
                    button(ButtonKind::Ghost, "commit-transaction", "Commit", theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.end_transaction(true, cx);
                            cx.notify();
                        },
                    )),
                )
                .child(
                    button(ButtonKind::Ghost, "rollback-transaction", "Roll back", theme).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.end_transaction(false, cx);
                            cx.notify();
                        },
                    )),
                )
            })
    }

    fn transaction_badge(&self, transaction: &TransactionState, theme: Theme, compact: bool) -> Stateful<Div> {
        let elapsed = transaction.started.elapsed().as_secs();
        let warning = self.transaction_idle_warning();
        let clock = format!("{}:{:02}", elapsed / 60, elapsed % 60);
        let idle = if warning.is_some() { " · idle" } else { "" };
        let runs = bookie_gpui::messages::plural(transaction.statements, "run", "runs");
        let detail = format!(
            "Transaction · {clock} · {runs}{}",
            warning
                .as_ref()
                .map_or_else(String::new, |warning| format!(" · {warning}")),
        );
        let label = if compact {
            format!("Tx · {clock}{idle}")
        } else {
            format!("Transaction · {clock} · {runs}{idle}")
        };
        let color = if warning.is_some() {
            theme.destructive
        } else {
            theme.warning
        };
        crate::surfaces::badge(label, color)
            .id("transaction-badge")
            .debug_selector(|| "transaction-badge".into())
            .flex_shrink(1.0)
            .tooltip(crate::surfaces::tip(detail))
    }
}

fn transaction_actions_menu(theme: Theme, cx: &mut Context<GridView>) -> impl IntoElement {
    use gpui_kit::component::menu::DropdownMenu as _;
    let owner = cx.entity().downgrade();
    crate::surfaces::select_button(
        "transaction-actions",
        None,
        "Commit or roll back the transaction",
        crate::surfaces::Bar::Small,
        theme,
    )
    .dropdown_menu(move |menu, _, _| {
        let commit_owner = owner.clone();
        let rollback_owner = owner.clone();
        menu.item(
            crate::menus::item("Commit", None, None, false).on_click(move |_, _, cx| {
                let _ = commit_owner.update(cx, |view, cx| {
                    view.end_transaction(true, cx);
                    cx.notify();
                });
            }),
        )
        .item(
            crate::menus::destructive_item("Roll back", None, None).on_click(move |_, _, cx| {
                let _ = rollback_owner.update(cx, |view, cx| {
                    view.end_transaction(false, cx);
                    cx.notify();
                });
            }),
        )
    })
}

#[cfg(test)]
mod ended_notice_tests {
    use super::*;
    use crate::save_ui_tests::{saving_view, write_session};
    use crate::ui_tests::test_kit::orders;

    #[gpui::test]
    fn a_failed_statement_that_ends_its_session_reports_an_unknown_outcome(cx: &mut gpui::TestAppContext) {
        let path = orders();
        let (view, cx) = saving_view(cx, &path);
        let write = write_session(&path, false);
        let shared = SharedSession::new(None);
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.transaction = Some(TransactionState {
                    write,
                    shared: shared.clone(),
                    started: Instant::now(),
                    last_activity: Instant::now(),
                    statements: 0,
                    finishing: false,
                    running: None,
                });
                view.finish_transaction_statement(&shared, "SELECT 1", Err("connection lost".into()), Some(None), cx);
                assert!(view.transaction.is_none());
                assert!(view.status.contains("check the database"), "{}", view.status);
                assert!(!view.status.contains("was rolled back"), "{}", view.status);
                assert!(
                    view.notices
                        .items
                        .iter()
                        .any(|notice| notice.kind == crate::notifications::NoticeKind::Error)
                );
            })
        });
    }
}
