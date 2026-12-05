use super::*;

use bookie_core::{
    CatalogObject, CatalogObjectKind, ColumnInfo, ForeignKeyInfo, InboundForeignKeyInfo, IndexInfo,
    ObjectWriteCapabilities, TableInfo,
};

type ExclusionScopes = Arc<std::sync::Mutex<Vec<(String, Vec<String>)>>>;

struct FakeTx {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl Transaction for FakeTx {
    async fn query(&mut self, _: &str) -> Result<QueryResult, DriverError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(empty_result())
    }
    async fn query_params(&mut self, _: &str, _: &[Value]) -> Result<QueryResult, DriverError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(empty_result())
    }
    async fn execute(&mut self, _: &str) -> Result<ExecResult, DriverError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ExecResult { rows_affected: 1 })
    }
    async fn execute_params(&mut self, _: &str, _: &[Value]) -> Result<ExecResult, DriverError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ExecResult { rows_affected: 1 })
    }
    async fn commit(self: Box<Self>) -> Result<(), DriverError> {
        self.calls.fetch_add(100, Ordering::SeqCst);
        Ok(())
    }
    async fn rollback(self: Box<Self>) -> Result<(), DriverError> {
        self.calls.fetch_add(1000, Ordering::SeqCst);
        Ok(())
    }
}

struct CatalogConn {
    calls: Arc<AtomicUsize>,
    bounded_calls: Arc<AtomicUsize>,
    unbounded_query_calls: Arc<AtomicUsize>,
    fail: bool,
    exclusion_scopes: ExclusionScopes,
    query_rows_affected: Option<u64>,
    transaction_error: Arc<std::sync::Mutex<Option<DriverError>>>,
}

impl CatalogConn {
    fn answer<T>(&self, value: T) -> Result<T, DriverError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            Err(DriverError::Disconnected)
        } else {
            Ok(value)
        }
    }

    fn transaction_answer<T>(&self, value: T) -> Result<T, DriverError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(error) = self.transaction_error.lock().expect("transaction error").take() {
            return Err(error);
        }
        if self.fail {
            return Err(DriverError::Disconnected);
        }
        Ok(value)
    }
}

fn table() -> TableInfo {
    TableInfo {
        schema: Some("public".into()),
        name: "t".into(),
    }
}

