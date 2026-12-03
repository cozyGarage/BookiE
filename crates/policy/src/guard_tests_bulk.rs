use super::*;
use crate::guard::{BulkBatch, BulkInsertEnd, BulkInsertRequest, BulkInsertScope, MAX_SKIPPED_ROWS};
use std::time::Duration;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

const INSERT: &str = "INSERT INTO people (id, name) VALUES ($1, $2)";

struct BulkConn {
    batches: Arc<Mutex<Vec<usize>>>,
    fails_from_batch: usize,
    failure: fn() -> DriverError,
    rejected_ids: Vec<i64>,
    rejects_multi_row: bool,
    slow_batch: Option<Arc<Notify>>,
}

impl BulkConn {
    fn open_rejecting(rejected_ids: Vec<i64>) -> (Arc<dyn Connection>, Arc<Mutex<Vec<usize>>>) {
        let batches = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(Self {
                batches: batches.clone(),
                fails_from_batch: usize::MAX,
                failure: query_error,
                rejected_ids,
                rejects_multi_row: false,
                slow_batch: None,
            }),
            batches,
        )
    }

    fn open(fails_from_batch: usize) -> (Arc<dyn Connection>, Arc<Mutex<Vec<usize>>>) {
        Self::open_failing_with(fails_from_batch, query_error)
    }

    fn open_failing_with(
        fails_from_batch: usize,
        failure: fn() -> DriverError,
    ) -> (Arc<dyn Connection>, Arc<Mutex<Vec<usize>>>) {
        let batches = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(Self {
                batches: batches.clone(),
                fails_from_batch,
                failure,
                rejected_ids: Vec::new(),
                rejects_multi_row: false,
                slow_batch: None,
            }),
            batches,
        )
    }

    fn open_rejecting_multi_row() -> (Arc<dyn Connection>, Arc<Mutex<Vec<usize>>>) {
        let batches = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(Self {
                batches: batches.clone(),
                fails_from_batch: usize::MAX,
                failure: query_error,
                rejected_ids: Vec::new(),
                rejects_multi_row: true,
                slow_batch: None,
            }),
            batches,
        )
    }

    fn open_slow() -> (Arc<dyn Connection>, Arc<Notify>) {
        let started = Arc::new(Notify::new());
        (
            Arc::new(Self {
                batches: Arc::new(Mutex::new(Vec::new())),
                fails_from_batch: usize::MAX,
                failure: query_error,
                rejected_ids: Vec::new(),
                rejects_multi_row: false,
                slow_batch: Some(started.clone()),
            }),
            started,
        )
    }
}

#[async_trait]
impl Connection for BulkConn {
    async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError> {
        Ok(vec![])
    }

    async fn fetch_columns(&self, _: Option<&str>, _: &str) -> Result<Vec<ColumnInfo>, DriverError> {
        Ok(vec![])
    }

    async fn fetch_rows(&self, _: Option<&str>, _: &str, _: u64, _: u64) -> Result<QueryResult, DriverError> {
        Ok(empty_result())
    }

    async fn query(&self, _: &str) -> Result<QueryResult, DriverError> {
        Ok(empty_result())
    }

