use std::sync::Arc;

use bookie_core::{DriverError, MAX_QUERY_RESULT_BYTES, OperationControl, QueryResult, ServerMessages};
use bookie_policy::AuditReceipt;
use bookie_results::stream_page_budget::{StreamPageBudget, StreamPageLease};
use bookie_results::stream_result_spool::{StreamResultSpool, StreamResultSpoolError};

use super::StatementCursor;

pub struct RetainedCursorPage {
    pub result: Arc<QueryResult>,
    pub messages: ServerMessages,
    pub has_next_page: bool,
    pub lease: StreamPageLease,
}

pub struct SpooledCursorPage {
    pub page: RetainedCursorPage,
    pub spool_result: Result<(), StreamResultSpoolError>,
}

#[derive(Debug)]
pub enum CursorStreamFailure {
    Page(CursorPageError),
    Spool,
    Truncated,
    Finish(DriverError),
}

#[derive(Debug)]
pub enum CursorStreamTerminal {
    Complete,
    Cancelled,
    TimedOut,
    Failed(CursorStreamFailure),
}

pub struct CursorStreamResult {
    pub terminal: CursorStreamTerminal,
    pub audit_receipts: Vec<AuditReceipt>,
    pub cleanup_error: Option<DriverError>,
}

pub async fn wait_for_stream_ack(
    control: &OperationControl,
    acknowledgement: impl std::future::Future<Output = bool>,
) -> Result<bool, DriverError> {
    wait_for_stream_control(control, acknowledgement).await
}

pub(super) async fn wait_for_stream_control<T>(
    control: &OperationControl,
    operation: impl std::future::Future<Output = T>,
) -> Result<T, DriverError> {
    tokio::select! {
        biased;
        _ = control.cancellation_token().cancelled() => Err(DriverError::Cancelled),
        _ = async {
            match control.deadline() {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending().await,
            }
        } => Err(DriverError::TimedOut),
        result = operation => Ok(result),
    }
}

pub async fn spool_retained_page(spool: &StreamResultSpool, index: u64, page: RetainedCursorPage) -> SpooledCursorPage {
    let spool_result = spool
        .append_page_retained(index, page.result.clone(), page.lease.clone())
        .await;
    SpooledCursorPage { page, spool_result }
}

#[derive(Debug, thiserror::Error)]
pub enum CursorPageError {
    #[error("the result memory budget is full")]
    BudgetFull,
    #[error("the result page exceeds the available memory budget")]
    PageTooLarge,
    #[error(transparent)]
    Driver(#[from] DriverError),
    #[error(transparent)]
    BeforeDispatch(DriverError),
}

impl StatementCursor {
    pub async fn fetch_spooled_page(
        &self,
        spool: &StreamResultSpool,
        index: u64,
        control: &OperationControl,
    ) -> (Result<SpooledCursorPage, CursorPageError>, Vec<AuditReceipt>) {
        let (page, receipts) = self.fetch_retained_page(&spool.page_budget(), control).await;
        let page = match page {
            Ok(page) => Ok(spool_retained_page(spool, index, page).await),
            Err(error) => Err(error),
        };
        (page, receipts)
    }

    pub async fn fetch_retained_page(
        &self,
        budget: &StreamPageBudget,
        control: &OperationControl,
    ) -> (Result<RetainedCursorPage, CursorPageError>, Vec<AuditReceipt>) {
        if let Err(error) = bookie_core::check_pre_dispatch(control) {
            return (Err(CursorPageError::BeforeDispatch(error)), Vec::new());
        }
        let Some(mut lease) = budget.reserve(MAX_QUERY_RESULT_BYTES) else {
            return (Err(CursorPageError::BudgetFull), Vec::new());
        };
        let (fetched, dispatched) = self.fetch_page_with_dispatch(control).await;
        let page = fetched
            .result
            .map_err(|error| {
                if dispatched {
                    CursorPageError::Driver(error)
                } else {
                    CursorPageError::BeforeDispatch(error)
                }
            })
            .and_then(|page| {
                let result = Arc::new(page.result);
                if !lease.resize_page(&result) {
                    return Err(CursorPageError::PageTooLarge);
                }
                Ok(RetainedCursorPage {
                    result,
                    messages: page.messages,
                    has_next_page: page.has_next_page,
                    lease,
                })
            });
        (page, fetched.audit_receipts)
    }
}

pub async fn stream_cursor_pages<F, Fut>(
    cursor: StatementCursor,
    spool: &StreamResultSpool,
    control: &OperationControl,
    on_page: F,
) -> CursorStreamResult
where
    F: FnMut(u64, SpooledCursorPage) -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    stream_cursor_pages_with(cursor, spool, control, on_page, |index, page| {
        spool_retained_page(spool, index, page)
    })
    .await
}

async fn stream_cursor_pages_with<F, Fut, S, SpoolFuture>(
    cursor: StatementCursor,
    spool: &StreamResultSpool,
    control: &OperationControl,
    mut on_page: F,
    mut store: S,
) -> CursorStreamResult
where
    F: FnMut(u64, SpooledCursorPage) -> Fut,
    Fut: std::future::Future<Output = bool>,
    S: FnMut(u64, RetainedCursorPage) -> SpoolFuture,
    SpoolFuture: std::future::Future<Output = SpooledCursorPage>,
{
    let mut audit_receipts = Vec::new();
    let mut index = 0_u64;
    let mut close_cursor = true;
    let terminal = loop {
        let (page, receipts) = cursor.fetch_retained_page(&spool.page_budget(), control).await;
        merge_receipts(&mut audit_receipts, receipts);
        let page = match page {
            Ok(page) => page,
            Err(CursorPageError::BeforeDispatch(DriverError::Cancelled)) => break CursorStreamTerminal::Cancelled,
            Err(CursorPageError::BeforeDispatch(DriverError::TimedOut)) => break CursorStreamTerminal::TimedOut,
            Err(CursorPageError::Driver(DriverError::Cancelled)) => {
                close_cursor = false;
                break CursorStreamTerminal::Cancelled;
            }
            Err(CursorPageError::Driver(DriverError::TimedOut)) => {
                close_cursor = false;
                break CursorStreamTerminal::TimedOut;
            }
            Err(error) => {
                close_cursor = !matches!(error, CursorPageError::Driver(_));
                break CursorStreamTerminal::Failed(CursorStreamFailure::Page(error));
            }
        };
        let page = match wait_for_stream_control(control, store(index, page)).await {
            Ok(page) => page,
            Err(DriverError::Cancelled) => break CursorStreamTerminal::Cancelled,
            Err(DriverError::TimedOut) => break CursorStreamTerminal::TimedOut,
            Err(error) => {
                break CursorStreamTerminal::Failed(CursorStreamFailure::Page(CursorPageError::Driver(error)));
            }
        };
        let spooled = page.spool_result.is_ok();
        let truncated = page.page.result.truncated;
        let has_next_page = page.page.has_next_page;
        match wait_for_stream_ack(control, on_page(index, page)).await {
            Ok(true) => {}
            Ok(false) | Err(DriverError::Cancelled) => break CursorStreamTerminal::Cancelled,
            Err(DriverError::TimedOut) => break CursorStreamTerminal::TimedOut,
            Err(error) => {
                break CursorStreamTerminal::Failed(CursorStreamFailure::Page(CursorPageError::Driver(error)));
            }
        }
        if !spooled {
            break CursorStreamTerminal::Failed(CursorStreamFailure::Spool);
        }
        if truncated {
            break CursorStreamTerminal::Failed(CursorStreamFailure::Truncated);
        }
        if !has_next_page {
            break CursorStreamTerminal::Complete;
        }
        index = index.saturating_add(1);
    };
    finish_cursor_stream(cursor, close_cursor, terminal, audit_receipts).await
}