#[async_trait]
impl Connection for CatalogConn {
    async fn list_databases(&self) -> Result<Vec<String>, DriverError> {
        self.answer(vec!["db".into()])
    }
    async fn list_databases_bounded_controlled(
        &self,
        _: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<String>, DriverError> {
        self.answer(bookie_core::CatalogListing {
            items: vec!["db".into()],
            truncated: true,
        })
    }
    async fn list_collations(&self) -> Result<Vec<bookie_core::CollationInfo>, DriverError> {
        self.answer(Vec::new())
    }
    async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError> {
        self.answer(vec![table()])
    }
    async fn list_tables_bounded_controlled(
        &self,
        _: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        self.answer(bookie_core::CatalogListing {
            items: vec![table()],
            truncated: true,
        })
    }
    async fn list_tables_for_schema_bounded_controlled(
        &self,
        _: &str,
        _: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        self.answer(bookie_core::CatalogListing {
            items: vec![table()],
            truncated: true,
        })
    }
    async fn list_views_excluding_bounded_controlled(
        &self,
        _: &[String],
        _: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        self.answer(bookie_core::CatalogListing {
            items: vec![table()],
            truncated: true,
        })
    }
    async fn list_tables_excluding(&self, schemas: &[String]) -> Result<Vec<TableInfo>, DriverError> {
        self.record_exclusion("tables", schemas);
        self.answer(vec![table()])
    }
    async fn list_views(&self) -> Result<Vec<TableInfo>, DriverError> {
        self.answer(vec![table()])
    }
    async fn list_views_excluding(&self, schemas: &[String]) -> Result<Vec<TableInfo>, DriverError> {
        self.record_exclusion("views", schemas);
        self.answer(vec![table()])
    }
    async fn list_objects(&self, _: CatalogObjectKind, _: Option<&str>) -> Result<Vec<CatalogObject>, DriverError> {
        self.answer(Vec::new())
    }
    async fn list_objects_excluding(
        &self,
        _: CatalogObjectKind,
        _: Option<&str>,
        schemas: &[String],
    ) -> Result<Vec<CatalogObject>, DriverError> {
        self.record_exclusion("objects", schemas);
        self.answer(Vec::new())
    }
    async fn trigger_definition(&self, _: Option<&str>, _: &str, _: &str) -> Result<Option<String>, DriverError> {
        self.answer(Some("CREATE TRIGGER t BEFORE INSERT ON orders secret_marker".into()))
    }
    async fn view_definition(&self, _: Option<&str>, _: &str) -> Result<Option<String>, DriverError> {
        self.answer(Some("CREATE VIEW v AS SELECT 'secret_marker'".into()))
    }
    async fn routine_definition(
        &self,
        routine: &bookie_core::RoutineRef,
    ) -> Result<bookie_core::RoutineLookup, DriverError> {
        self.answer(bookie_core::RoutineLookup::Found(bookie_core::RoutineDefinition {
            schema: routine.schema.clone(),
            name: routine.name.clone(),
            kind: "function".into(),
            identity_arguments: String::new(),
            definition: ROUTINE_BODY.into(),
            total_bytes: None,
            truncated: false,
        }))
    }
    async fn fetch_columns(&self, _: Option<&str>, _: &str) -> Result<Vec<ColumnInfo>, DriverError> {
        self.answer(Vec::new())
    }
    async fn fetch_rows(&self, _: Option<&str>, _: &str, _: u64, _: u64) -> Result<QueryResult, DriverError> {
        self.answer(empty_result())
    }
    async fn fetch_indexes(&self, _: Option<&str>, _: &str) -> Result<Vec<IndexInfo>, DriverError> {
        self.answer(Vec::new())
    }
    async fn fetch_foreign_keys(&self, _: Option<&str>, _: &str) -> Result<Vec<ForeignKeyInfo>, DriverError> {
        self.answer(Vec::new())
    }
    async fn fetch_inbound_foreign_keys(
        &self,
        _: Option<&str>,
        _: &str,
    ) -> Result<Vec<InboundForeignKeyInfo>, DriverError> {
        self.answer(Vec::new())
    }
    async fn fetch_table_write_capabilities(
        &self,
        _: Option<&str>,
        _: &str,
    ) -> Result<ObjectWriteCapabilities, DriverError> {
        self.answer(ObjectWriteCapabilities::unknown())
    }
    async fn fetch_enum_labels(&self, _: &str, _: &str) -> Result<Vec<String>, DriverError> {
        self.answer(vec!["a".into()])
    }
    async fn query(&self, _: &str) -> Result<QueryResult, DriverError> {
        self.answer(empty_result())
    }
    async fn query_params(&self, _: &str, _: &[Value]) -> Result<QueryResult, DriverError> {
        self.answer(empty_result())
    }
    async fn query_result_sets_controlled(
        &self,
        _: &str,
        _: &[Value],
        _: &OperationControl,
    ) -> Result<bookie_core::QueryResultBatch, DriverError> {
        self.unbounded_query_calls.fetch_add(1, Ordering::SeqCst);
        let result = QueryResult {
            columns: Vec::new(),
            rows: vec![vec![Value::Int(1)]].into(),
            truncated: false,
        };
        self.answer(bookie_core::QueryResultBatch::single(result).with_rows_affected(self.query_rows_affected))
    }
    async fn query_result_sets_bounded_controlled(
        &self,
        _: &str,
        _: &[Value],
        max_rows: usize,
        max_bytes: usize,
        _: &OperationControl,
    ) -> Result<bookie_core::QueryResultBatch, DriverError> {
        assert_eq!((max_rows, max_bytes), (3, 128));
        self.bounded_calls.fetch_add(1, Ordering::SeqCst);
        self.answer(bookie_core::QueryResultBatch::single(empty_result()))
    }
    async fn execute(&self, _: &str) -> Result<ExecResult, DriverError> {
        self.answer(ExecResult { rows_affected: 0 })
    }
    async fn execute_in_transaction_checked(
        &self,
        _: &[(String, Vec<Value>)],
        _: &[usize],
    ) -> Result<Vec<u64>, DriverError> {
        self.transaction_answer(Vec::new())
    }
    async fn execute_in_transaction_checked_controlled(
        &self,
        _: &[(String, Vec<Value>)],
        _: &[usize],
        _: &OperationControl,
    ) -> Result<Vec<u64>, DriverError> {
        self.transaction_answer(Vec::new())
    }
    async fn execute_in_transaction_checked_with_messages_controlled(
        &self,
        _: &[(String, Vec<Value>)],
        _: &[usize],
        _: &OperationControl,
    ) -> Result<bookie_core::TransactionExecResult, DriverError> {
        let mut messages = bookie_core::ServerMessages::default();
        messages.push(bookie_core::ServerMessage::new(
            bookie_core::MessageSeverity::Notice,
            None,
            "saved",
        ));
        self.transaction_answer(bookie_core::TransactionExecResult {
            rows_affected: vec![1],
            messages,
        })
    }
    async fn execute_params(&self, _: &str, _: &[Value]) -> Result<ExecResult, DriverError> {
        self.answer(ExecResult { rows_affected: 0 })
    }
    async fn execute_in_transaction(&self, _: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError> {
        self.transaction_answer(Vec::new())
    }
    async fn server_version(&self) -> Result<Option<String>, DriverError> {
        self.answer(Some("18.0".into()))
    }
    async fn begin(&self) -> Result<Box<dyn Transaction>, DriverError> {
        Ok(Box::new(FakeTx {
            calls: self.calls.clone(),
        }))
    }
    async fn ping(&self) -> Result<(), DriverError> {
        self.answer(())
    }
    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

const ROUTINE_BODY: &str = "CREATE FUNCTION f() AS 'SELECT secret_marker'";

fn routine_ref() -> bookie_core::RoutineRef {
    bookie_core::RoutineRef {
        schema: "public".into(),
        name: "f".into(),
        identity_arguments: Some("a integer".into()),
    }
}

impl CatalogConn {
    fn record_exclusion(&self, kind: &str, schemas: &[String]) {
        self.exclusion_scopes
            .lock()
            .expect("exclusion scope lock")
            .push((kind.to_string(), schemas.to_vec()));
    }
}

fn catalog_guard(fail: bool) -> (PolicyGuard, Arc<AtomicUsize>, Arc<SequenceAuditSink>) {
    catalog_guard_with(fail, vec![])
}

fn catalog_guard_with(
    fail: bool,
    audit_failures: Vec<AuditRecordPhase>,
) -> (PolicyGuard, Arc<AtomicUsize>, Arc<SequenceAuditSink>) {
    catalog_guard_with_query_rows_affected(fail, audit_failures, None)
}

fn catalog_guard_with_query_rows_affected(
    fail: bool,
    audit_failures: Vec<AuditRecordPhase>,
    query_rows_affected: Option<u64>,
) -> (PolicyGuard, Arc<AtomicUsize>, Arc<SequenceAuditSink>) {
    catalog_guard_with_transaction_error(fail, audit_failures, query_rows_affected, None)
}

fn catalog_guard_with_transaction_error(
    fail: bool,
    audit_failures: Vec<AuditRecordPhase>,
    query_rows_affected: Option<u64>,
    transaction_error: Option<DriverError>,
) -> (PolicyGuard, Arc<AtomicUsize>, Arc<SequenceAuditSink>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let audit = Arc::new(SequenceAuditSink::new(audit_failures));
    let guard = PolicyGuard::new(
        Arc::new(CatalogConn {
            calls: calls.clone(),
            bounded_calls: Arc::new(AtomicUsize::new(0)),
            unbounded_query_calls: Arc::new(AtomicUsize::new(0)),
            fail,
            exclusion_scopes: Arc::new(std::sync::Mutex::new(Vec::new())),
            query_rows_affected,
            transaction_error: Arc::new(std::sync::Mutex::new(transaction_error)),
        }),
        context(
            Principal::human_gui(),
            Environment::Prod,
            PolicyConfig::default(),
            Arc::new(AutoApproveSink),
            audit.clone(),
            Arc::new(AuditState::new()),
        ),
    );
    (guard, calls, audit)
}

fn catalog_guard_with_scopes(exclusion_scopes: ExclusionScopes) -> PolicyGuard {
    PolicyGuard::new(
        Arc::new(CatalogConn {
            calls: Arc::new(AtomicUsize::new(0)),
            bounded_calls: Arc::new(AtomicUsize::new(0)),
            unbounded_query_calls: Arc::new(AtomicUsize::new(0)),
            fail: false,
            exclusion_scopes,
            query_rows_affected: None,
            transaction_error: Arc::new(std::sync::Mutex::new(None)),
        }),
        context(
            Principal::human_gui(),
            Environment::Prod,
            PolicyConfig::default(),
            Arc::new(AutoApproveSink),
            Arc::new(SequenceAuditSink::new(vec![])),
            Arc::new(AuditState::new()),
        ),
    )
}

async fn run_every_read(guard: &PolicyGuard, control: Option<&OperationControl>) -> Vec<Result<(), DriverError>> {
    let schema = Some("public");
    let kind = CatalogObjectKind::ALL[0];
    let routine = routine_ref();
    macro_rules! read {
        ($plain:expr, $controlled:expr) => {
            match control {
                Some(control) => $controlled(control).await.map(|_| ()),
                None => $plain.await.map(|_| ()),
            }
        };
    }
    vec![
        read!(guard.list_databases(), |c| guard.list_databases_controlled(c)),
        read!(guard.list_collations(), |c| guard.list_collations_controlled(c)),
        read!(guard.list_tables(), |c| guard.list_tables_controlled(c)),
        read!(guard.list_tables_excluding(&[]), |c| guard
            .list_tables_excluding_controlled(&[], c)),
        read!(guard.list_views(), |c| guard.list_views_controlled(c)),
        read!(guard.list_views_excluding(&[]), |c| guard
            .list_views_excluding_controlled(&[], c)),
        read!(guard.list_objects(kind, schema), |c| guard
            .list_objects_controlled(kind, schema, c)),
        read!(guard.list_objects_excluding(kind, schema, &[]), |c| guard
            .list_objects_excluding_controlled(kind, schema, &[], c)),
        read!(guard.routine_definition(&routine), |c| guard
            .routine_definition_controlled(&routine, c)),
        read!(guard.trigger_definition(schema, "t", "tr"), |c| guard
            .trigger_definition_controlled(schema, "t", "tr", c)),
        read!(guard.view_definition(schema, "v"), |c| guard
            .view_definition_controlled(schema, "v", c)),
        read!(guard.fetch_columns(schema, "t"), |c| guard
            .fetch_columns_controlled(schema, "t", c)),
        read!(guard.fetch_rows(schema, "t", 0, 10), |c| guard
            .fetch_rows_controlled(schema, "t", 0, 10, c)),
        read!(guard.fetch_rows_with_columns(schema, "t", 0, 10, &[]), |c| guard
            .fetch_rows_with_columns_controlled(schema, "t", 0, 10, &[], c)),
        read!(guard.fetch_indexes(schema, "t"), |c| guard
            .fetch_indexes_controlled(schema, "t", c)),
        read!(guard.fetch_foreign_keys(schema, "t"), |c| guard
            .fetch_foreign_keys_controlled(schema, "t", c)),
        read!(guard.fetch_inbound_foreign_keys(schema, "t"), |c| guard
            .fetch_inbound_foreign_keys_controlled(schema, "t", c)),
        read!(guard.fetch_table_write_capabilities(schema, "t"), |c| guard
            .fetch_table_write_capabilities_controlled(schema, "t", c)),
        read!(guard.server_version(), |c| guard.server_version_controlled(c)),
        read!(guard.fetch_enum_labels("public", "mood"), |c| guard
            .fetch_enum_labels_controlled("public", "mood", c)),
        guard.server_version().await.map(|_| ()),
        guard.ping().await,
    ]
}

#[tokio::test]
async fn guarded_bounded_catalog_preserves_truncation() {
    let (guard, _, _) = catalog_guard(false);
    let control = OperationControl::with_timeout(Duration::from_secs(30));
    let databases = guard.list_databases_bounded_controlled(&control).await.unwrap();
    assert_eq!(databases.items, vec!["db".to_string()]);
    assert!(databases.truncated);
    let listing = guard.list_tables_bounded_controlled(&control).await.unwrap();
    assert_eq!(listing.items, vec![table()]);
    assert!(listing.truncated);
    assert!(
        guard
            .list_tables_for_schema_bounded_controlled("public", &control)
            .await
            .unwrap()
            .truncated
    );
    let views = guard
        .list_views_excluding_bounded_controlled(&[], &control)
        .await
        .unwrap();
    assert_eq!(views.items, vec![table()]);
    assert!(views.truncated);
}

#[tokio::test]
async fn guarded_catalog_exclusions_reach_the_driver_with_the_requested_schema_names() {
    let exclusion_scopes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let guard = catalog_guard_with_scopes(exclusion_scopes.clone());
    let hidden = ["private".to_string()];
    let control = OperationControl::with_timeout(Duration::from_secs(30));
    let kind = CatalogObjectKind::Routine;

    guard.list_tables_excluding(&hidden).await.unwrap();
    guard.list_tables_excluding_controlled(&hidden, &control).await.unwrap();
    guard.list_views_excluding(&hidden).await.unwrap();
    guard.list_views_excluding_controlled(&hidden, &control).await.unwrap();
    guard
        .list_objects_excluding(kind, Some("public"), &hidden)
        .await
        .unwrap();
    guard
        .list_objects_excluding_controlled(kind, Some("public"), &hidden, &control)
        .await
        .unwrap();

    let observed = exclusion_scopes.lock().expect("exclusion scope lock").clone();
    assert_eq!(
        observed,
        [
            ("tables".to_string(), hidden.to_vec()),
            ("tables".to_string(), hidden.to_vec()),
            ("views".to_string(), hidden.to_vec()),
            ("views".to_string(), hidden.to_vec()),
            ("objects".to_string(), hidden.to_vec()),
            ("objects".to_string(), hidden.to_vec()),
        ]
    );
}

#[tokio::test]
async fn every_guarded_read_reaches_the_driver_once_and_is_audited() {
    for controlled in [false, true] {
        let (guard, calls, audit) = catalog_guard(false);
        let control = OperationControl::with_timeout(Duration::from_secs(30));
        let outcomes = run_every_read(&guard, controlled.then_some(&control)).await;
        assert!(
            outcomes.iter().all(Result::is_ok),
            "controlled={controlled}: {outcomes:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), outcomes.len(), "one driver call per read");
        let events = audit.events.lock().expect("events").len();
        assert!(
            events >= 8,
            "controlled={controlled}: {events} audit events for {} reads",
            outcomes.len()
        );
    }
}

#[tokio::test]
async fn a_cancelled_control_stops_every_controlled_read_before_it_reaches_the_driver() {
    let (guard, calls, _audit) = catalog_guard(false);
    let control = OperationControl::with_timeout(Duration::from_secs(30));
    control.cancellation_token().cancel();
    let outcomes = run_every_read(&guard, Some(&control)).await;
    let controlled_outcomes = &outcomes[..outcomes.len() - 2];
    assert!(
        controlled_outcomes
            .iter()
            .all(|outcome| matches!(outcome, Err(DriverError::Cancelled))),
        "{controlled_outcomes:?}"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "only server_version and ping are not controlled"
    );
}

#[tokio::test]
async fn a_driver_failure_on_any_read_is_returned_unchanged_and_audited() {
    let (guard, calls, audit) = catalog_guard(true);
    let outcomes = run_every_read(&guard, None).await;
    assert!(
        outcomes
            .iter()
            .all(|outcome| matches!(outcome, Err(DriverError::Disconnected))),
        "{outcomes:?}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), outcomes.len());
    assert!(!audit.events.lock().expect("events").is_empty());
}

fn control() -> OperationControl {
    OperationControl::with_timeout(Duration::from_secs(30))
}

#[tokio::test]
async fn every_read_statement_form_reaches_the_driver() {
    let (guard, calls, _audit) = catalog_guard(false);
    let control = control();
    let one = Value::Int(1);
    guard.query("SELECT 1").await.unwrap();
    guard.query_controlled("SELECT 1", &control).await.unwrap();
    guard
        .query_params("SELECT $1", std::slice::from_ref(&one))
        .await
        .unwrap();
    guard
        .query_params_controlled("SELECT $1", std::slice::from_ref(&one), &control)
        .await
        .unwrap();
    guard
        .query_result_sets_controlled("SELECT 1", &[], &control)
        .await
        .unwrap();
    guard
        .query_result_sets_controlled("SELECT $1", std::slice::from_ref(&one), &control)
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 6, "one driver call per read form");
}

#[tokio::test]
async fn bounded_queries_are_authorized_and_writes_never_reach_the_driver() {
    let calls = Arc::new(AtomicUsize::new(0));
    let bounded_calls = Arc::new(AtomicUsize::new(0));
    let unbounded_query_calls = Arc::new(AtomicUsize::new(0));
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let guard = PolicyGuard::new(
        Arc::new(CatalogConn {
            calls: calls.clone(),
            bounded_calls: bounded_calls.clone(),
            unbounded_query_calls: unbounded_query_calls.clone(),
            fail: false,
            exclusion_scopes: Arc::new(std::sync::Mutex::new(Vec::new())),
            query_rows_affected: None,
            transaction_error: Arc::new(std::sync::Mutex::new(None)),
        }),
        context(
            Principal::human_gui(),
            Environment::Prod,
            PolicyConfig::default(),
            Arc::new(AutoApproveSink),
            audit.clone(),
            Arc::new(AuditState::new()),
        ),
    );
    guard
        .query_result_sets_bounded_controlled("SELECT 1", &[], 3, 128, &control())
        .await
        .unwrap();
    assert_eq!(bounded_calls.load(Ordering::SeqCst), 1);
    assert_eq!(unbounded_query_calls.load(Ordering::SeqCst), 0);
    let before = audit.events.lock().expect("events").len();
    assert!(
        guard
            .query_result_sets_bounded_controlled("DELETE FROM t", &[], 3, 128, &control())
            .await
            .is_err()
    );
    assert_eq!(
        bounded_calls.load(Ordering::SeqCst),
        1,
        "only the bounded read was dispatched"
    );
    assert_eq!(unbounded_query_calls.load(Ordering::SeqCst), 0);
    assert!(audit.events.lock().expect("events").len() > before);
}

#[tokio::test]
async fn every_write_statement_form_reaches_the_driver_and_is_audited() {
    let (guard, calls, audit) = catalog_guard(false);
    let control = control();
    let one = Value::Int(1);
    guard.execute("INSERT INTO t VALUES (1)").await.unwrap();
    guard
        .execute_controlled("INSERT INTO t VALUES (2)", &control)
        .await
        .unwrap();
    guard
        .execute_params("INSERT INTO t VALUES ($1)", std::slice::from_ref(&one))
        .await
        .unwrap();
    guard
        .execute_params_controlled("INSERT INTO t VALUES ($1)", std::slice::from_ref(&one), &control)
        .await
        .unwrap();
    guard.query("INSERT INTO t VALUES (3) RETURNING id").await.unwrap();
    guard
        .query_params("INSERT INTO t VALUES ($1) RETURNING id", std::slice::from_ref(&one))
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 6, "one driver call per write form");
    let events = audit.events.lock().expect("events");
    let intents = |class: AuditOperationClass| {
        events
            .iter()
            .filter(|event| event.phase == AuditRecordPhase::Intent && event.operation_class == class)
            .count()
    };
    assert_eq!(
        intents(AuditOperationClass::Mutation),
        6,
        "six writes, each with an intent record"
    );
    assert_eq!(events.len(), 12, "every write has an intent and an outcome record");
}

#[tokio::test]
async fn transaction_batches_run_through_the_guard_in_every_form() {
    let (guard, calls, audit) = catalog_guard(false);
    let control = control();
    let batch = vec![
        ("INSERT INTO t VALUES (1)".to_string(), Vec::new()),
        ("UPDATE t SET a = 1 WHERE id = 1".to_string(), Vec::new()),
    ];
    guard.execute_in_transaction(&batch).await.unwrap();
    guard.execute_in_transaction_controlled(&batch, &control).await.unwrap();
    guard.execute_in_transaction_checked(&batch, &[1]).await.unwrap();
    guard.execute_in_transaction_checked(&batch, &[]).await.unwrap();
    guard
        .execute_in_transaction_checked_controlled(&batch, &[1], &control)
        .await
        .unwrap();
    guard
        .execute_in_transaction_checked_controlled(&batch, &[], &control)
        .await
        .unwrap();
    let result = guard
        .execute_in_transaction_checked_with_messages_controlled(&batch, &[], &control)
        .await
        .unwrap();
    assert_eq!(result.rows_affected, [1]);
    assert_eq!(result.messages.iter().next().unwrap().text, "saved");
    assert!(calls.load(Ordering::SeqCst) >= 6);
    assert!(!audit.events.lock().expect("events").is_empty());
}

#[tokio::test]
async fn atomic_batch_audit_distinguishes_confirmed_from_ambiguous_cancellation() {
    let cases = [
        (
            DriverError::Transaction {
                statement_index: 0,
                source: Box::new(DriverError::Cancelled),
            },
            AuditTerminalStatus::Cancelled,
            AuditTransactionOutcome::RolledBack,
        ),
        (
            DriverError::TransactionRollbackFailed {
                statement_index: 0,
                source: Box::new(DriverError::Cancelled),
                rollback_error: Box::new(DriverError::Disconnected),
            },
            AuditTerminalStatus::Unknown,
            AuditTransactionOutcome::Unknown,
        ),
    ];
    let batch = vec![("UPDATE t SET value = 1".to_string(), Vec::new())];

    for (error, status, transaction_outcome) in cases {
        let (guard, _, audit) = catalog_guard_with_transaction_error(false, vec![], None, Some(error));
        guard
            .execute_in_transaction_checked(&batch, &[0])
            .await
            .expect_err("the driver reports an interrupted transaction");

        let events = audit.events.lock().expect("events");
        let outcome = events.last().expect("terminal audit outcome");
        assert_eq!(outcome.phase, AuditRecordPhase::Outcome);
        assert_eq!(outcome.terminal_status, status);
        assert_eq!(outcome.transaction_outcome, transaction_outcome);
    }
}

#[tokio::test]
async fn a_guarded_transaction_audits_each_statement_and_its_outcome() {
    let (guard, calls, audit) = catalog_guard(false);
    let control = control();
    let one = Value::Int(1);

    let mut tx = guard.begin().await.unwrap();
    tx.query("SELECT 1").await.unwrap();
    tx.query_controlled("SELECT 1", &control).await.unwrap();
    tx.query_params("SELECT $1", std::slice::from_ref(&one)).await.unwrap();
    tx.query_params_controlled("SELECT $1", std::slice::from_ref(&one), &control)
        .await
        .unwrap();
    tx.execute("INSERT INTO t VALUES (1)").await.unwrap();
    tx.execute_controlled("INSERT INTO t VALUES (2)", &control)
        .await
        .unwrap();
    tx.execute_params("INSERT INTO t VALUES ($1)", std::slice::from_ref(&one))
        .await
        .unwrap();
    tx.execute_params_controlled("INSERT INTO t VALUES ($1)", std::slice::from_ref(&one), &control)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 8 + 100, "eight statements and a commit");

    let rolled_back = guard.begin().await.unwrap();
    rolled_back.rollback().await.unwrap();
    let rolled_back_controlled = guard.begin().await.unwrap();
    rolled_back_controlled.rollback_controlled(&control).await.unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        8 + 100 + 2000,
        "both rollbacks reached the driver"
    );
    assert!(audit.events.lock().expect("events").len() >= 10);
}

#[tokio::test]
async fn beginning_a_transaction_does_not_grant_write_authority() {
    let cases = [
        (Principal::human_gui(), true),
        (
            Principal::Agent {
                token: "token".into(),
                client: None,
                model: None,
            },
            false,
        ),
    ];

    for (principal, read_only) in cases {
        let calls = Arc::new(AtomicUsize::new(0));
        let audit = Arc::new(SequenceAuditSink::new(vec![]));
        let mut guard_context = context(
            principal,
            Environment::Prod,
            PolicyConfig::default(),
            Arc::new(AutoApproveSink),
            audit.clone(),
            Arc::new(AuditState::new()),
        );
        guard_context.read_only = read_only;
        let guard = PolicyGuard::new(
            Arc::new(CatalogConn {
                calls: calls.clone(),
                bounded_calls: Arc::new(AtomicUsize::new(0)),
                unbounded_query_calls: Arc::new(AtomicUsize::new(0)),
                fail: false,
                exclusion_scopes: Arc::new(std::sync::Mutex::new(Vec::new())),
                query_rows_affected: None,
                transaction_error: Arc::new(std::sync::Mutex::new(None)),
            }),
            guard_context,
        );

        let mut transaction = guard.begin().await.expect("transaction setup is permitted");
        transaction.query("SELECT 1").await.expect("read is permitted");
        transaction
            .execute("INSERT INTO t VALUES (1)")
            .await
            .expect_err("transaction setup does not authorize a write");

        assert_eq!(calls.load(Ordering::SeqCst), 1, "only the read reaches the driver");
        let events = audit.events.lock().expect("events");
        assert_eq!(events.len(), 3, "begin has no standalone audit event");
        assert_eq!(
            events
                .iter()
                .filter(|event| event.operation_class == AuditOperationClass::Read)
                .count(),
            2,
            "the read has its intent and outcome records"
        );
        assert!(events.iter().any(|event| {
            event.operation_class == AuditOperationClass::Mutation
                && event.terminal_status == AuditTerminalStatus::Denied
        }));
    }
}

#[tokio::test]
async fn closing_the_guard_closes_the_connection_and_the_session_is_not_offered_by_a_plain_driver() {
    let (guard, _calls, _audit) = catalog_guard(false);
    guard.ping().await.unwrap();
    assert!(matches!(guard.open_session().await, Err(DriverError::Unsupported(_))));
    Box::new(guard).close().await.unwrap();
}

#[tokio::test]
async fn a_controlled_write_that_returns_rows_is_governed_like_a_plain_one() {
    let (guard, calls, audit) = catalog_guard(false);
    let control = control();
    let one = Value::Int(1);
    guard
        .query_controlled("INSERT INTO t VALUES (1) RETURNING id", &control)
        .await
        .unwrap();
    guard
        .query_params_controlled(
            "INSERT INTO t VALUES ($1) RETURNING id",
            std::slice::from_ref(&one),
            &control,
        )
        .await
        .unwrap();
    guard
        .query_result_sets_controlled("INSERT INTO t VALUES (1) RETURNING id", &[], &control)
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    let mutations = audit
        .events
        .lock()
        .expect("events")
        .iter()
        .filter(|event| {
            event.phase == AuditRecordPhase::Intent && event.operation_class == AuditOperationClass::Mutation
        })
        .count();
    assert_eq!(mutations, 3);
}

#[tokio::test]
async fn a_write_audits_the_server_count_instead_of_the_retained_returning_rows() {
    let (guard, _, audit) = catalog_guard_with_query_rows_affected(false, vec![], Some(5));
    guard
        .query_result_sets_controlled("INSERT INTO t VALUES (1) RETURNING id", &[], &control())
        .await
        .unwrap();
    let events = audit.events.lock().expect("events");
    assert_eq!(events.last().and_then(|event| event.rows_affected), Some(5));
}

#[tokio::test]
async fn a_write_without_a_server_count_keeps_the_audit_count_unknown() {
    let (guard, _, audit) = catalog_guard(false);
    guard
        .query_result_sets_controlled("INSERT INTO t VALUES (1) RETURNING id", &[], &control())
        .await
        .unwrap();
    let events = audit.events.lock().expect("events");
    assert_eq!(events.last().and_then(|event| event.rows_affected), None);
}

#[tokio::test]
async fn a_rollback_is_denied_when_its_audit_intent_cannot_be_written() {
    for controlled in [false, true] {
        let (guard, calls, _audit) = catalog_guard_with(false, vec![AuditRecordPhase::Intent]);
        let tx = guard.begin().await.unwrap();
        let outcome = if controlled {
            tx.rollback_controlled(&control()).await
        } else {
            tx.rollback().await
        };
        assert!(
            matches!(&outcome, Err(DriverError::PolicyDenied(message)) if message.contains("audit intent")),
            "controlled={controlled}: {outcome:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0, "the rollback never reached the driver");
    }
}

#[tokio::test]
async fn a_write_that_returns_rows_inside_a_guarded_transaction_is_audited_as_a_mutation() {
    let (guard, calls, audit) = catalog_guard(false);
    let mut tx = guard.begin().await.unwrap();
    tx.query("INSERT INTO t VALUES (1) RETURNING id").await.unwrap();
    tx.query_params("INSERT INTO t VALUES ($1) RETURNING id", &[Value::Int(1)])
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2 + 100);
    let mutations = audit
        .events
        .lock()
        .expect("events")
        .iter()
        .filter(|event| {
            event.phase == AuditRecordPhase::Intent && event.operation_class == AuditOperationClass::Mutation
        })
        .count();
    assert_eq!(mutations, 2);
}

#[tokio::test]
async fn guarded_calls_leave_the_callers_control_usable_for_the_next_statement() {
    let (guard, _calls, _audit) = catalog_guard(false);
    let control = control();

    guard.query_controlled("SELECT 1", &control).await.unwrap();
    guard
        .execute_controlled("INSERT INTO t VALUES (1)", &control)
        .await
        .unwrap();
    let mut transaction = guard.begin_controlled(&control).await.unwrap();
    transaction.query_controlled("SELECT 1", &control).await.unwrap();
    transaction.commit().await.unwrap();

    assert!(!control.cancellation_token().is_cancelled());
    guard.query_controlled("SELECT 2", &control).await.unwrap();
}

#[tokio::test]
async fn a_failed_guarded_call_never_cancels_the_callers_control() {
    let (failing, calls, _audit) = catalog_guard(true);
    let control = control();

    assert!(failing.query_controlled("SELECT 1", &control).await.is_err());
    assert!(failing.query_controlled("SELECT 2", &control).await.is_err());

    assert!(!control.cancellation_token().is_cancelled());
    assert_eq!(calls.load(Ordering::SeqCst), 2, "the second call reached the driver");
}
fn outcomes_by_operation(audit: &SequenceAuditSink) -> std::collections::HashMap<Uuid, Vec<AuditTerminalStatus>> {
    let mut outcomes: std::collections::HashMap<Uuid, Vec<AuditTerminalStatus>> = std::collections::HashMap::new();
    for event in audit.events.lock().expect("events").iter() {
        let entry = outcomes.entry(event.operation_id).or_default();
        if event.phase == AuditRecordPhase::Outcome {
            entry.push(event.terminal_status);
        }
    }
    outcomes
}

#[tokio::test]
async fn every_audited_read_ends_in_exactly_one_terminal_outcome() {
    for (fail, controlled) in [(false, false), (false, true), (true, false), (true, true)] {
        let (guard, _calls, audit) = catalog_guard(fail);
        let control = control();
        run_every_read(&guard, controlled.then_some(&control)).await;

        let outcomes = outcomes_by_operation(&audit);
        assert!(!outcomes.is_empty(), "fail={fail} controlled={controlled}");
        for (operation, statuses) in &outcomes {
            assert_eq!(
                statuses.len(),
                1,
                "fail={fail} controlled={controlled} {operation}: {statuses:?}"
            );
            assert_eq!(
                statuses[0] == AuditTerminalStatus::Succeeded,
                !fail,
                "fail={fail} controlled={controlled}: {statuses:?}"
            );
        }
    }
}

#[tokio::test]
async fn no_read_under_a_cancelled_control_writes_two_outcomes() {
    let (guard, _calls, audit) = catalog_guard(false);
    let control = control();
    control.cancellation_token().cancel();
    run_every_read(&guard, Some(&control)).await;

    let outcomes = outcomes_by_operation(&audit);
    assert!(!outcomes.is_empty(), "a cancelled read still leaves an audit trail");
    for (operation, statuses) in outcomes {
        assert_eq!(statuses.len(), 1, "{operation}: {statuses:?}");
    }
}

#[tokio::test]
async fn a_routine_definition_read_is_audited_with_its_identity_and_never_its_text() {
    for controlled in [false, true] {
        let (guard, _calls, audit) = catalog_guard(false);
        let lookup = if controlled {
            guard.routine_definition_controlled(&routine_ref(), &control()).await
        } else {
            guard.routine_definition(&routine_ref()).await
        };
        assert!(matches!(lookup, Ok(bookie_core::RoutineLookup::Found(_))));
        let events = audit.events.lock().expect("events");
        assert_eq!(events.len(), 2, "an intent and a terminal outcome");
        assert_eq!(events[1].terminal_status, AuditTerminalStatus::Succeeded);
        assert_eq!(events[1].rows_affected, Some(1));
        assert_eq!(events[0].targets, ["routine:public.f(a integer)"]);
        assert!(
            !format!("{events:?}").contains("secret_marker"),
            "the audit journal holds no definition text"
        );
    }
}

#[tokio::test]
async fn a_failed_routine_definition_read_records_a_failed_terminal_outcome() {
    let (guard, _calls, audit) = catalog_guard(true);
    let outcome = guard.routine_definition(&routine_ref()).await;
    assert!(matches!(outcome, Err(DriverError::Disconnected)));
    let events = audit.events.lock().expect("events");
    assert_eq!(
        events.last().map(|event| event.terminal_status),
        Some(AuditTerminalStatus::Failed)
    );
}

#[tokio::test]
async fn a_view_definition_read_is_audited_with_its_name_and_never_its_text() {
    for controlled in [false, true] {
        let (guard, _calls, audit) = catalog_guard(false);
        let definition = if controlled {
            guard.view_definition_controlled(Some("public"), "v", &control()).await
        } else {
            guard.view_definition(Some("public"), "v").await
        };
        assert!(matches!(definition, Ok(Some(_))));
        let events = audit.events.lock().expect("events");
        assert_eq!(events.len(), 2, "an intent and a terminal outcome");
        assert_eq!(events[1].terminal_status, AuditTerminalStatus::Succeeded);
        assert_eq!(events[1].rows_affected, Some(1));
        assert_eq!(events[0].targets, ["view:public.v"]);
        assert!(
            !format!("{events:?}").contains("secret_marker"),
            "the audit journal holds no definition text"
        );
    }
}

#[tokio::test]
async fn a_failed_view_definition_read_records_a_failed_terminal_outcome() {
    let (guard, _calls, audit) = catalog_guard(true);
    let outcome = guard.view_definition(Some("public"), "v").await;
    assert!(matches!(outcome, Err(DriverError::Disconnected)));
    let events = audit.events.lock().expect("events");
    assert_eq!(
        events.last().map(|event| event.terminal_status),
        Some(AuditTerminalStatus::Failed)
    );
}

#[tokio::test]
async fn a_trigger_definition_read_is_audited_with_its_table_and_name_and_never_its_text() {
    for controlled in [false, true] {
        let (guard, _calls, audit) = catalog_guard(false);
        let definition = if controlled {
            guard
                .trigger_definition_controlled(Some("public"), "orders", "audit_orders", &control())
                .await
        } else {
            guard.trigger_definition(Some("public"), "orders", "audit_orders").await
        };
        assert!(matches!(definition, Ok(Some(_))));
        let events = audit.events.lock().expect("events");
        assert_eq!(events.len(), 2, "an intent and a terminal outcome");
        assert_eq!(events[1].terminal_status, AuditTerminalStatus::Succeeded);
        assert_eq!(events[0].targets, ["trigger:public.orders.audit_orders"]);
        assert!(!format!("{events:?}").contains("secret_marker"));
    }
}