    async fn insert_text_documents_controlled(
        &self,
        _: &str,
        documents: &[Vec<bookie_core::import::DocumentField<'_>>],
        _: &OperationControl,
    ) -> Result<u64, DriverError> {
        let mut batches = self.batches.lock().expect("batch lock");
        if batches.len() + 1 >= self.fails_from_batch {
            return Err((self.failure)());
        }
        batches.push(documents.len());
        Ok(documents.len() as u64)
    }

    async fn insert_key_values_controlled(
        &self,
        _: &str,
        items: &[bookie_core::import::KeyValueItem<'_>],
        _: &OperationControl,
    ) -> Result<u64, DriverError> {
        let mut batches = self.batches.lock().expect("batch lock");
        if batches.len() + 1 >= self.fails_from_batch {
            return Err((self.failure)());
        }
        batches.push(items.len());
        Ok(items.len() as u64)
    }

    async fn execute(&self, _: &str) -> Result<ExecResult, DriverError> {
        Ok(ExecResult { rows_affected: 1 })
    }

    async fn execute_params(&self, _: &str, _: &[Value]) -> Result<ExecResult, DriverError> {
        Ok(ExecResult { rows_affected: 1 })
    }

    async fn execute_in_transaction(&self, statements: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError> {
        let mut batches = self.batches.lock().expect("batch lock");
        if self.rejects_multi_row && statements.len() == 1 && statements[0].0.contains("), (") {
            return Err(DriverError::Transaction {
                statement_index: 0,
                source: Box::new(query_error()),
            });
        }
        let rejected = statements
            .iter()
            .position(|(_, params)| matches!(params.first(), Some(Value::Int(id)) if self.rejected_ids.contains(id)));
        if let Some(statement_index) = rejected {
            return Err(DriverError::Transaction {
                statement_index,
                source: Box::new(query_error()),
            });
        }
        if batches.len() + 1 >= self.fails_from_batch {
            return Err((self.failure)());
        }
        batches.push(statements.len());
        Ok(vec![1; statements.len()])
    }

    async fn execute_in_transaction_controlled(
        &self,
        statements: &[(String, Vec<Value>)],
        control: &OperationControl,
    ) -> Result<Vec<u64>, DriverError> {
        if let Some(started) = &self.slow_batch {
            started.notify_one();
            if let Some(deadline) = control.deadline() {
                tokio::time::sleep_until(deadline).await;
                return Err(DriverError::TimedOut);
            }
            control.cancellation_token().cancelled().await;
            return Err(DriverError::Cancelled);
        }
        self.execute_in_transaction(statements).await
    }

    async fn synchronize_auto_increment_sequences(
        &self,
        _: Option<&str>,
        _: &str,
        columns: &[String],
    ) -> Result<(), DriverError> {
        if columns.is_empty() { Ok(()) } else { Err(query_error()) }
    }

    async fn begin(&self) -> Result<Box<dyn Transaction>, DriverError> {
        Err(DriverError::Unsupported("begin".into()))
    }

    async fn ping(&self) -> Result<(), DriverError> {
        Ok(())
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

fn control() -> OperationControl {
    OperationControl::with_timeout(std::time::Duration::from_secs(30))
}

fn rows(count: usize) -> Vec<Vec<Value>> {
    (0..count)
        .map(|index| vec![Value::Int(index as i64), Value::Text(format!("name {index}"))])
        .collect()
}

fn batch<'a>(statement: &'a str, table: &'a str, rows: &'a [Vec<Value>]) -> BulkBatch<'a> {
    BulkBatch {
        schema: None,
        table,
        statement,
        rows,
    }
}

fn request(budget: u64) -> BulkInsertRequest {
    BulkInsertRequest {
        schema: None,
        table: "people".into(),
        statement: INSERT.into(),
        row_budget: budget,
        sequence_columns: Vec::new(),
    }
}

fn bulk_guard(
    connection: Arc<dyn Connection>,
    connection_id: Uuid,
    approval: Arc<dyn ApprovalSink>,
    audit: Arc<dyn AuditSink>,
    state: Arc<AuditState>,
) -> PolicyGuard {
    let mut ctx = context(
        Principal::human_gui(),
        Environment::Prod,
        PolicyConfig::default(),
        approval,
        audit,
        state,
    );
    ctx.connection_id = connection_id;
    PolicyGuard::new(connection, ctx)
}

fn approved_guard(
    connection: Arc<dyn Connection>,
    connection_id: Uuid,
) -> (PolicyGuard, Arc<SequenceAuditSink>, Arc<AuditState>) {
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let state = Arc::new(AuditState::new());
    let guard = bulk_guard(
        connection,
        connection_id,
        Arc::new(AutoApproveSink),
        audit.clone(),
        state.clone(),
    );
    (guard, audit, state)
}

fn events(audit: &SequenceAuditSink) -> Vec<AuditEvent> {
    audit.events.lock().expect("event lock").clone()
}

async fn end_quietly(guard: &PolicyGuard, scope: &mut BulkInsertScope) {
    let _ = guard.finish_bulk_insert(scope, BulkInsertEnd::Cancelled).await;
}

#[tokio::test]
async fn an_approved_scope_spends_exactly_its_row_budget() {
    let (connection, batches) = BulkConn::open(usize::MAX);
    let (guard, _audit, _state) = approved_guard(connection, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(6)).await.expect("scope");
    let rows = rows(3);

    let first = guard
        .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .expect("first batch");
    let second = guard
        .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .expect("second batch");

    assert_eq!((first, second), (3, 3));
    assert_eq!(scope.remaining_rows(), 0);
    assert_eq!(*batches.lock().expect("batch lock"), vec![1, 1]);
    assert_eq!(
        guard
            .finish_bulk_insert(&mut scope, BulkInsertEnd::Completed)
            .await
            .expect("finish"),
        6
    );
}

#[tokio::test]
async fn sequence_sync_failure_surfaces_when_the_import_finishes_and_reports_rows_already_committed() {
    let (connection, _batches) = BulkConn::open(usize::MAX);
    let (guard, audit, _state) = approved_guard(connection, Uuid::new_v4());
    let mut request = request(2);
    request.sequence_columns = vec!["id".into()];
    let mut scope = guard.begin_bulk_insert(request).await.expect("scope");
    let rows = rows(2);

    guard
        .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .expect("the insert commits; the sequence is synced when the import finishes");
    assert_eq!(scope.committed_rows(), 2);
    guard
        .finish_bulk_insert(&mut scope, BulkInsertEnd::Completed)
        .await
        .expect_err("the sequence sync failure surfaces at the end");
    assert!(
        events(&audit)
            .iter()
            .any(|event| event.phase == AuditRecordPhase::Outcome && event.rows_affected == Some(2))
    );
}

#[tokio::test]
async fn an_import_cannot_request_more_sequence_columns_than_the_csv_limit() {
    let (connection, batches) = BulkConn::open(usize::MAX);
    let (guard, audit, _state) = approved_guard(connection, Uuid::new_v4());
    let mut request = request(1);
    request.sequence_columns = vec!["id".into(); bookie_core::import::MAX_COLUMNS + 1];

    assert!(matches!(
        guard.begin_bulk_insert(request).await,
        Err(DriverError::PolicyDenied(_))
    ));
    assert!(batches.lock().expect("batch lock").is_empty());
    assert!(
        events(&audit)
            .iter()
            .any(|event| event.phase == AuditRecordPhase::Outcome
                && event.error_category == Some(AuditErrorCategory::Policy))
    );
}

#[tokio::test]
async fn a_batch_past_the_row_budget_is_denied_and_never_reaches_the_driver() {
    let (connection, batches) = BulkConn::open(usize::MAX);
    let (guard, _audit, _state) = approved_guard(connection, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(4)).await.expect("scope");
    let rows = rows(3);

    guard
        .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .expect("first batch");
    let error = guard
        .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .expect_err("the second batch exceeds the budget");

    assert!(
        matches!(error, DriverError::PolicyDenied(ref message) if message.contains("more rows than were approved"))
    );
    assert_eq!(*batches.lock().expect("batch lock"), vec![1]);
    end_quietly(&guard, &mut scope).await;
}

#[tokio::test]
async fn a_scope_granted_for_one_table_is_denied_on_another() {
    let (connection, batches) = BulkConn::open(usize::MAX);
    let (guard, _audit, _state) = approved_guard(connection, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(10)).await.expect("scope");
    let rows = rows(2);

    let error = guard
        .execute_bulk_batch(
            &mut scope,
            batch("INSERT INTO salaries (id, name) VALUES ($1, $2)", "salaries", &rows),
            &control(),
        )
        .await
        .expect_err("another table is not covered");

    assert!(matches!(error, DriverError::PolicyDenied(ref message) if message.contains("another table")));
    assert!(batches.lock().expect("batch lock").is_empty());
    end_quietly(&guard, &mut scope).await;
}

#[tokio::test]
async fn a_scope_granted_for_one_table_is_denied_on_another_schema() {
    let (connection, _batches) = BulkConn::open(usize::MAX);
    let (guard, _audit, _state) = approved_guard(connection, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(10)).await.expect("scope");
    let rows = rows(2);
    let mut other = batch(INSERT, "people", &rows);
    other.schema = Some("audit");

    let error = guard
        .execute_bulk_batch(&mut scope, other, &control())
        .await
        .expect_err("another schema is not covered");

    assert!(matches!(error, DriverError::PolicyDenied(ref message) if message.contains("another table")));
    end_quietly(&guard, &mut scope).await;
}

#[tokio::test]
async fn a_scope_granted_for_one_statement_is_denied_on_another() {
    let (connection, batches) = BulkConn::open(usize::MAX);
    let (guard, _audit, _state) = approved_guard(connection, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(10)).await.expect("scope");
    let rows = rows(2);

    let error = guard
        .execute_bulk_batch(
            &mut scope,
            batch("INSERT INTO people (id) VALUES ($1)", "people", &rows),
            &control(),
        )
        .await
        .expect_err("another statement shape is not covered");

    assert!(matches!(error, DriverError::PolicyDenied(ref message) if message.contains("another statement")));
    assert!(batches.lock().expect("batch lock").is_empty());
    end_quietly(&guard, &mut scope).await;
}

#[tokio::test]
async fn a_scope_granted_on_one_connection_is_denied_on_another() {
    let (connection, batches) = BulkConn::open(usize::MAX);
    let (guard, _audit, _state) = approved_guard(connection.clone(), Uuid::new_v4());
    let (other_guard, _other_audit, _other_state) = approved_guard(connection, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(10)).await.expect("scope");
    let rows = rows(2);

    let error = other_guard
        .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .expect_err("another connection is not covered");

    assert!(matches!(error, DriverError::PolicyDenied(ref message) if message.contains("another connection")));
    assert!(batches.lock().expect("batch lock").is_empty());
    end_quietly(&guard, &mut scope).await;
}

#[tokio::test]
async fn a_scope_is_denied_once_the_import_has_ended() {
    let (connection, batches) = BulkConn::open(usize::MAX);
    let (guard, _audit, _state) = approved_guard(connection, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(10)).await.expect("scope");
    let rows = rows(2);
    guard
        .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .expect("first batch");
    guard
        .finish_bulk_insert(&mut scope, BulkInsertEnd::Completed)
        .await
        .expect("finish");

    let error = guard
        .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .expect_err("a finished import cannot be resumed");

    assert!(matches!(error, DriverError::PolicyDenied(ref message) if message.contains("already been spent")));
    assert_eq!(*batches.lock().expect("batch lock"), vec![1]);
}

#[tokio::test]
async fn one_approval_covers_every_batch_of_one_import() {
    let (connection, _batches) = BulkConn::open(usize::MAX);
    let calls = Arc::new(AtomicUsize::new(0));
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let guard = bulk_guard(
        connection,
        Uuid::new_v4(),
        Arc::new(CountingApprovalSink { calls: calls.clone() }),
        audit,
        Arc::new(AuditState::new()),
    );
    let mut scope = guard.begin_bulk_insert(request(9)).await.expect("scope");
    let rows = rows(3);

    for _ in 0..3 {
        guard
            .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control())
            .await
            .expect("batch");
    }
    guard
        .finish_bulk_insert(&mut scope, BulkInsertEnd::Completed)
        .await
        .expect("finish");

    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn an_import_is_audited_as_one_operation_carrying_the_rows_it_wrote() {
    let (connection, _batches) = BulkConn::open(usize::MAX);
    let (guard, audit, _state) = approved_guard(connection, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(9)).await.expect("scope");
    let rows = rows(3);
    for _ in 0..3 {
        guard
            .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control())
            .await
            .expect("batch");
    }

    guard
        .finish_bulk_insert(&mut scope, BulkInsertEnd::Completed)
        .await
        .expect("finish");

    let events = events(&audit);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].phase, AuditRecordPhase::Intent);
    assert_eq!(events[0].terminal_status, AuditTerminalStatus::Pending);
    assert_eq!(events[1].phase, AuditRecordPhase::Outcome);
    assert_eq!(events[1].terminal_status, AuditTerminalStatus::Succeeded);
    assert_eq!(events[1].rows_affected, Some(9));
    assert_eq!(events[1].targets, vec!["people".to_owned()]);
    assert_eq!(events[0].operation_id, events[1].operation_id);
    assert_eq!(events[1].approval_outcome, AuditApprovalOutcome::Approved);
}