async fn finish_cursor_stream(
    cursor: StatementCursor,
    close_cursor: bool,
    terminal: CursorStreamTerminal,
    mut audit_receipts: Vec<AuditReceipt>,
) -> CursorStreamResult {
    let finished = cursor.finish_with_audit(close_cursor).await;
    merge_receipts(&mut audit_receipts, finished.audit_receipts);
    let cleanup_error = finished.result.err();
    let (terminal, cleanup_error) = match (terminal, cleanup_error) {
        (CursorStreamTerminal::Complete, Some(error)) => {
            (CursorStreamTerminal::Failed(CursorStreamFailure::Finish(error)), None)
        }
        (terminal, cleanup_error) => (terminal, cleanup_error),
    };
    CursorStreamResult {
        terminal,
        audit_receipts,
        cleanup_error,
    }
}

fn merge_receipts(target: &mut Vec<AuditReceipt>, incoming: Vec<AuditReceipt>) {
    for receipt in incoming {
        if !target.contains(&receipt) {
            target.push(receipt);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interactive_session::StatementTarget;

    struct StalledSessionOpen(Arc<std::sync::atomic::AtomicUsize>);

    #[async_trait::async_trait]
    impl bookie_core::Connection for StalledSessionOpen {
        async fn list_tables(&self) -> Result<Vec<bookie_core::TableInfo>, DriverError> {
            Err(DriverError::Internal("unexpected connection call".into()))
        }
        async fn fetch_columns(&self, _: Option<&str>, _: &str) -> Result<Vec<bookie_core::ColumnInfo>, DriverError> {
            Err(DriverError::Internal("unexpected connection call".into()))
        }
        async fn fetch_rows(&self, _: Option<&str>, _: &str, _: u64, _: u64) -> Result<QueryResult, DriverError> {
            Err(DriverError::Internal("unexpected connection call".into()))
        }
        async fn query(&self, _: &str) -> Result<QueryResult, DriverError> {
            Err(DriverError::Internal("unexpected connection call".into()))
        }
        async fn execute(&self, _: &str) -> Result<bookie_core::ExecResult, DriverError> {
            Err(DriverError::Internal("unexpected connection call".into()))
        }
        async fn execute_params(
            &self,
            _: &str,
            _: &[bookie_core::Value],
        ) -> Result<bookie_core::ExecResult, DriverError> {
            Err(DriverError::Internal("unexpected connection call".into()))
        }
        async fn execute_in_transaction(
            &self,
            _: &[(String, Vec<bookie_core::Value>)],
        ) -> Result<Vec<u64>, DriverError> {
            Err(DriverError::Internal("unexpected connection call".into()))
        }
        async fn ping(&self) -> Result<(), DriverError> {
            Err(DriverError::Internal("unexpected connection call".into()))
        }
        async fn close(self: Box<Self>) -> Result<(), DriverError> {
            Ok(())
        }
        async fn open_session(&self) -> Result<Box<dyn bookie_core::Session>, DriverError> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::future::pending().await
        }
    }

    #[tokio::test]
    async fn cursor_session_open_obeys_cancellation_and_deadline() {
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let target = StatementTarget::Pool(Arc::new(StalledSessionOpen(calls.clone())));
        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        let control = OperationControl::new(token, None);
        assert!(matches!(
            target
                .open_query_cursor_with_audit("SELECT 1", &[], &control)
                .await
                .result,
            Err(DriverError::Cancelled)
        ));
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 0);

        let token = tokio_util::sync::CancellationToken::new();
        let cancelled_target = target.clone();
        let cancelled_token = token.clone();
        let cancelled = tokio::spawn(async move {
            let control = OperationControl::new(cancelled_token, None);
            cancelled_target
                .open_query_cursor_with_audit("SELECT 1", &[], &control)
                .await
                .result
        });
        tokio::task::yield_now().await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        token.cancel();
        assert!(matches!(cancelled.await.unwrap(), Err(DriverError::Cancelled)));

        tokio::time::pause();
        let task = tokio::spawn(async move {
            let control = OperationControl::with_timeout(std::time::Duration::from_secs(3));
            target
                .open_query_cursor_with_audit("SELECT 1", &[], &control)
                .await
                .result
        });
        tokio::task::yield_now().await;
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        tokio::time::advance(std::time::Duration::from_secs(3)).await;
        assert!(matches!(task.await.unwrap(), Err(DriverError::TimedOut)));
    }

    #[tokio::test]
    async fn stream_ack_preserves_acceptance_and_honours_preexisting_cancellation() {
        let token = tokio_util::sync::CancellationToken::new();
        let control = OperationControl::new(token.clone(), None);
        assert!(wait_for_stream_ack(&control, async { true }).await.unwrap());
        assert!(!wait_for_stream_ack(&control, async { false }).await.unwrap());
        token.cancel();
        assert!(matches!(
            wait_for_stream_ack(&control, async { true }).await,
            Err(DriverError::Cancelled)
        ));
    }

    #[tokio::test]
    async fn pending_spool_wait_honours_cancellation_and_deadline() {
        let token = tokio_util::sync::CancellationToken::new();
        let control = OperationControl::new(token.clone(), None);
        let cancellation = async {
            token.cancel();
            std::future::pending::<SpooledCursorPage>().await
        };
        let cancelled = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            wait_for_stream_control(&control, cancellation),
        )
        .await
        .unwrap();
        assert!(matches!(cancelled, Err(DriverError::Cancelled)));
        let control = OperationControl::with_timeout(std::time::Duration::ZERO);
        assert!(matches!(
            wait_for_stream_control(&control, std::future::pending::<SpooledCursorPage>()).await,
            Err(DriverError::TimedOut)
        ));
    }

    struct CursorSession {
        events: Arc<std::sync::Mutex<Vec<&'static str>>>,
        reject_cursor: bool,
        reject_rollback: bool,
        begin_sync: Option<(tokio::sync::oneshot::Sender<()>, tokio::sync::oneshot::Receiver<()>)>,
        close_count: Option<Arc<std::sync::atomic::AtomicUsize>>,
    }

    #[async_trait::async_trait]
    impl bookie_core::Session for CursorSession {
        async fn query_params_controlled(
            &mut self,
            sql: &str,
            _params: &[bookie_core::Value],
            _control: &OperationControl,
        ) -> Result<QueryResult, DriverError> {
            self.events
                .lock()
                .unwrap()
                .push(if sql == "ROLLBACK" { "rollback" } else { "begin" });
            if sql != "ROLLBACK"
                && let Some((started, resume)) = self.begin_sync.take()
            {
                let _ = started.send(());
                let _ = resume.await;
            }
            if sql == "ROLLBACK" && self.reject_rollback {
                return Err(DriverError::Internal("rollback failed".into()));
            }
            Ok(QueryResult {
                columns: vec![],
                rows: Default::default(),
                truncated: false,
            })
        }

        async fn commit_controlled(
            &mut self,
            _control: &OperationControl,
        ) -> Result<bookie_core::SessionCommitOutcome, DriverError> {
            self.events.lock().unwrap().push("commit");
            Ok(bookie_core::SessionCommitOutcome::Committed)
        }

        async fn open_query_cursor_controlled(
            &mut self,
            _sql: &str,
            _params: &[bookie_core::Value],
            _control: &OperationControl,
        ) -> Result<bookie_core::QueryCursorId, DriverError> {
            self.events.lock().unwrap().push("open");
            if self.reject_cursor {
                return Err(DriverError::Unsupported("cursor unavailable".into()));
            }
            Ok(bookie_core::QueryCursorId::new())
        }

        async fn fetch_query_cursor_page_controlled(
            &mut self,
            _cursor: bookie_core::QueryCursorId,
            _control: &OperationControl,
        ) -> Result<bookie_core::QueryCursorPage, DriverError> {
            self.events.lock().unwrap().push("fetch");
            Ok(bookie_core::QueryCursorPage {
                result: QueryResult {
                    columns: vec![],
                    rows: Default::default(),
                    truncated: false,
                },
                has_next_page: false,
                messages: Default::default(),
            })
        }

        async fn close_query_cursor_controlled(
            &mut self,
            _cursor: bookie_core::QueryCursorId,
            _control: &OperationControl,
        ) -> Result<(), DriverError> {
            self.events.lock().unwrap().push("close");
            Ok(())
        }

        fn is_usable(&self) -> bool {
            true
        }
        fn transaction_open(&self) -> bool {
            self.events.lock().unwrap().contains(&"external_begin")
        }
        async fn close(self: Box<Self>) -> Result<(), DriverError> {
            if let Some(count) = &self.close_count {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn cursor_setup_does_not_replace_a_transaction_opened_after_the_initial_check() {
        let events = Arc::new(std::sync::Mutex::new(vec!["external_begin"]));
        let shared = crate::interactive_session::SharedSession::new(Some(super::super::SessionHandle::plain(
            Box::new(CursorSession {
                events: events.clone(),
                reject_cursor: false,
                reject_rollback: false,
                begin_sync: None,
                close_count: None,
            }),
        )));
        let target = StatementTarget::Session {
            id: uuid::Uuid::new_v4(),
            shared: shared.clone(),
        };
        let result = super::super::open_query_cursor_on_target(
            target,
            false,
            "SELECT 1",
            &[],
            &OperationControl::with_timeout(std::time::Duration::from_secs(1)),
        )
        .await;
        assert!(matches!(result.result, Ok(None)));
        assert_eq!(*events.lock().unwrap(), ["external_begin"]);
        assert!(shared.lock().await.is_some());
    }

    #[tokio::test]
    async fn another_statement_cannot_run_during_a_borrowed_cursor() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let shared = crate::interactive_session::SharedSession::new(Some(super::super::SessionHandle::plain(
            Box::new(CursorSession {
                events: events.clone(),
                reject_cursor: false,
                reject_rollback: false,
                begin_sync: None,
                close_count: None,
            }),
        )));
        let target = StatementTarget::Session {
            id: uuid::Uuid::new_v4(),
            shared,
        };
        let control = OperationControl::with_timeout(std::time::Duration::from_secs(1));
        let cursor = target
            .open_query_cursor_with_audit("SELECT 1", &[], &control)
            .await
            .result
            .unwrap()
            .unwrap();
        let competing = OperationControl::with_timeout(std::time::Duration::from_millis(20));
        assert!(target.query_with_audit("BEGIN", &[], &competing).await.result.is_err());
        assert_eq!(*events.lock().unwrap(), ["begin", "open"]);
        cursor.finish(true).await.unwrap();
    }

    #[tokio::test]
    async fn dropping_a_borrowed_cursor_retires_its_session() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let shared = crate::interactive_session::SharedSession::new(Some(super::super::SessionHandle::plain(
            Box::new(CursorSession {
                events,
                reject_cursor: false,
                reject_rollback: false,
                begin_sync: None,
                close_count: None,
            }),
        )));
        let target = StatementTarget::Session {
            id: uuid::Uuid::new_v4(),
            shared: shared.clone(),
        };
        let cursor = target
            .open_query_cursor_with_audit(
                "SELECT 1",
                &[],
                &OperationControl::with_timeout(std::time::Duration::from_secs(1)),
            )
            .await
            .result
            .unwrap()
            .unwrap();
        drop(cursor);
        let result = target
            .query_with_audit(
                "SELECT 2",
                &[],
                &OperationControl::with_timeout(std::time::Duration::from_millis(100)),
            )
            .await;
        assert!(
            result.result.is_err(),
            "an abandoned cursor must not leave the session usable"
        );
    }

    #[tokio::test]
    async fn dropping_a_cursor_outside_the_runtime_does_not_panic_or_reuse_the_session() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let shared = crate::interactive_session::SharedSession::new(Some(super::super::SessionHandle::plain(
            Box::new(CursorSession {
                events,
                reject_cursor: false,
                reject_rollback: false,
                begin_sync: None,
                close_count: None,
            }),
        )));
        let target = StatementTarget::Session {
            id: uuid::Uuid::new_v4(),
            shared,
        };
        let cursor = target
            .open_query_cursor_with_audit(
                "SELECT 1",
                &[],
                &OperationControl::with_timeout(std::time::Duration::from_secs(1)),
            )
            .await
            .result
            .unwrap()
            .unwrap();
        std::thread::spawn(move || drop(cursor)).join().unwrap();
        let outcome = target
            .query_with_audit(
                "SELECT 2",
                &[],
                &OperationControl::with_timeout(std::time::Duration::from_secs(1)),
            )
            .await;
        assert!(outcome.result.is_err());
    }

    #[tokio::test]
    async fn unsupported_cursor_falls_back_only_after_successful_rollback() {
        for reject_rollback in [false, true] {
            let events = Arc::new(std::sync::Mutex::new(Vec::new()));
            let session = CursorSession {
                events: events.clone(),
                reject_cursor: true,
                reject_rollback,
                begin_sync: None,
                close_count: None,
            };
            let shared = crate::interactive_session::SharedSession::new(Some(super::super::SessionHandle::plain(
                Box::new(session),
            )));
            let target = StatementTarget::Session {
                id: uuid::Uuid::new_v4(),
                shared: shared.clone(),
            };
            let control = OperationControl::with_timeout(std::time::Duration::from_secs(2));
            let outcome = target.open_query_cursor_with_audit("SELECT 1", &[], &control).await;
            if reject_rollback {
                assert!(
                    matches!(
                        &outcome.result,
                        Err(DriverError::TransactionRollbackFailed { source, rollback_error, .. })
                            if matches!(**source, DriverError::Unsupported(_))
                                && matches!(**rollback_error, DriverError::Internal(_))
                    ),
                    "the setup error and the rollback failure are both kept"
                );
            } else {
                assert!(matches!(outcome.result, Ok(None)));
            }
            assert_eq!(*events.lock().unwrap(), ["begin", "open", "rollback"]);
            assert_eq!(shared.lock().await.is_none(), reject_rollback);
        }
    }

    #[tokio::test]
    async fn cursor_setup_does_not_let_another_operation_enter_its_snapshot() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (started, ready) = tokio::sync::oneshot::channel();
        let (resume, resumed) = tokio::sync::oneshot::channel();
        let shared = crate::interactive_session::SharedSession::new(Some(super::super::SessionHandle::plain(
            Box::new(CursorSession {
                events: events.clone(),
                reject_cursor: false,
                reject_rollback: false,
                begin_sync: Some((started, resumed)),
                close_count: None,
            }),
        )));
        let target = StatementTarget::Session {
            id: uuid::Uuid::new_v4(),
            shared: shared.clone(),
        };
        let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
        let opening = tokio::spawn(async move { target.open_query_cursor_with_audit("SELECT 1", &[], &control).await });
        tokio::time::timeout(std::time::Duration::from_secs(2), ready)
            .await
            .unwrap()
            .unwrap();
        let other_events = events.clone();
        let other = tokio::spawn(async move {
            let _session = shared.lock().await;
            other_events.lock().unwrap().push("other");
        });
        tokio::task::yield_now().await;
        resume.send(()).unwrap();
        let opened = tokio::time::timeout(std::time::Duration::from_secs(2), opening)
            .await
            .unwrap()
            .unwrap();
        let cursor = opened.result.unwrap().unwrap();
        assert_eq!(*events.lock().unwrap(), ["begin", "open"]);
        cursor.finish(true).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), other)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*events.lock().unwrap(), ["begin", "open", "close", "rollback", "other"]);
    }

    #[tokio::test]
    async fn waiting_for_a_busy_session_stops_before_dispatch() {
        let shared = crate::interactive_session::SharedSession::new(None);
        let guard = shared.lock().await;
        let target = StatementTarget::Session {
            id: uuid::Uuid::new_v4(),
            shared: shared.clone(),
        };
        let control = OperationControl::new(
            tokio_util::sync::CancellationToken::new(),
            Some(tokio::time::Instant::now()),
        );
        let outcome = target.query_with_audit("SELECT 1", &[], &control).await;
        assert!(matches!(outcome.result, Err(DriverError::TimedOut)));
        assert!(outcome.audit_receipts.is_empty());
        let cursor = StatementCursor {
            target: target.clone(),
            id: bookie_core::QueryCursorId::new(),
            owned_session: false,
            reserved: false,
            runtime: None,
        };
        assert!(matches!(
            cursor.fetch_page_with_audit(&control).await.result,
            Err(DriverError::TimedOut)
        ));
        let cancelled = tokio_util::sync::CancellationToken::new();
        cancelled.cancel();
        let control = OperationControl::new(cancelled, None);
        assert!(matches!(
            target.lexical_settings(&control).await,
            Err(DriverError::Cancelled)
        ));
        drop(guard);
    }

    #[tokio::test]
    async fn cursor_setup_honors_cancellation_while_the_session_is_busy() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let shared = crate::interactive_session::SharedSession::new(Some(super::super::SessionHandle::plain(
            Box::new(CursorSession {
                events: events.clone(),
                reject_cursor: false,
                reject_rollback: false,
                begin_sync: None,
                close_count: None,
            }),
        )));
        let guard = shared.lock().await;
        let target = StatementTarget::Session {
            id: uuid::Uuid::new_v4(),
            shared: shared.clone(),
        };
        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        let control = OperationControl::new(token, None);
        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            target.open_query_cursor_with_audit("SELECT 1", &[], &control),
        )
        .await
        .expect("cursor setup must not wait for a busy session after cancellation");
        assert!(matches!(outcome.result, Err(DriverError::Cancelled)));
        assert!(outcome.audit_receipts.is_empty());
        assert!(events.lock().unwrap().is_empty());
        drop(guard);
    }

    #[tokio::test]
    async fn cursor_begin_cancelled_before_dispatch_does_not_rollback_the_borrowed_session() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let shared = crate::interactive_session::SharedSession::new(Some(super::super::SessionHandle::plain(
            Box::new(CursorSession {
                events: events.clone(),
                reject_cursor: false,
                reject_rollback: false,
                begin_sync: None,
                close_count: None,
            }),
        )));
        let guard = shared.lock().await;
        let target = StatementTarget::Session {
            id: uuid::Uuid::new_v4(),
            shared: shared.clone(),
        };
        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        let control = OperationControl::new(token, None);
        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            super::super::open_query_cursor_on_target(target, false, "SELECT 1", &[], &control),
        )
        .await
        .unwrap();
        assert!(matches!(outcome.result, Err(DriverError::Cancelled)));
        assert!(events.lock().unwrap().is_empty());
        drop(guard);
        assert!(shared.lock().await.is_some());
    }

    #[tokio::test]
    async fn cancelling_a_waiting_query_does_not_dispatch_or_wait_for_the_lock() {
        let shared = crate::interactive_session::SharedSession::new(None);
        let guard = shared.lock().await;
        let target = StatementTarget::Session {
            id: uuid::Uuid::new_v4(),
            shared: shared.clone(),
        };
        let token = tokio_util::sync::CancellationToken::new();
        let control = OperationControl::new(token.clone(), None);
        let (started, ready) = tokio::sync::oneshot::channel();
        let waiting = tokio::spawn(async move {
            let _ = started.send(());
            target.query_with_audit("SELECT 1", &[], &control).await
        });
        ready.await.unwrap();
        token.cancel();
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), waiting)
            .await
            .expect("cancellation must not wait for the session lock")
            .unwrap();
        assert!(matches!(outcome.result, Err(DriverError::Cancelled)));
        assert!(outcome.audit_receipts.is_empty());
        drop(guard);
    }

    #[tokio::test]
    async fn a_commit_timeout_before_dispatch_keeps_the_session_for_retry() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let shared = crate::interactive_session::SharedSession::new(Some(super::super::SessionHandle::plain(
            Box::new(CursorSession {
                events: events.clone(),
                reject_cursor: false,
                reject_rollback: false,
                begin_sync: None,
                close_count: None,
            }),
        )));
        let guard = shared.lock().await;
        let control = OperationControl::new(
            tokio_util::sync::CancellationToken::new(),
            Some(tokio::time::Instant::now()),
        );
        assert!(matches!(
            super::super::commit_session_controlled(&shared, &control).await,
            Err(super::super::CommitSessionError::BeforeDispatch(DriverError::TimedOut))
        ));
        assert!(events.lock().unwrap().is_empty());
        drop(guard);
        assert_eq!(
            super::super::commit_session(&shared).await.unwrap(),
            bookie_core::SessionCommitOutcome::Committed
        );
        assert_eq!(*events.lock().unwrap(), ["commit"]);
    }

    #[tokio::test]
    async fn a_busy_session_timeout_never_dispatches_and_the_next_query_can_run() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let shared = crate::interactive_session::SharedSession::new(Some(super::super::SessionHandle::plain(
            Box::new(CursorSession {
                events: events.clone(),
                reject_cursor: false,
                reject_rollback: false,
                begin_sync: None,
                close_count: None,
            }),
        )));
        let guard = shared.lock().await;
        let target = StatementTarget::Session {
            id: uuid::Uuid::new_v4(),
            shared: shared.clone(),
        };
        let control = OperationControl::with_timeout(std::time::Duration::from_millis(20));
        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            target.query_with_audit("SELECT 1", &[], &control),
        )
        .await
        .expect("a busy session must honor the deadline");
        assert!(matches!(outcome.result, Err(DriverError::TimedOut)));
        assert!(outcome.audit_receipts.is_empty());
        assert!(events.lock().unwrap().is_empty());
        drop(guard);
        let retry = OperationControl::with_timeout(std::time::Duration::from_secs(2));
        assert!(target.query_with_audit("SELECT 1", &[], &retry).await.result.is_ok());
        assert_eq!(*events.lock().unwrap(), ["begin"]);
    }

    #[tokio::test]
    async fn spooled_cursor_closes_and_rolls_back_the_snapshot() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let target = StatementTarget::Session {
            id: uuid::Uuid::new_v4(),
            shared: crate::interactive_session::SharedSession::new(Some(super::super::SessionHandle::plain(Box::new(
                CursorSession {
                    events: events.clone(),
                    reject_cursor: false,
                    reject_rollback: false,
                    begin_sync: None,
                    close_count: None,
                },
            )))),
        };
        let control = OperationControl::with_timeout(std::time::Duration::from_secs(2));
        let cursor = target
            .open_query_cursor_with_audit("SELECT 1", &[], &control)
            .await
            .result
            .unwrap()
            .unwrap();
        let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::default()
            .create()
            .unwrap();
        let (page, _) = cursor.fetch_spooled_page(&spool, 0, &control).await;
        assert!(page.unwrap().spool_result.is_ok());
        cursor.finish_with_audit(true).await.result.unwrap();
        assert_eq!(*events.lock().unwrap(), ["begin", "open", "fetch", "close", "rollback"]);
    }

    #[tokio::test]
    async fn failed_cursor_rollback_retires_a_borrowed_session() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let shared = crate::interactive_session::SharedSession::new(Some(super::super::SessionHandle::plain(
            Box::new(CursorSession {
                events: events.clone(),
                reject_cursor: false,
                reject_rollback: true,
                begin_sync: None,
                close_count: None,
            }),
        )));
        let cursor = StatementCursor {
            target: StatementTarget::Session {
                id: uuid::Uuid::new_v4(),
                shared: shared.clone(),
            },
            id: bookie_core::QueryCursorId::new(),
            owned_session: false,
            reserved: false,
            runtime: None,
        };
        assert!(matches!(cursor.finish(true).await, Err(DriverError::Internal(_))));
        assert_eq!(*events.lock().unwrap(), ["close", "rollback"]);
        assert!(shared.lock().await.is_none());
    }

    #[tokio::test]
    async fn cursor_cleanup_timeout_retires_the_busy_session_before_it_unlocks() {
        let close_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let shared = crate::interactive_session::SharedSession::new(Some(super::super::SessionHandle::plain(
            Box::new(CursorSession {
                events: Arc::new(std::sync::Mutex::new(Vec::new())),
                reject_cursor: false,
                reject_rollback: false,
                begin_sync: None,
                close_count: Some(close_count.clone()),
            }),
        )));
        let guard = shared.lock().await;
        let cursor = StatementCursor {
            target: StatementTarget::Session {
                id: uuid::Uuid::new_v4(),
                shared: shared.clone(),
            },
            id: bookie_core::QueryCursorId::new(),
            owned_session: false,
            reserved: false,
            runtime: None,
        };
        tokio::time::pause();
        let waiting_shared = shared.clone();
        let waiting = tokio::spawn(async move {
            let control = OperationControl::with_timeout(std::time::Duration::from_secs(60));
            let retired = matches!(
                super::super::lock_session(&waiting_shared, &control).await,
                Err(DriverError::Unsupported(_))
            );
            retired
        });
        let task = tokio::spawn(async move { cursor.finish(true).await });
        tokio::task::yield_now().await;
        tokio::time::advance(std::time::Duration::from_secs(11)).await;
        assert!(matches!(task.await.unwrap(), Err(DriverError::TimedOut)));
        assert!(waiting.await.unwrap());
        let control = OperationControl::with_timeout(std::time::Duration::from_secs(1));
        assert!(matches!(
            super::super::lock_session(&shared, &control).await,
            Err(DriverError::Unsupported(_))
        ));
        drop(guard);
        assert!(shared.lock().await.is_none());
        assert!(shared.try_lock_owned().is_none());
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while close_count.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(close_count.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn spooling_keeps_the_page_and_lease_even_when_the_write_fails() {
        let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::default()
            .create()
            .unwrap();
        let result = Arc::new(QueryResult {
            columns: vec![bookie_core::ColumnInfo {
                name: "value".into(),
                data_type: "text".into(),
                nullable: true,
                primary_key: false,
                is_auto_increment: false,
                default_value: None,
                is_generated: false,
                comment: None,
                collation: None,
                ddl_data_type: None,
                enum_type: None,
                domain_type: None,
            }],
            rows: vec![vec![bookie_core::Value::Text("exact".into())]].into(),
            truncated: false,
        });
        let budget = spool.page_budget();
        let page = RetainedCursorPage {
            lease: budget.retain(&result).unwrap(),
            result: result.clone(),
            messages: ServerMessages::default(),
            has_next_page: true,
        };
        let stored = spool_retained_page(&spool, 0, page).await;
        assert!(stored.spool_result.is_ok());
        assert_eq!(
            spool.load_page(0, result.columns.clone()).await.unwrap().rows,
            result.rows
        );
        let failed = spool_retained_page(&spool, 0, stored.page).await;
        assert!(matches!(failed.spool_result, Err(StreamResultSpoolError::OutOfOrder)));
        assert_eq!(failed.page.result.rows, result.rows);
        assert!(budget.used_bytes() > 0);
        drop(failed);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[tokio::test]
    async fn cursor_fetch_checks_capacity_first_and_releases_it_after_an_error() {
        let cursor = StatementCursor {
            target: StatementTarget::Session {
                id: uuid::Uuid::new_v4(),
                shared: crate::interactive_session::SharedSession::new(None),
            },
            id: bookie_core::QueryCursorId::new(),
            owned_session: false,
            reserved: false,
            runtime: None,
        };
        let control = OperationControl::with_timeout(std::time::Duration::from_secs(1));
        let unavailable = StreamPageBudget::new(MAX_QUERY_RESULT_BYTES - 1);
        let (result, receipts) = cursor.fetch_retained_page(&unavailable, &control).await;
        assert!(matches!(result, Err(CursorPageError::BudgetFull)));
        assert!(receipts.is_empty());
        assert_eq!(unavailable.used_bytes(), 0);

        let available = StreamPageBudget::new(MAX_QUERY_RESULT_BYTES);
        let (result, receipts) = cursor.fetch_retained_page(&available, &control).await;
        assert!(matches!(
            result,
            Err(CursorPageError::Driver(DriverError::Unsupported(_)))
        ));
        assert!(receipts.is_empty());
        assert_eq!(available.used_bytes(), 0);
    }

    struct StreamingCursorSession {
        events: Arc<std::sync::Mutex<Vec<&'static str>>>,
        pages: std::collections::VecDeque<bookie_core::QueryCursorPage>,
    }

    #[async_trait::async_trait]
    impl bookie_core::Session for StreamingCursorSession {
        async fn query_params_controlled(
            &mut self,
            sql: &str,
            _params: &[bookie_core::Value],
            _control: &OperationControl,
        ) -> Result<QueryResult, DriverError> {
            self.events
                .lock()
                .unwrap()
                .push(if sql == "ROLLBACK" { "rollback" } else { "query" });
            Ok(QueryResult {
                columns: vec![],
                rows: Default::default(),
                truncated: false,
            })
        }

        async fn commit_controlled(
            &mut self,
            _control: &OperationControl,
        ) -> Result<bookie_core::SessionCommitOutcome, DriverError> {
            Ok(bookie_core::SessionCommitOutcome::Committed)
        }

        async fn open_query_cursor_controlled(
            &mut self,
            _sql: &str,
            _params: &[bookie_core::Value],
            _control: &OperationControl,
        ) -> Result<bookie_core::QueryCursorId, DriverError> {
            Ok(bookie_core::QueryCursorId::new())
        }

        async fn fetch_query_cursor_page_controlled(
            &mut self,
            _cursor: bookie_core::QueryCursorId,
            _control: &OperationControl,
        ) -> Result<bookie_core::QueryCursorPage, DriverError> {
            self.events.lock().unwrap().push("fetch");
            self.pages
                .pop_front()
                .ok_or_else(|| DriverError::Internal("unexpected cursor fetch".into()))
        }

        async fn close_query_cursor_controlled(
            &mut self,
            _cursor: bookie_core::QueryCursorId,
            _control: &OperationControl,
        ) -> Result<(), DriverError> {
            self.events.lock().unwrap().push("close");
            Ok(())
        }

        fn is_usable(&self) -> bool {
            true
        }

        fn transaction_open(&self) -> bool {
            false
        }

        async fn close(self: Box<Self>) -> Result<(), DriverError> {
            Ok(())
        }
    }

    fn streaming_cursor(
        pages: impl IntoIterator<Item = bookie_core::QueryCursorPage>,
        events: Arc<std::sync::Mutex<Vec<&'static str>>>,
    ) -> StatementCursor {
        StatementCursor {
            target: StatementTarget::Session {
                id: uuid::Uuid::new_v4(),
                shared: crate::interactive_session::SharedSession::new(Some(super::super::SessionHandle::plain(
                    Box::new(StreamingCursorSession {
                        events,
                        pages: pages.into_iter().collect(),
                    }),
                ))),
            },
            id: bookie_core::QueryCursorId::new(),
            owned_session: false,
            reserved: false,
            runtime: None,
        }
    }

    fn integer_page(value: i64, has_next_page: bool) -> bookie_core::QueryCursorPage {
        bookie_core::QueryCursorPage {
            result: QueryResult {
                columns: vec![bookie_core::ColumnInfo {
                    name: "value".into(),
                    data_type: "integer".into(),
                    nullable: false,
                    primary_key: false,
                    is_auto_increment: false,
                    default_value: None,
                    is_generated: false,
                    comment: None,
                    collation: None,
                    ddl_data_type: None,
                    enum_type: None,
                    domain_type: None,
                }],
                rows: vec![vec![bookie_core::Value::Int(value)]].into(),
                truncated: false,
            },
            has_next_page,
            messages: Default::default(),
        }
    }

    #[tokio::test]
    async fn cursor_stream_delivers_each_page_and_finishes_the_snapshot() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let cursor = streaming_cursor([integer_page(10, true), integer_page(20, false)], events.clone());
        let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::default()
            .create()
            .unwrap();
        let control = OperationControl::with_timeout(std::time::Duration::from_secs(2));
        let received = Arc::new(std::sync::Mutex::new(Vec::new()));
        let capture = received.clone();
        let page_events = events.clone();

        let outcome = stream_cursor_pages(cursor, &spool, &control, move |index, page| {
            let capture = capture.clone();
            let page_events = page_events.clone();
            async move {
                page_events.lock().unwrap().push("deliver");
                let spooled = page.spool_result.is_ok();
                capture
                    .lock()
                    .unwrap()
                    .push((index, page.page.result.rows[0][0].clone(), spooled));
                true
            }
        })
        .await;

        assert!(matches!(outcome.terminal, CursorStreamTerminal::Complete));
        assert_eq!(spool.page_count(), 2);
        assert_eq!(
            *received.lock().unwrap(),
            [
                (0, bookie_core::Value::Int(10), true),
                (1, bookie_core::Value::Int(20), true)
            ]
        );
        assert_eq!(
            *events.lock().unwrap(),
            ["fetch", "deliver", "fetch", "deliver", "close", "rollback"]
        );
    }

    #[tokio::test]
    async fn cursor_stream_stops_and_releases_the_cursor_when_consumer_closes() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let cursor = streaming_cursor([integer_page(10, true), integer_page(20, false)], events.clone());
        let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::default()
            .create()
            .unwrap();
        let control = OperationControl::with_timeout(std::time::Duration::from_secs(2));

        let outcome = stream_cursor_pages(cursor, &spool, &control, |_, _| async { false }).await;

        assert!(matches!(outcome.terminal, CursorStreamTerminal::Cancelled));
        assert_eq!(spool.page_count(), 1);
        assert_eq!(*events.lock().unwrap(), ["fetch", "close", "rollback"]);
    }

    #[tokio::test]
    async fn cursor_stream_cancellation_interrupts_a_pending_page_acknowledgement() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let cursor = streaming_cursor([integer_page(10, true)], events.clone());
        let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::default()
            .create()
            .unwrap();
        let budget = spool.page_budget();
        let token = tokio_util::sync::CancellationToken::new();
        let control = OperationControl::new(token.clone(), None);
        let (started, ready) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let mut started = Some(started);
            stream_cursor_pages(cursor, &spool, &control, |_, page| {
                let _ = started.take().unwrap().send(());
                async move {
                    std::future::pending::<()>().await;
                    drop(page);
                    false
                }
            })
            .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(2), ready)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(budget.used_pages(), 1);
        token.cancel();
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(outcome.terminal, CursorStreamTerminal::Cancelled));
        assert_eq!(*events.lock().unwrap(), ["fetch", "close", "rollback"]);
        assert_eq!(budget.used_pages(), 0);
    }

    #[tokio::test]
    async fn cursor_stream_cancellation_interrupts_a_pending_spool_and_closes_its_session() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let cursor = streaming_cursor([integer_page(10, true)], events.clone());
        let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::default()
            .create()
            .unwrap();
        let budget = spool.page_budget();
        let token = tokio_util::sync::CancellationToken::new();
        let control = OperationControl::new(token.clone(), None);
        let (started, ready) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let mut started = Some(started);
            stream_cursor_pages_with(
                cursor,
                &spool,
                &control,
                |_, _| async { true },
                |_, page| {
                    let _ = started.take().unwrap().send(());
                    async move {
                        let result = std::future::pending::<SpooledCursorPage>().await;
                        drop(page);
                        result
                    }
                },
            )
            .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(2), ready)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(budget.used_pages(), 1);
        token.cancel();
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(outcome.terminal, CursorStreamTerminal::Cancelled));
        assert_eq!(*events.lock().unwrap(), ["fetch", "close", "rollback"]);
        assert_eq!(budget.used_pages(), 0);
    }

    #[tokio::test]
    async fn cursor_stream_deadline_interrupts_a_pending_page_acknowledgement() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let cursor = streaming_cursor([integer_page(10, true)], events.clone());
        let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::default()
            .create()
            .unwrap();
        let control = OperationControl::with_timeout(std::time::Duration::from_secs(60));
        let (started, ready) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let mut started = Some(started);
            stream_cursor_pages(cursor, &spool, &control, |_, _| {
                let _ = started.take().unwrap().send(());
                std::future::pending()
            })
            .await
        });
        ready.await.unwrap();
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(60)).await;
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(outcome.terminal, CursorStreamTerminal::TimedOut));
        assert_eq!(*events.lock().unwrap(), ["fetch", "close", "rollback"]);
    }

    #[tokio::test]
    async fn cursor_stream_closes_the_cursor_when_page_budget_is_exhausted() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let cursor = streaming_cursor([integer_page(10, false)], events.clone());
        let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::default()
            .create()
            .unwrap();
        let budget = spool.page_budget();
        let _lease = budget.reserve(budget.limit_bytes()).unwrap();
        let control = OperationControl::with_timeout(std::time::Duration::from_secs(2));

        let outcome = stream_cursor_pages(cursor, &spool, &control, |_, _| async { true }).await;

        assert!(matches!(
            outcome.terminal,
            CursorStreamTerminal::Failed(CursorStreamFailure::Page(CursorPageError::BudgetFull))
        ));
        assert_eq!(*events.lock().unwrap(), ["close", "rollback"]);
    }

    #[tokio::test]
    async fn cancellation_takes_precedence_over_an_exhausted_page_budget() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let cursor = streaming_cursor([integer_page(10, false)], events.clone());
        let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::default()
            .create()
            .unwrap();
        let budget = spool.page_budget();
        let _lease = budget.reserve(budget.limit_bytes()).unwrap();
        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        let control = OperationControl::new(token, None);

        let outcome = stream_cursor_pages(cursor, &spool, &control, |_, _| async { true }).await;

        assert!(matches!(outcome.terminal, CursorStreamTerminal::Cancelled));
        assert_eq!(*events.lock().unwrap(), ["close", "rollback"]);
    }

    #[tokio::test]
    async fn deadline_takes_precedence_over_an_exhausted_page_budget() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let cursor = streaming_cursor([integer_page(10, false)], events.clone());
        let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::default()
            .create()
            .unwrap();
        let budget = spool.page_budget();
        let _lease = budget.reserve(budget.limit_bytes()).unwrap();
        let control = OperationControl::with_timeout(std::time::Duration::ZERO);

        let outcome = stream_cursor_pages(cursor, &spool, &control, |_, _| async { true }).await;

        assert!(matches!(outcome.terminal, CursorStreamTerminal::TimedOut));
        assert_eq!(*events.lock().unwrap(), ["close", "rollback"]);
    }

    #[tokio::test]
    async fn cursor_stream_closes_the_cursor_when_cancelled_before_fetch() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let cursor = streaming_cursor([integer_page(10, false)], events.clone());
        let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::default()
            .create()
            .unwrap();
        let token = tokio_util::sync::CancellationToken::new();
        token.cancel();
        let control = OperationControl::new(token, None);

        let outcome = stream_cursor_pages(cursor, &spool, &control, |_, _| async { true }).await;

        assert!(matches!(outcome.terminal, CursorStreamTerminal::Cancelled));
        assert_eq!(*events.lock().unwrap(), ["close", "rollback"]);
    }

    #[tokio::test]
    async fn cursor_stream_closes_the_cursor_after_cancellation_waiting_for_session() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let cursor = streaming_cursor([integer_page(10, false)], events.clone());
        let StatementTarget::Session { shared, .. } = &cursor.target else {
            panic!("test cursor must own a session");
        };
        let shared = shared.clone();
        let guard = shared.lock().await;
        let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::default()
            .create()
            .unwrap();
        let token = tokio_util::sync::CancellationToken::new();
        let control = OperationControl::new(token.clone(), None);
        let (started, ready) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let _ = started.send(());
            stream_cursor_pages(cursor, &spool, &control, |_, _| async { true }).await
        });
        ready.await.unwrap();
        tokio::task::yield_now().await;
        token.cancel();
        drop(guard);

        let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(outcome.terminal, CursorStreamTerminal::Cancelled));
        assert_eq!(*events.lock().unwrap(), ["close", "rollback"]);
    }

    #[tokio::test]
    async fn cursor_stream_reports_spool_failure_after_delivering_the_page() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let cursor = streaming_cursor([integer_page(10, true)], events.clone());
        let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::with_limit(0)
            .create()
            .unwrap();
        let control = OperationControl::with_timeout(std::time::Duration::from_secs(2));
        let delivered = Arc::new(std::sync::Mutex::new(None));
        let capture = delivered.clone();

        let outcome = stream_cursor_pages(cursor, &spool, &control, move |_, page| {
            let capture = capture.clone();
            async move {
                *capture.lock().unwrap() = Some((page.page.result.rows[0][0].clone(), page.spool_result.is_ok()));
                true
            }
        })
        .await;

        assert!(matches!(
            outcome.terminal,
            CursorStreamTerminal::Failed(CursorStreamFailure::Spool)
        ));
        assert_eq!(*delivered.lock().unwrap(), Some((bookie_core::Value::Int(10), false)));
        assert_eq!(*events.lock().unwrap(), ["fetch", "close", "rollback"]);
    }

    #[tokio::test]
    async fn truncated_cursor_page_is_delivered_then_stops_the_stream() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut truncated = integer_page(10, true);
        truncated.result.truncated = true;
        let cursor = streaming_cursor([truncated, integer_page(20, false)], events.clone());
        let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::default()
            .create()
            .unwrap();
        let control = OperationControl::with_timeout(std::time::Duration::from_secs(2));
        let delivered = Arc::new(std::sync::Mutex::new(Vec::new()));
        let capture = delivered.clone();
        let outcome = stream_cursor_pages(cursor, &spool, &control, move |index, page| {
            capture.lock().unwrap().push((index, page.page.result.truncated));
            async { true }
        })
        .await;

        assert!(matches!(
            outcome.terminal,
            CursorStreamTerminal::Failed(CursorStreamFailure::Truncated)
        ));
        assert_eq!(*delivered.lock().unwrap(), [(0, true)]);
        assert_eq!(spool.page_count(), 1);
        assert_eq!(*events.lock().unwrap(), ["fetch", "close", "rollback"]);
    }
}