#[tokio::test]
async fn a_denied_approval_writes_the_terminal_audit_state_and_grants_nothing() {
    let (connection, _batches) = BulkConn::open(usize::MAX);
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let guard = bulk_guard(
        connection,
        Uuid::new_v4(),
        Arc::new(DenyApprovalSink),
        audit.clone(),
        Arc::new(AuditState::new()),
    );

    let error = guard.begin_bulk_insert(request(9)).await.err().expect("denied");

    assert!(matches!(error, DriverError::PolicyDenied(_)));
    let events = events(&audit);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].phase, AuditRecordPhase::Outcome);
    assert_eq!(events[0].terminal_status, AuditTerminalStatus::Denied);
    assert_eq!(events[0].approval_outcome, AuditApprovalOutcome::Denied);
    assert_eq!(events[0].error_category, Some(AuditErrorCategory::Policy));
}

#[tokio::test]
async fn a_read_only_connection_denies_an_import_before_it_asks_for_approval() {
    let (connection, _batches) = BulkConn::open(usize::MAX);
    let calls = Arc::new(AtomicUsize::new(0));
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let mut ctx = context(
        Principal::human_gui(),
        Environment::Prod,
        PolicyConfig::default(),
        Arc::new(CountingApprovalSink { calls: calls.clone() }),
        audit.clone(),
        Arc::new(AuditState::new()),
    );
    ctx.read_only = true;
    let guard = PolicyGuard::new(connection, ctx);

    let error = guard.begin_bulk_insert(request(9)).await.err().expect("denied");

    assert!(matches!(error, DriverError::PolicyDenied(_)));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(events(&audit)[0].terminal_status, AuditTerminalStatus::Denied);
}

#[tokio::test]
async fn a_failure_mid_import_stops_it_and_writes_one_terminal_record_with_the_committed_rows() {
    let (connection, batches) = BulkConn::open(2);
    let (guard, audit, _state) = approved_guard(connection, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(9)).await.expect("scope");
    let rows = rows(3);

    guard
        .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .expect("first batch");
    let failure = guard
        .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .expect_err("second batch fails");
    let committed = guard
        .finish_bulk_insert(&mut scope, BulkInsertEnd::Failed(&failure))
        .await
        .expect("finish");

    assert_eq!(committed, 3);
    assert_eq!(*batches.lock().expect("batch lock"), vec![1]);
    let events = events(&audit);
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].terminal_status, AuditTerminalStatus::Failed);
    assert_eq!(events[1].rows_affected, Some(3));
    assert_eq!(events[1].error_category, Some(AuditErrorCategory::Query));
}

#[tokio::test]
async fn a_failed_import_cannot_be_resumed_on_the_same_scope() {
    let (connection, _batches) = BulkConn::open(1);
    let (guard, _audit, _state) = approved_guard(connection, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(9)).await.expect("scope");
    let rows = rows(3);
    let failure = guard
        .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .expect_err("first batch fails");

    let retry = guard
        .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .expect_err("a failed import is over");

    assert!(matches!(retry, DriverError::PolicyDenied(ref message) if message.contains("already been spent")));
    guard
        .finish_bulk_insert(&mut scope, BulkInsertEnd::Failed(&failure))
        .await
        .expect("finish");
}

#[tokio::test]
async fn a_cancelled_import_writes_the_cancelled_terminal_state() {
    let (connection, _batches) = BulkConn::open(usize::MAX);
    let (guard, audit, _state) = approved_guard(connection, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(9)).await.expect("scope");
    let rows = rows(3);
    guard
        .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .expect("first batch");

    guard
        .finish_bulk_insert(&mut scope, BulkInsertEnd::Cancelled)
        .await
        .expect("finish");

    let events = events(&audit);
    assert_eq!(events[1].terminal_status, AuditTerminalStatus::Cancelled);
    assert_eq!(events[1].rows_affected, Some(3));
}

#[tokio::test]
async fn a_timed_out_import_writes_the_timed_out_terminal_state() {
    let (connection, _batches) = BulkConn::open(usize::MAX);
    let (guard, audit, _state) = approved_guard(connection, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(9)).await.expect("scope");

    guard
        .finish_bulk_insert(&mut scope, BulkInsertEnd::Failed(&DriverError::TimedOut))
        .await
        .expect("finish");

    assert_eq!(events(&audit)[1].terminal_status, AuditTerminalStatus::TimedOut);
}

#[tokio::test]
async fn an_import_dropped_without_a_terminal_record_disables_governed_writes() {
    let (connection, _batches) = BulkConn::open(usize::MAX);
    let (guard, _audit, state) = approved_guard(connection, Uuid::new_v4());

    drop(guard.begin_bulk_insert(request(9)).await.expect("scope"));

    assert!(state.governed_writes_disabled());
}

#[tokio::test]
async fn an_import_is_refused_when_governed_writes_are_already_disabled() {
    let (connection, _batches) = BulkConn::open(usize::MAX);
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let guard = bulk_guard(
        connection,
        Uuid::new_v4(),
        Arc::new(AutoApproveSink),
        audit,
        Arc::new(AuditState::with_governed_writes_disabled()),
    );

    let error = guard.begin_bulk_insert(request(9)).await.err().expect("refused");

    assert!(
        matches!(error, DriverError::PolicyDenied(ref message) if message.contains("governed writes are disabled"))
    );
}

#[tokio::test]
async fn a_scope_is_refused_for_anything_that_is_not_one_insert() {
    let (connection, _batches) = BulkConn::open(usize::MAX);
    let (guard, _audit, _state) = approved_guard(connection, Uuid::new_v4());

    for statement in [
        "DELETE FROM people",
        "INSERT INTO people (id) VALUES ($1); DROP TABLE people",
        "UPDATE people SET name = $1",
    ] {
        let mut request = request(9);
        request.statement = statement.into();
        let error = guard.begin_bulk_insert(request).await.err().expect("refused");
        assert!(matches!(error, DriverError::PolicyDenied(_)), "{statement}");
    }
}

#[tokio::test]
async fn an_import_scope_is_refused_when_its_statement_targets_another_table() {
    let (connection, batches) = BulkConn::open(usize::MAX);
    let calls = Arc::new(AtomicUsize::new(0));
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let guard = bulk_guard(
        connection,
        Uuid::new_v4(),
        Arc::new(CountingApprovalSink { calls: calls.clone() }),
        audit.clone(),
        Arc::new(AuditState::new()),
    );
    let mut request = request(9);
    request.statement = "INSERT INTO audit_log (id, name) VALUES ($1, $2)".into();

    let result = guard.begin_bulk_insert(request).await;

    assert!(matches!(result, Err(DriverError::PolicyDenied(_))));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(batches.lock().expect("batch lock").is_empty());
    let recorded = events(&audit);
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].phase, AuditRecordPhase::Outcome);
    assert_eq!(recorded[0].terminal_status, AuditTerminalStatus::Denied);
    assert_eq!(recorded[0].targets, vec!["audit_log"]);
}

#[tokio::test]
async fn an_import_scope_is_refused_when_its_statement_targets_another_schema() {
    let (connection, _batches) = BulkConn::open(usize::MAX);
    let (guard, audit, _state) = approved_guard(connection, Uuid::new_v4());
    let mut request = request(9);
    request.schema = Some("public".into());
    request.statement = "INSERT INTO archive.people (id, name) VALUES ($1, $2)".into();

    let result = guard.begin_bulk_insert(request).await;

    assert!(matches!(result, Err(DriverError::PolicyDenied(_))));
    let recorded = events(&audit);
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].terminal_status, AuditTerminalStatus::Denied);
    assert_eq!(recorded[0].targets, vec!["archive.people"]);
}

#[tokio::test]
async fn an_import_scope_accepts_the_exact_quoted_target() {
    let (connection, _batches) = BulkConn::open(usize::MAX);
    let (guard, _audit, _state) = approved_guard(connection, Uuid::new_v4());
    let mut request = request(9);
    request.schema = Some("sales".into());
    request.statement = "INSERT INTO \"sales\".\"people\" (id, name) VALUES ($1, $2)".into();

    let mut scope = guard
        .begin_bulk_insert(request)
        .await
        .expect("matching quoted target is approved");

    guard
        .finish_bulk_insert(&mut scope, BulkInsertEnd::Cancelled)
        .await
        .expect("finish import");
}

#[tokio::test]
async fn a_row_budget_outside_the_import_limit_is_refused() {
    let (connection, _batches) = BulkConn::open(usize::MAX);
    let (guard, _audit, _state) = approved_guard(connection, Uuid::new_v4());

    assert!(guard.begin_bulk_insert(request(0)).await.is_err());
    assert!(
        guard
            .begin_bulk_insert(request(crate::guard::MAX_BULK_ROW_BUDGET + 1))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_batch_that_may_have_committed_ends_the_import_as_unknown_and_stops_governed_writes() {
    let (connection, _batches) = BulkConn::open_failing_with(1, || DriverError::Transaction {
        statement_index: 0,
        source: Box::new(DriverError::Disconnected),
    });
    let (guard, audit, state) = approved_guard(connection, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(6)).await.expect("scope");
    let rows = rows(3);

    let error = guard
        .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .expect_err("the connection dropped during the batch");
    let _ = guard
        .finish_bulk_insert(&mut scope, BulkInsertEnd::Failed(&error))
        .await;

    let outcome = events(&audit)
        .into_iter()
        .rfind(|event| event.phase == AuditRecordPhase::Outcome)
        .expect("a terminal outcome is recorded");
    assert_eq!(outcome.terminal_status, AuditTerminalStatus::Unknown);
    assert_eq!(outcome.transaction_outcome, AuditTransactionOutcome::Unknown);
    assert!(state.governed_writes_disabled());
}

fn terminal(audit: &SequenceAuditSink) -> AuditEvent {
    events(audit).pop().expect("a terminal event")
}

#[tokio::test]
async fn a_row_the_database_rejects_is_skipped_and_the_rest_of_the_batch_commits() {
    let (conn, batches) = BulkConn::open_rejecting(vec![2]);
    let (guard, audit, _) = approved_guard(conn, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(5)).await.unwrap();
    let rows = rows(5);

    let outcome = guard
        .execute_bulk_batch_skipping_failed_rows(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .unwrap();

    assert_eq!(outcome.written, 4);
    assert_eq!(outcome.skipped.iter().map(|row| row.index).collect::<Vec<_>>(), [2]);
    assert!(!outcome.skipped[0].reason.is_empty());
    assert_eq!(scope.committed_rows(), 4);
    assert!(
        scope.is_open(),
        "a confirmed rollback of one row does not end the approval"
    );
    assert_eq!(*batches.lock().unwrap(), [4], "only the retried batch committed");
    guard
        .finish_bulk_insert(&mut scope, BulkInsertEnd::Completed)
        .await
        .unwrap();
    let last = terminal(&audit);
    assert_eq!(last.terminal_status, AuditTerminalStatus::Succeeded);
    assert_eq!(last.rows_affected, Some(4));
    assert_eq!(last.rows_skipped, Some(1));
}

#[tokio::test]
async fn cancelling_after_a_skipped_row_records_the_cancel_with_the_committed_and_skipped_counts() {
    let (conn, _) = BulkConn::open_rejecting(vec![2]);
    let (guard, audit, _) = approved_guard(conn, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(5)).await.unwrap();
    let rows = rows(5);
    guard
        .execute_bulk_batch_skipping_failed_rows(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .unwrap();

    guard
        .finish_bulk_insert(&mut scope, BulkInsertEnd::Cancelled)
        .await
        .unwrap();

    let last = terminal(&audit);
    assert_eq!(last.terminal_status, AuditTerminalStatus::Cancelled);
    assert_eq!(last.rows_affected, Some(4));
    assert_eq!(last.rows_skipped, Some(1));
}

#[tokio::test]
async fn several_bad_rows_in_one_batch_are_each_reported_with_their_own_index() {
    let (conn, _) = BulkConn::open_rejecting(vec![0, 3, 4]);
    let (guard, _, _) = approved_guard(conn, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(6)).await.unwrap();
    let rows = rows(6);

    let outcome = guard
        .execute_bulk_batch_skipping_failed_rows(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .unwrap();

    assert_eq!(
        outcome.skipped.iter().map(|row| row.index).collect::<Vec<_>>(),
        [0, 3, 4]
    );
    assert_eq!(outcome.written, 3);
    end_quietly(&guard, &mut scope).await;
}

#[tokio::test]
async fn an_import_with_no_skipped_rows_records_no_skip_count() {
    let (conn, _) = BulkConn::open_rejecting(vec![]);
    let (guard, audit, _) = approved_guard(conn, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(3)).await.unwrap();
    let rows = rows(3);
    guard
        .execute_bulk_batch_skipping_failed_rows(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .unwrap();
    guard
        .finish_bulk_insert(&mut scope, BulkInsertEnd::Completed)
        .await
        .unwrap();
    assert_eq!(terminal(&audit).rows_skipped, None);
}

#[tokio::test]
async fn an_ambiguous_failure_still_ends_the_approval_instead_of_skipping() {
    let (conn, _) = BulkConn::open_failing_with(1, || DriverError::Disconnected);
    let (guard, _, _) = approved_guard(conn, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(3)).await.unwrap();
    let rows = rows(3);

    let result = guard
        .execute_bulk_batch_skipping_failed_rows(&mut scope, batch(INSERT, "people", &rows), &control())
        .await;

    assert!(matches!(result, Err(DriverError::Disconnected)));
    assert!(!scope.is_open());
    assert_eq!(scope.committed_rows(), 0);
    end_quietly(&guard, &mut scope).await;
}

#[tokio::test]
async fn a_plain_query_error_that_names_no_row_is_not_skipped() {
    let (conn, _) = BulkConn::open_failing_with(1, query_error);
    let (guard, _, _) = approved_guard(conn, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(3)).await.unwrap();
    let rows = rows(3);

    let result = guard
        .execute_bulk_batch_skipping_failed_rows(&mut scope, batch(INSERT, "people", &rows), &control())
        .await;

    assert!(result.is_err());
    assert!(!scope.is_open());
    end_quietly(&guard, &mut scope).await;
}

#[tokio::test]
async fn more_failing_rows_than_the_limit_stop_the_import_with_an_error() {
    let ids: Vec<i64> = (0..=MAX_SKIPPED_ROWS as i64).collect();
    let (conn, _) = BulkConn::open_rejecting(ids);
    let (guard, audit, _) = approved_guard(conn, Uuid::new_v4());
    let total = MAX_SKIPPED_ROWS as usize + 5;
    let mut scope = guard.begin_bulk_insert(request(total as u64)).await.unwrap();
    let rows = rows(total);

    let result = guard
        .execute_bulk_batch_skipping_failed_rows(&mut scope, batch(INSERT, "people", &rows), &control())
        .await;

    let error = result.unwrap_err();
    assert!(matches!(error, DriverError::Query { .. }), "{error:?}");
    assert!(!scope.is_open());
    guard
        .finish_bulk_insert(&mut scope, BulkInsertEnd::Failed(&error))
        .await
        .unwrap();
    let last = terminal(&audit);
    assert_eq!(last.terminal_status, AuditTerminalStatus::Failed);
    assert_eq!(last.rows_skipped, Some(MAX_SKIPPED_ROWS));
}

#[tokio::test]
async fn the_skipping_path_denies_a_batch_for_another_table_before_reaching_the_driver() {
    let (conn, batches) = BulkConn::open_rejecting(vec![]);
    let (guard, _, _) = approved_guard(conn, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(3)).await.unwrap();
    let rows = rows(3);

    let result = guard
        .execute_bulk_batch_skipping_failed_rows(&mut scope, batch(INSERT, "orders", &rows), &control())
        .await;

    assert!(matches!(result, Err(DriverError::PolicyDenied(_))));
    assert!(batches.lock().unwrap().is_empty());
    end_quietly(&guard, &mut scope).await;
}

#[tokio::test]
async fn beginning_a_bulk_insert_parses_the_statement_once() {
    let (connection, _batches) = BulkConn::open(usize::MAX);
    let (guard, _audit, _state) = approved_guard(connection, Uuid::new_v4());
    crate::parsed_sql::counter::reset();
    let mut scope = guard.begin_bulk_insert(request(6)).await.expect("scope");
    assert_eq!(crate::parsed_sql::counter::count(), 1);
    end_quietly(&guard, &mut scope).await;
}

const UPSERT_POSTGRES: &str =
    "INSERT INTO people (id, name) VALUES ($1, $2) ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name";

const UPSERT_MYSQL: &str = "INSERT INTO people (id, name) VALUES (?, ?) ON DUPLICATE KEY UPDATE name = VALUES(name)";

struct CapturingApprovalSink {
    requests: Arc<Mutex<Vec<ApprovalRequest>>>,
}

#[async_trait]
impl ApprovalSink for CapturingApprovalSink {
    async fn request(&self, request: ApprovalRequest) -> ApprovalOutcome {
        self.requests.lock().expect("request lock").push(request);
        ApprovalOutcome::AllowOnce
    }
}

fn guard_for(
    driver_id: &str,
    approval: Arc<dyn ApprovalSink>,
    audit: Arc<SequenceAuditSink>,
) -> (PolicyGuard, Arc<Mutex<Vec<usize>>>) {
    let (connection, batches) = BulkConn::open(usize::MAX);
    let mut ctx = context(
        Principal::human_gui(),
        Environment::Prod,
        PolicyConfig::default(),
        approval,
        audit,
        Arc::new(AuditState::new()),
    );
    ctx.driver_id = driver_id.into();
    (PolicyGuard::new(connection, ctx), batches)
}

fn upsert_request(statement: &str) -> BulkInsertRequest {
    let mut request = request(4);
    request.statement = statement.into();
    request
}

#[tokio::test]
async fn an_upsert_is_accepted_as_one_insert_shape_in_every_supported_dialect() {
    let sqlite = UPSERT_POSTGRES.replace("$1", "?1").replace("$2", "?2");
    for (driver, statement) in [
        ("postgres", UPSERT_POSTGRES.to_owned()),
        ("sqlite", sqlite),
        ("duckdb", UPSERT_POSTGRES.replace("$1", "?").replace("$2", "?")),
        ("mysql", UPSERT_MYSQL.to_owned()),
    ] {
        let audit = Arc::new(SequenceAuditSink::new(vec![]));
        let (guard, batches) = guard_for(driver, Arc::new(AutoApproveSink), audit);
        let mut scope = guard
            .begin_bulk_insert(upsert_request(&statement))
            .await
            .unwrap_or_else(|error| panic!("{driver}: {error}"));
        let rows = rows(2);
        guard
            .execute_bulk_batch(&mut scope, batch(&statement, "people", &rows), &control())
            .await
            .expect("batch");
        guard
            .finish_bulk_insert(&mut scope, BulkInsertEnd::Completed)
            .await
            .expect("finish");
        let statements = if matches!(driver, "duckdb" | "mysql") { 2 } else { 1 };
        assert_eq!(*batches.lock().expect("batch lock"), vec![statements], "{driver}");
    }
}

#[tokio::test]
async fn an_upsert_approval_and_audit_say_existing_rows_may_be_updated() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let approval = Arc::new(CapturingApprovalSink {
        requests: requests.clone(),
    });
    let (guard, _batches) = guard_for("postgres", approval, audit.clone());
    let mut scope = guard
        .begin_bulk_insert(upsert_request(UPSERT_POSTGRES))
        .await
        .expect("scope");
    guard
        .finish_bulk_insert(&mut scope, BulkInsertEnd::Completed)
        .await
        .expect("finish");

    let requests = requests.lock().expect("request lock");
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0]
            .preview
            .as_deref()
            .is_some_and(|text| text.contains("existing rows may change"))
    );
    assert!(requests[0].reason.contains("existing rows may be updated"));
    let events = events(&audit);
    assert!(events.iter().all(|event| event.targets[0].contains("upsert")));
    assert_eq!(events[1].terminal_status, AuditTerminalStatus::Succeeded);
}

#[tokio::test]
async fn a_plain_import_keeps_its_plain_approval_text_and_audit_target() {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let approval = Arc::new(CapturingApprovalSink {
        requests: requests.clone(),
    });
    let (guard, _batches) = guard_for("postgres", approval, audit.clone());
    let mut scope = guard.begin_bulk_insert(request(4)).await.expect("scope");
    end_quietly(&guard, &mut scope).await;

    let requests = requests.lock().expect("request lock");
    assert!(
        requests[0]
            .preview
            .as_deref()
            .is_some_and(|text| !text.contains("existing rows"))
    );
    assert!(
        events(&audit)
            .iter()
            .all(|event| event.targets == vec!["people".to_owned()])
    );
}

#[tokio::test]
async fn an_upsert_that_is_not_approved_is_denied_with_a_terminal_audit_record() {
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let (guard, batches) = guard_for("postgres", Arc::new(DenyApprovalSink), audit.clone());

    let error = guard
        .begin_bulk_insert(upsert_request(UPSERT_POSTGRES))
        .await
        .err()
        .expect("denied");

    assert!(matches!(error, DriverError::PolicyDenied(_)));
    let events = events(&audit);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].terminal_status, AuditTerminalStatus::Denied);
    assert_eq!(events[0].approval_outcome, AuditApprovalOutcome::Denied);
    assert!(batches.lock().expect("batch lock").is_empty());
}

#[tokio::test]
async fn statements_other_than_one_insert_are_still_refused_for_an_import() {
    for statement in [
        "MERGE INTO people AS t USING staging AS s ON t.id = s.id WHEN MATCHED THEN UPDATE SET name = s.name",
        "UPDATE people SET name = $2 WHERE id = $1",
        "INSERT INTO people (id, name) VALUES ($1, $2) ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name; DELETE FROM people",
        "INSERT INTO people (id, name) SELECT id, name FROM staging; DROP TABLE people",
    ] {
        let audit = Arc::new(SequenceAuditSink::new(vec![]));
        let (guard, batches) = guard_for("postgres", Arc::new(AutoApproveSink), audit);
        let result = guard.begin_bulk_insert(upsert_request(statement)).await;
        assert!(matches!(result, Err(DriverError::PolicyDenied(_))), "{statement}");
        assert!(batches.lock().expect("batch lock").is_empty());
    }
}

#[tokio::test]
async fn a_rejected_multi_row_batch_is_retried_row_by_row_so_the_error_names_the_row() {
    let (connection, batches) = BulkConn::open_rejecting_multi_row();
    let (guard, _audit, _state) = approved_guard(connection, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(3)).await.expect("scope");
    let rows = rows(3);

    let written = guard
        .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control())
        .await
        .expect("the per-row retry is accepted");

    assert_eq!(written, 3);
    assert_eq!(
        *batches.lock().expect("batch lock"),
        vec![3],
        "three statements after the retry"
    );
    end_quietly(&guard, &mut scope).await;
}

#[tokio::test]
async fn an_import_batch_does_not_get_the_read_deadline() {
    let (connection, started) = BulkConn::open_slow();
    let (guard, _audit, _state) = approved_guard(connection, Uuid::new_v4());
    let mut scope = guard.begin_bulk_insert(request(3)).await.expect("scope");
    let rows = rows(2);
    let token = CancellationToken::new();
    let control = OperationControl::new(
        token.clone(),
        Some(tokio::time::Instant::now() + Duration::from_millis(20)),
    );
    let batch_run = tokio::spawn(async move {
        guard
            .execute_bulk_batch(&mut scope, batch(INSERT, "people", &rows), &control)
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("batch dispatched");
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        !batch_run.is_finished(),
        "an import batch must outlive the read deadline"
    );
    token.cancel();
    let outcome = batch_run.await.expect("batch task");
    assert!(
        matches!(outcome, Err(DriverError::Cancelled)),
        "Stop still cancels an import batch: {outcome:?}"
    );
}

#[tokio::test]
async fn document_import_requires_approval_and_records_terminal_audit() {
    use bookie_core::import::DocumentField;
    let (connection, calls) = BulkConn::open(usize::MAX);
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let mut ctx = context(
        Principal::human_gui(),
        Environment::Prod,
        PolicyConfig::default(),
        Arc::new(DenyApprovalSink),
        audit.clone(),
        Arc::new(AuditState::new()),
    );
    ctx.driver_id = "mongodb".into();
    let denied = PolicyGuard::new(connection.clone(), ctx.clone());
    let rows = vec![vec![DocumentField {
        name: "value",
        value: Some("private"),
    }]];
    assert!(matches!(
        denied
            .insert_documents_for_target("accounts", "items", &rows, &control())
            .await,
        Err(DriverError::PolicyDenied(_))
    ));
    assert!(calls.lock().unwrap().is_empty());
    ctx.approval = Arc::new(AutoApproveSink);
    let allowed = PolicyGuard::new(connection, ctx);
    assert_eq!(
        allowed
            .insert_documents_for_target("accounts", "items", &rows, &control())
            .await
            .unwrap(),
        1
    );
    assert_eq!(*calls.lock().unwrap(), vec![1]);
    let recorded = events(&audit);
    assert!(recorded.iter().any(|e| e.phase == AuditRecordPhase::Intent));
    assert!(
        recorded
            .iter()
            .all(|event| event.targets.len() == 1 && event.targets[0] == "accounts.items")
    );
    assert!(
        recorded
            .iter()
            .any(|e| e.phase == AuditRecordPhase::Outcome && e.terminal_status == AuditTerminalStatus::Succeeded)
    );
    assert!(!format!("{recorded:?}").contains("private"));
}

#[tokio::test]
async fn document_import_audits_the_confirmed_prefix_on_partial_failure() {
    use bookie_core::import::DocumentField;
    let (connection, _) = BulkConn::open_failing_with(1, || DriverError::PartiallyApplied {
        statement_index: 1,
        source: Box::new(query_error()),
    });
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let mut ctx = context(
        Principal::human_gui(),
        Environment::Prod,
        PolicyConfig::default(),
        Arc::new(AutoApproveSink),
        audit.clone(),
        Arc::new(AuditState::new()),
    );
    ctx.driver_id = "mongodb".into();
    let guard = PolicyGuard::new(connection, ctx);
    let rows = [
        vec![DocumentField {
            name: "value",
            value: Some("first"),
        }],
        vec![DocumentField {
            name: "value",
            value: Some("second"),
        }],
    ];
    assert!(matches!(
        guard
            .insert_documents_for_target("accounts", "items", &rows, &control())
            .await,
        Err(DriverError::PartiallyApplied { statement_index: 1, .. })
    ));
    let outcome = events(&audit)
        .into_iter()
        .find(|event| event.phase == AuditRecordPhase::Outcome)
        .expect("terminal audit outcome");
    assert_eq!(outcome.terminal_status, AuditTerminalStatus::Failed);
    assert_eq!(outcome.rows_affected, Some(1));
    assert!(outcome.targets.len() == 1 && outcome.targets[0] == "accounts.items");
}

#[tokio::test]
async fn document_import_rejects_reused_grants_and_failed_audit_before_dispatch() {
    use bookie_core::import::DocumentField;
    let (connection, calls) = BulkConn::open(usize::MAX);
    let rows = vec![vec![DocumentField {
        name: "value",
        value: Some("private"),
    }]];
    let approvals = Arc::new(SequenceApprovalSink {
        calls: Arc::new(AtomicUsize::new(0)),
        outcomes: Mutex::new(vec![ApprovalOutcome::UsedGrant]),
    });
    let mut ctx = context(
        Principal::human_gui(),
        Environment::Prod,
        PolicyConfig::default(),
        approvals,
        Arc::new(SequenceAuditSink::new(vec![])),
        Arc::new(AuditState::new()),
    );
    ctx.driver_id = "mongodb".into();
    let guard = PolicyGuard::new(connection.clone(), ctx.clone());
    assert!(matches!(
        guard.insert_text_documents_controlled("items", &rows, &control()).await,
        Err(DriverError::PolicyDenied(_))
    ));
    ctx.approval = Arc::new(AutoApproveSink);
    ctx.audit = Arc::new(SequenceAuditSink::new(vec![AuditRecordPhase::Intent]));
    let guard = PolicyGuard::new(connection, ctx);
    assert!(matches!(
        guard.insert_text_documents_controlled("items", &rows, &control()).await,
        Err(DriverError::PolicyDenied(_))
    ));
    assert!(calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn document_import_unknown_outcome_blocks_later_writes() {
    use bookie_core::import::DocumentField;
    let (connection, calls) = BulkConn::open_failing_with(1, || DriverError::OperationOutcomeUnknown {
        source: Box::new(DriverError::TimedOut),
    });
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let state = Arc::new(AuditState::new());
    let mut ctx = context(
        Principal::human_gui(),
        Environment::Prod,
        PolicyConfig::default(),
        Arc::new(AutoApproveSink),
        audit.clone(),
        state.clone(),
    );
    ctx.driver_id = "mongodb".into();
    let guard = PolicyGuard::new(connection, ctx);
    let rows = vec![vec![DocumentField {
        name: "value",
        value: Some("x"),
    }]];
    assert!(matches!(
        guard.insert_text_documents_controlled("items", &rows, &control()).await,
        Err(DriverError::OperationOutcomeUnknown { .. })
    ));
    assert!(state.governed_writes_disabled());
    assert!(calls.lock().unwrap().is_empty());
    assert!(
        events(&audit)
            .iter()
            .any(|e| e.phase == AuditRecordPhase::Outcome && e.terminal_status == AuditTerminalStatus::Unknown)
    );
}

#[tokio::test]
async fn key_value_import_requires_approval_and_records_confirmed_partial_count() {
    use bookie_core::import::KeyValueItem;
    fn partial() -> DriverError {
        DriverError::PartiallyApplied {
            statement_index: 1,
            source: Box::new(DriverError::query("already exists")),
        }
    }
    let (connection, calls) = BulkConn::open_failing_with(1, partial);
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let mut ctx = context(
        Principal::human_gui(),
        Environment::Prod,
        PolicyConfig::default(),
        Arc::new(DenyApprovalSink),
        audit.clone(),
        Arc::new(AuditState::new()),
    );
    ctx.driver_id = "redis".into();
    let items = [
        KeyValueItem {
            key: b"one",
            value: b"private",
        },
        KeyValueItem {
            key: b"two",
            value: b"private",
        },
    ];
    let denied = PolicyGuard::new(connection.clone(), ctx.clone());
    assert!(matches!(
        denied.insert_key_values_controlled("db0", &items, &control()).await,
        Err(DriverError::PolicyDenied(_))
    ));
    assert!(calls.lock().unwrap().is_empty());
    assert!(
        events(&audit)
            .iter()
            .any(|e| e.phase == AuditRecordPhase::Outcome && e.terminal_status == AuditTerminalStatus::Denied)
    );
    ctx.approval = Arc::new(AutoApproveSink);
    let allowed = PolicyGuard::new(connection, ctx);
    assert!(matches!(
        allowed.insert_key_values_controlled("db0", &items, &control()).await,
        Err(DriverError::PartiallyApplied { statement_index: 1, .. })
    ));
    let recorded = events(&audit);
    assert!(recorded.iter().any(|e| e.phase == AuditRecordPhase::Outcome
        && e.terminal_status == AuditTerminalStatus::Failed
        && e.rows_affected == Some(1)));
    assert!(!format!("{recorded:?}").contains("private"));
}

#[tokio::test]
async fn key_value_import_unknown_after_partial_write_locks_out_writes() {
    use bookie_core::import::KeyValueItem;
    fn partial_unknown() -> DriverError {
        DriverError::PartiallyApplied {
            statement_index: 1,
            source: Box::new(DriverError::OperationOutcomeUnknown {
                source: Box::new(DriverError::TimedOut),
            }),
        }
    }
    let (connection, _) = BulkConn::open_failing_with(1, partial_unknown);
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let state = Arc::new(AuditState::new());
    let mut ctx = context(
        Principal::human_gui(),
        Environment::Prod,
        PolicyConfig::default(),
        Arc::new(AutoApproveSink),
        audit.clone(),
        state.clone(),
    );
    ctx.driver_id = "redis".into();
    let guard = PolicyGuard::new(connection, ctx);
    let items = [
        KeyValueItem {
            key: b"one",
            value: b"first",
        },
        KeyValueItem {
            key: b"two",
            value: b"second",
        },
    ];
    assert!(matches!(
        guard.insert_key_values_controlled("db0", &items, &control()).await,
        Err(DriverError::PartiallyApplied { .. })
    ));
    assert!(state.governed_writes_disabled());
    assert!(events(&audit).iter().any(|e| e.phase == AuditRecordPhase::Outcome
        && e.terminal_status == AuditTerminalStatus::Unknown
        && e.rows_affected == Some(1)));
}

#[tokio::test]
async fn key_value_import_stops_if_audit_intent_fails() {
    use bookie_core::import::KeyValueItem;
    let (connection, calls) = BulkConn::open(usize::MAX);
    let audit = Arc::new(SequenceAuditSink::new(vec![AuditRecordPhase::Intent]));
    let mut ctx = context(
        Principal::human_gui(),
        Environment::Prod,
        PolicyConfig::default(),
        Arc::new(AutoApproveSink),
        audit,
        Arc::new(AuditState::new()),
    );
    ctx.driver_id = "redis".into();
    let guard = PolicyGuard::new(connection, ctx);
    let items = [KeyValueItem {
        key: b"one",
        value: b"first",
    }];
    assert!(matches!(
        guard.insert_key_values_controlled("db0", &items, &control()).await,
        Err(DriverError::PolicyDenied(_))
    ));
    assert!(calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn invalid_redis_partial_count_blocks_further_writes() {
    use bookie_core::import::KeyValueItem;
    fn invalid_count() -> DriverError {
        DriverError::PartiallyApplied {
            statement_index: 2,
            source: Box::new(DriverError::query("conflict")),
        }
    }
    let (connection, _) = BulkConn::open_failing_with(1, invalid_count);
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let state = Arc::new(AuditState::new());
    let mut ctx = context(
        Principal::human_gui(),
        Environment::Prod,
        PolicyConfig::default(),
        Arc::new(AutoApproveSink),
        audit.clone(),
        state.clone(),
    );
    ctx.driver_id = "redis".into();
    let guard = PolicyGuard::new(connection, ctx);
    let items = [KeyValueItem {
        key: b"one",
        value: b"value",
    }];
    assert!(matches!(
        guard.insert_key_values_controlled("db0", &items, &control()).await,
        Err(DriverError::OperationOutcomeUnknown { .. })
    ));
    assert!(state.governed_writes_disabled());
    assert!(events(&audit).iter().any(|e| e.phase == AuditRecordPhase::Outcome
        && e.terminal_status == AuditTerminalStatus::Unknown
        && e.rows_affected.is_none()));
}

#[tokio::test]
async fn cancelling_redis_import_during_approval_records_cancellation() {
    use bookie_core::import::KeyValueItem;
    struct WaitingApproval(Arc<Notify>);
    #[async_trait]
    impl ApprovalSink for WaitingApproval {
        async fn request(&self, _: ApprovalRequest) -> ApprovalOutcome {
            self.0.notify_one();
            std::future::pending().await
        }
    }
    let (connection, calls) = BulkConn::open(usize::MAX);
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let started = Arc::new(Notify::new());
    let mut ctx = context(
        Principal::human_gui(),
        Environment::Prod,
        PolicyConfig::default(),
        Arc::new(WaitingApproval(started.clone())),
        audit.clone(),
        Arc::new(AuditState::new()),
    );
    ctx.driver_id = "redis".into();
    let guard = PolicyGuard::new(connection, ctx);
    let token = CancellationToken::new();
    let control = OperationControl::new(token.clone(), None);
    let task = tokio::spawn(async move {
        let items = [KeyValueItem {
            key: b"one",
            value: b"private",
        }];
        guard.insert_key_values_controlled("db0", &items, &control).await
    });
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    token.cancel();
    assert!(matches!(task.await.unwrap(), Err(DriverError::Cancelled)));
    assert!(calls.lock().unwrap().is_empty());
    assert!(
        events(&audit)
            .iter()
            .any(|e| e.phase == AuditRecordPhase::Outcome && e.terminal_status == AuditTerminalStatus::Cancelled)
    );
}
