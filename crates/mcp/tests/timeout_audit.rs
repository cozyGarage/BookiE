#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use bookie_core::{
    ColumnInfo, Connection, DriverError, Environment, ExecResult, ForeignKeyInfo, IndexInfo, OperationControl,
    QueryResult, QueryResultBatch, Session, TableInfo, Transaction, Value, check_pre_dispatch,
};
use bookie_mcp::{ConnectionProvider, McpBridge, TokenPermissions, TokenStore, WriteMode, WriteOutcome};
use bookie_policy::{
    AuditError, AuditEvent, AuditOperationClass, AuditRecordPhase, AuditSink, AuditState, AuditTerminalStatus,
    AuditTransactionOutcome, AutoApproveSink, GuardContext, PolicyConfig, PolicyGuard, Principal, WritePolicy,
};
use bookie_storage::SavedConnection;
use uuid::Uuid;

struct RecordingAuditSink {
    events: Mutex<Vec<AuditEvent>>,
    unavailable: bool,
    rollback_intent_delay: Option<Duration>,
}

impl RecordingAuditSink {
    fn recording() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            unavailable: false,
            rollback_intent_delay: None,
        }
    }

    fn delayed_rollback_intent(delay: Duration) -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            unavailable: false,
            rollback_intent_delay: Some(delay),
        }
    }

    fn unavailable() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            unavailable: true,
            rollback_intent_delay: None,
        }
    }
}

#[async_trait]
impl AuditSink for RecordingAuditSink {
    async fn record(&self, event: AuditEvent) -> Result<(), AuditError> {
        if self.unavailable {
            return Err(AuditError::Unavailable("audit sink is offline in this test".into()));
        }
        if event.phase == AuditRecordPhase::Intent
            && event.operation_class == AuditOperationClass::TransactionRollback
            && let Some(delay) = self.rollback_intent_delay
        {
            tokio::time::sleep(delay).await;
        }
        self.events.lock().expect("event lock").push(event);
        Ok(())
    }
}

enum ControlledWriteBehavior {
    ConfirmedTimeoutThenSuccess,
    UnknownInterruption,
}

#[derive(Clone, Copy)]
enum MetadataBehavior {
    Complete,
    HangIndexes,
    HangForeignKeys,
}

#[derive(Clone, Copy)]
enum RollbackBehavior {
    Succeeds,
    Hangs,
}

struct ControlledConnection {
    behavior: ControlledWriteBehavior,
    metadata_behavior: MetadataBehavior,
    rollback_behavior: RollbackBehavior,
    attempts: AtomicUsize,
    committed_writes: AtomicUsize,
}

#[async_trait]
impl Connection for ControlledConnection {
    async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError> {
        Ok(Vec::new())
    }

    async fn fetch_columns(&self, _: Option<&str>, _: &str) -> Result<Vec<ColumnInfo>, DriverError> {
        Ok(Vec::new())
    }

    async fn fetch_rows(&self, _: Option<&str>, _: &str, _: u64, _: u64) -> Result<QueryResult, DriverError> {
        Ok(QueryResult {
            columns: Vec::new(),
            rows: Vec::new().into(),
            truncated: false,
        })
    }

    async fn query(&self, _: &str) -> Result<QueryResult, DriverError> {
        std::future::pending().await
    }

    async fn query_controlled(&self, _: &str, control: &OperationControl) -> Result<QueryResult, DriverError> {
        check_pre_dispatch(control)?;
        Ok(QueryResult {
            columns: Vec::new(),
            rows: vec![vec![Value::Int(3)]].into(),
            truncated: false,
        })
    }

    async fn open_session(&self) -> Result<Box<dyn Session>, DriverError> {
        Ok(Box::new(ControlledSession))
    }

    async fn execute(&self, _: &str) -> Result<ExecResult, DriverError> {
        std::future::pending().await
    }

    async fn execute_controlled(&self, _: &str, _: &OperationControl) -> Result<ExecResult, DriverError> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
        match self.behavior {
            ControlledWriteBehavior::ConfirmedTimeoutThenSuccess if attempt == 0 => Err(DriverError::TimedOut),
            ControlledWriteBehavior::ConfirmedTimeoutThenSuccess => {
                self.committed_writes.fetch_add(1, Ordering::SeqCst);
                Ok(ExecResult { rows_affected: 1 })
            }
            ControlledWriteBehavior::UnknownInterruption => {
                self.committed_writes.fetch_add(1, Ordering::SeqCst);
                Err(DriverError::OperationOutcomeUnknown {
                    source: Box::new(DriverError::TimedOut),
                })
            }
        }
    }

    async fn execute_params(&self, _: &str, _: &[Value]) -> Result<ExecResult, DriverError> {
        std::future::pending().await
    }

    async fn execute_in_transaction(&self, _: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError> {
        std::future::pending().await
    }

    async fn fetch_indexes(&self, _: Option<&str>, _: &str) -> Result<Vec<IndexInfo>, DriverError> {
        if matches!(self.metadata_behavior, MetadataBehavior::HangIndexes) {
            return std::future::pending().await;
        }
        Ok(Vec::new())
    }

    async fn fetch_foreign_keys(&self, _: Option<&str>, _: &str) -> Result<Vec<ForeignKeyInfo>, DriverError> {
        if matches!(self.metadata_behavior, MetadataBehavior::HangForeignKeys) {
            return std::future::pending().await;
        }
        Ok(Vec::new())
    }

    async fn begin(&self) -> Result<Box<dyn Transaction>, DriverError> {
        Ok(Box::new(ControlledTransaction {
            rollback_behavior: self.rollback_behavior,
        }))
    }

    async fn ping(&self) -> Result<(), DriverError> {
        Ok(())
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

struct ControlledSession;

#[async_trait]
impl Session for ControlledSession {
    async fn query_params_controlled(
        &mut self,
        sql: &str,
        _: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        check_pre_dispatch(control)?;
        Ok(
            if sql.starts_with("BEGIN ") || sql == "ROLLBACK" || sql.starts_with("SELECT * FROM") {
                QueryResult {
                    columns: Vec::new(),
                    rows: Vec::new().into(),
                    truncated: false,
                }
            } else {
                QueryResult {
                    columns: Vec::new(),
                    rows: vec![vec![Value::Int(3)]].into(),
                    truncated: false,
                }
            },
        )
    }

    async fn query_result_sets_bounded_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        max_rows: usize,
        max_bytes: usize,
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        if sql.contains("slow_read") {
            control.cancellation_token().cancel();
            return Err(DriverError::TimedOut);
        }
        let mut result = self.query_params_controlled(sql, params, control).await?;
        if result.rows.len() > max_rows || result.estimated_row_bytes() > max_bytes {
            result.rows.clear();
            result.truncated = true;
        }
        Ok(QueryResultBatch::single(result))
    }

    fn is_usable(&self) -> bool {
        true
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

struct ControlledTransaction {
    rollback_behavior: RollbackBehavior,
}

#[async_trait]
impl Transaction for ControlledTransaction {
    async fn query(&mut self, _: &str) -> Result<QueryResult, DriverError> {
        Ok(QueryResult {
            columns: Vec::new(),
            rows: Vec::new().into(),
            truncated: false,
        })
    }

    async fn execute(&mut self, _: &str) -> Result<ExecResult, DriverError> {
        Ok(ExecResult { rows_affected: 1 })
    }

    async fn commit(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }

    async fn rollback(self: Box<Self>) -> Result<(), DriverError> {
        match self.rollback_behavior {
            RollbackBehavior::Succeeds => Ok(()),
            RollbackBehavior::Hangs => std::future::pending().await,
        }
    }
}

struct GuardedProvider {
    connection_id: Uuid,
    policy: Arc<PolicyConfig>,
    audit: Arc<RecordingAuditSink>,
    audit_state: Arc<AuditState>,
    connection: Arc<ControlledConnection>,
}

#[async_trait]
impl ConnectionProvider for GuardedProvider {
    async fn list_saved_connections(&self) -> Result<Vec<SavedConnection>, String> {
        Ok(vec![SavedConnection {
            auth_source: None,
            id: self.connection_id,
            name: "timeout-test".into(),
            driver_id: "postgres".into(),
            host: "localhost".into(),
            port: 5432,
            socket_dir: None,
            socket_path: None,
            database: "timeout".into(),
            username: "timeout".into(),
            use_tls: false,
            tls_mode: None,
            tls_root_cert: None,
            tls_client_cert: None,
            tls_client_key: None,
            read_only: false,
            auth_mode: Default::default(),
            environment: Environment::Local,
            ssh: None,
            last_opened_at: None,
            connect_timeout_secs: None,
            query_timeout_secs: None,
            attached_databases: Vec::new(),
            tls_strict_encryption: false,
        }])
    }

    async fn connection(&self, connection_id: Uuid, principal: Principal) -> Result<Arc<dyn Connection>, String> {
        if connection_id != self.connection_id {
            return Err("connection not found".into());
        }
        let context = GuardContext {
            connection_id,
            connection_name: "timeout-test".into(),
            driver_id: "postgres".into(),
            environment: Environment::Local,
            read_only: false,
            principal,
            policy: self.policy.clone(),
            approval: Arc::new(AutoApproveSink),
            audit: self.audit.clone(),
            audit_state: self.audit_state.clone(),
        };
        Ok(Arc::new(PolicyGuard::new(self.connection.clone(), context)))
    }

    async fn connection_for_driver(
        &self,
        connection_id: Uuid,
        principal: Principal,
        driver_id: &str,
    ) -> Result<Arc<dyn Connection>, String> {
        if driver_id != "postgres" {
            return Err("authorized engine mismatch".into());
        }
        self.connection(connection_id, principal).await
    }
}

#[tokio::test]
async fn confirmed_timeout_records_terminal_event_and_allows_later_write() {
    let dir = tempfile::TempDir::new().unwrap();
    let connection_id = Uuid::new_v4();
    let tokens = Arc::new(TokenStore::open(dir.path().join("tokens.json")).unwrap());
    let (_metadata, plaintext) = tokens
        .issue(
            "timeout-test".into(),
            TokenPermissions::ReadWrite,
            vec![connection_id],
            None,
        )
        .unwrap();
    let token = tokens.authenticate(&plaintext).unwrap();
    let audit = Arc::new(RecordingAuditSink::recording());
    let audit_state = Arc::new(AuditState::new());
    let mut policy = PolicyConfig::default();
    policy.environments.entry("local".into()).or_default().agent_writes = Some(WritePolicy::Allow);
    let provider = Arc::new(GuardedProvider {
        connection_id,
        policy: Arc::new(policy),
        audit: audit.clone(),
        audit_state: audit_state.clone(),
        connection: Arc::new(ControlledConnection {
            behavior: ControlledWriteBehavior::ConfirmedTimeoutThenSuccess,
            metadata_behavior: MetadataBehavior::Complete,
            rollback_behavior: RollbackBehavior::Succeeds,
            attempts: AtomicUsize::new(0),
            committed_writes: AtomicUsize::new(0),
        }),
    });
    let bridge = McpBridge::new(provider, tokens);

    let first = bridge
        .execute_write_structured(
            &token,
            connection_id,
            "INSERT INTO jobs(id) VALUES (1)",
            WriteMode::Commit(
                bridge
                    .mint_preview_for_tests(&token, connection_id, "INSERT INTO jobs(id) VALUES (1)")
                    .await,
            ),
        )
        .await
        .expect_err("write must time out");
    assert_eq!(first.code, "operation_timed_out");
    assert_eq!(first.operation_outcome, bookie_mcp::OperationOutcome::ConfirmedFailure);
    assert!(!audit_state.governed_writes_disabled());

    bridge
        .execute_write(
            &token,
            connection_id,
            "INSERT INTO jobs(id) VALUES (2)",
            WriteMode::Commit(
                bridge
                    .mint_preview_for_tests(&token, connection_id, "INSERT INTO jobs(id) VALUES (2)")
                    .await,
            ),
        )
        .await
        .expect("later write must be allowed");

    let events = audit.events.lock().expect("event lock");
    assert_eq!(events.len(), 4);
    assert_eq!(events[0].phase, AuditRecordPhase::Intent);
    assert_eq!(events[1].phase, AuditRecordPhase::Outcome);
    assert_eq!(events[1].terminal_status, AuditTerminalStatus::TimedOut);
    assert_eq!(events[2].phase, AuditRecordPhase::Intent);
    assert_eq!(events[3].phase, AuditRecordPhase::Outcome);
    assert_eq!(events[3].terminal_status, AuditTerminalStatus::Succeeded);
}

#[tokio::test]
async fn unknown_interruption_records_unknown_outcome_and_blocks_later_writes() {
    let dir = tempfile::TempDir::new().unwrap();
    let connection_id = Uuid::new_v4();
    let tokens = Arc::new(TokenStore::open(dir.path().join("tokens.json")).unwrap());
    let (_metadata, plaintext) = tokens
        .issue(
            "timeout-test".into(),
            TokenPermissions::ReadWrite,
            vec![connection_id],
            None,
        )
        .unwrap();
    let token = tokens.authenticate(&plaintext).unwrap();
    let audit = Arc::new(RecordingAuditSink::recording());
    let audit_state = Arc::new(AuditState::new());
    let mut policy = PolicyConfig::default();
    policy.environments.entry("local".into()).or_default().agent_writes = Some(WritePolicy::Allow);
    let connection = Arc::new(ControlledConnection {
        behavior: ControlledWriteBehavior::UnknownInterruption,
        metadata_behavior: MetadataBehavior::Complete,
        rollback_behavior: RollbackBehavior::Succeeds,
        attempts: AtomicUsize::new(0),
        committed_writes: AtomicUsize::new(0),
    });
    let provider = Arc::new(GuardedProvider {
        connection_id,
        policy: Arc::new(policy),
        audit: audit.clone(),
        audit_state: audit_state.clone(),
        connection: connection.clone(),
    });
    let bridge = McpBridge::new(provider, tokens);

    let first = bridge
        .execute_write_structured(
            &token,
            connection_id,
            "INSERT INTO jobs(id) VALUES ('secret-sql-value')",
            WriteMode::Commit(
                bridge
                    .mint_preview_for_tests(
                        &token,
                        connection_id,
                        "INSERT INTO jobs(id) VALUES ('secret-sql-value')",
                    )
                    .await,
            ),
        )
        .await
        .expect_err("write outcome must be unknown");
    assert_eq!(first.code, "operation_outcome_unknown");
    assert_eq!(first.operation_outcome, bookie_mcp::OperationOutcome::Unknown);
    assert!(!first.message.contains("secret-sql-value"));
    assert_eq!(connection.committed_writes.load(Ordering::SeqCst), 1);
    assert!(audit_state.governed_writes_disabled());

    let second = bridge
        .execute_write_structured(
            &token,
            connection_id,
            "INSERT INTO jobs(id) VALUES (2)",
            WriteMode::Commit(
                bridge
                    .mint_preview_for_tests(&token, connection_id, "INSERT INTO jobs(id) VALUES (2)")
                    .await,
            ),
        )
        .await
        .expect_err("later write must be blocked");
    assert_eq!(second.code, "write_refused");
    assert_eq!(second.operation_outcome, bookie_mcp::OperationOutcome::NotStarted);
    assert_eq!(connection.attempts.load(Ordering::SeqCst), 1);
    assert_eq!(connection.committed_writes.load(Ordering::SeqCst), 1);

    let events = audit.events.lock().expect("event lock");
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].phase, AuditRecordPhase::Intent);
    assert_eq!(events[1].phase, AuditRecordPhase::Outcome);
    assert_eq!(events[1].terminal_status, AuditTerminalStatus::Unknown);
    assert_eq!(events[2].phase, AuditRecordPhase::Outcome);
    assert_eq!(events[2].terminal_status, AuditTerminalStatus::Denied);
    assert_ne!(events[2].operation_id, events[1].operation_id);
}

fn preview_harness(rollback_behavior: RollbackBehavior) -> MetadataHarness {
    preview_harness_with_audit(rollback_behavior, Arc::new(RecordingAuditSink::recording()))
}

fn preview_harness_with_audit(rollback_behavior: RollbackBehavior, audit: Arc<RecordingAuditSink>) -> MetadataHarness {
    let dir = tempfile::TempDir::new().expect("temporary token directory");
    let connection_id = Uuid::new_v4();
    let tokens = Arc::new(TokenStore::open(dir.path().join("tokens.json")).expect("token store"));
    let (_metadata, plaintext) = tokens
        .issue(
            "preview-test".into(),
            TokenPermissions::ReadWrite,
            vec![connection_id],
            None,
        )
        .expect("issue a read-write token");
    let token = tokens.authenticate(&plaintext).expect("authenticate");
    let audit_state = Arc::new(AuditState::new());
    let mut policy = PolicyConfig::default();
    policy.environments.entry("local".into()).or_default().agent_writes = Some(WritePolicy::Allow);
    let provider = Arc::new(GuardedProvider {
        connection_id,
        policy: Arc::new(policy),
        audit: audit.clone(),
        audit_state: audit_state.clone(),
        connection: Arc::new(ControlledConnection {
            behavior: ControlledWriteBehavior::ConfirmedTimeoutThenSuccess,
            metadata_behavior: MetadataBehavior::Complete,
            rollback_behavior,
            attempts: AtomicUsize::new(0),
            committed_writes: AtomicUsize::new(0),
        }),
    });
    MetadataHarness {
        bridge: McpBridge::new(provider, tokens),
        token,
        connection_id,
        audit,
        audit_state,
        _token_dir: dir,
    }
}

#[tokio::test]
async fn successful_preview_rollback_records_a_terminal_success() {
    let harness = preview_harness(RollbackBehavior::Succeeds);

    harness
        .bridge
        .execute_write_structured(
            &harness.token,
            harness.connection_id,
            "INSERT INTO jobs(id) VALUES (1)",
            WriteMode::Preview,
        )
        .await
        .expect("preview rollback must succeed");

    assert!(!harness.audit_state.governed_writes_disabled());
    let events = harness.audit.events.lock().expect("event lock");
    assert_eq!(events.len(), 4);
    assert_eq!(events[2].phase, AuditRecordPhase::Intent);
    assert_eq!(events[2].operation_class, AuditOperationClass::TransactionRollback);
    assert_eq!(events[3].phase, AuditRecordPhase::Outcome);
    assert_eq!(events[3].terminal_status, AuditTerminalStatus::Succeeded);
    assert_eq!(events[3].transaction_outcome, AuditTransactionOutcome::RolledBack);
}

#[tokio::test]
async fn a_timed_out_snapshot_read_is_still_rolled_back_when_the_session_closes() {
    let harness = preview_harness(RollbackBehavior::Succeeds);

    harness
        .bridge
        .execute_query(&harness.token, harness.connection_id, "SELECT slow_read FROM jobs")
        .await
        .expect_err("the read times out");

    let events = harness.audit.events.lock().expect("event lock");
    let rollback_outcomes: Vec<_> = events
        .iter()
        .filter(|event| {
            event.operation_class == AuditOperationClass::TransactionRollback
                && event.phase == AuditRecordPhase::Outcome
        })
        .collect();
    assert_eq!(rollback_outcomes.len(), 1, "{events:?}");
    assert_eq!(rollback_outcomes[0].terminal_status, AuditTerminalStatus::Succeeded);
    assert_eq!(
        rollback_outcomes[0].transaction_outcome,
        AuditTransactionOutcome::RolledBack
    );
}

#[tokio::test(start_paused = true)]
async fn delayed_rollback_intent_records_unknown_and_blocks_later_writes() {
    let audit = Arc::new(RecordingAuditSink::delayed_rollback_intent(Duration::from_secs(3)));
    let harness = preview_harness_with_audit(RollbackBehavior::Succeeds, audit);

    let error = harness
        .bridge
        .execute_write_structured(
            &harness.token,
            harness.connection_id,
            "INSERT INTO jobs(id) VALUES (1)",
            WriteMode::Preview,
        )
        .await
        .expect_err("preview rollback must exceed the cleanup deadline before dispatch");

    assert_eq!(error.code, "transaction_rollback_failed", "{error:?}");
    assert_eq!(error.transaction_outcome, bookie_mcp::TransactionOutcome::Unknown);
    assert!(harness.audit_state.governed_writes_disabled());

    let later_error = harness
        .bridge
        .execute_write_structured(
            &harness.token,
            harness.connection_id,
            "INSERT INTO jobs(id) VALUES (2)",
            WriteMode::Commit(
                harness
                    .bridge
                    .mint_preview_for_tests(&harness.token, harness.connection_id, "INSERT INTO jobs(id) VALUES (2)")
                    .await,
            ),
        )
        .await
        .expect_err("later governed writes must be blocked");
    assert_eq!(later_error.code, "write_refused", "{later_error:?}");
    assert_eq!(later_error.operation_outcome, bookie_mcp::OperationOutcome::NotStarted);

    let events = harness.audit.events.lock().expect("event lock");
    assert_eq!(events.len(), 5);
    assert_eq!(events[2].phase, AuditRecordPhase::Intent);
    assert_eq!(events[2].operation_class, AuditOperationClass::TransactionRollback);
    assert_eq!(events[3].phase, AuditRecordPhase::Outcome);
    assert_eq!(events[3].terminal_status, AuditTerminalStatus::Unknown);
    assert_eq!(events[3].transaction_outcome, AuditTransactionOutcome::Unknown);
    assert_eq!(events[4].phase, AuditRecordPhase::Outcome);
    assert_eq!(events[4].terminal_status, AuditTerminalStatus::Denied);
    assert_ne!(events[4].operation_id, events[3].operation_id);
}

#[tokio::test(start_paused = true)]
async fn hanging_preview_rollback_records_unknown_and_blocks_later_writes() {
    let harness = preview_harness(RollbackBehavior::Hangs);

    let error = harness
        .bridge
        .execute_write_structured(
            &harness.token,
            harness.connection_id,
            "INSERT INTO jobs(id) VALUES (1)",
            WriteMode::Preview,
        )
        .await
        .expect_err("preview rollback must reach the cleanup deadline");

    assert_eq!(error.code, "transaction_rollback_failed", "{error:?}");
    assert_eq!(error.transaction_outcome, bookie_mcp::TransactionOutcome::Unknown);
    assert!(harness.audit_state.governed_writes_disabled());

    let later_error = harness
        .bridge
        .execute_write_structured(
            &harness.token,
            harness.connection_id,
            "INSERT INTO jobs(id) VALUES (2)",
            WriteMode::Commit(
                harness
                    .bridge
                    .mint_preview_for_tests(&harness.token, harness.connection_id, "INSERT INTO jobs(id) VALUES (2)")
                    .await,
            ),
        )
        .await
        .expect_err("later governed writes must be blocked");
    assert_eq!(later_error.code, "write_refused", "{later_error:?}");
    assert_eq!(later_error.operation_outcome, bookie_mcp::OperationOutcome::NotStarted);

    let events = harness.audit.events.lock().expect("event lock");
    assert_eq!(events.len(), 5);
    assert_eq!(events[2].phase, AuditRecordPhase::Intent);
    assert_eq!(events[2].operation_class, AuditOperationClass::TransactionRollback);
    assert_eq!(events[3].phase, AuditRecordPhase::Outcome);
    assert_eq!(events[3].terminal_status, AuditTerminalStatus::Unknown);
    assert_eq!(events[3].transaction_outcome, AuditTransactionOutcome::Unknown);
    assert_eq!(events[4].phase, AuditRecordPhase::Outcome);
    assert_eq!(events[4].terminal_status, AuditTerminalStatus::Denied);
    assert_ne!(events[4].operation_id, events[3].operation_id);
}

struct MetadataHarness {
    bridge: McpBridge,
    token: bookie_mcp::McpToken,
    connection_id: Uuid,
    audit: Arc<RecordingAuditSink>,
    audit_state: Arc<AuditState>,
    _token_dir: tempfile::TempDir,
}

fn metadata_harness(timeout_secs: u64, audit: Arc<RecordingAuditSink>) -> MetadataHarness {
    metadata_harness_with_behavior(timeout_secs, audit, MetadataBehavior::Complete)
}

fn metadata_harness_with_behavior(
    timeout_secs: u64,
    audit: Arc<RecordingAuditSink>,
    metadata_behavior: MetadataBehavior,
) -> MetadataHarness {
    let dir = tempfile::TempDir::new().expect("temporary token directory");
    let connection_id = Uuid::new_v4();
    let tokens = Arc::new(TokenStore::open(dir.path().join("tokens.json")).expect("token store"));
    let (_metadata, plaintext) = tokens
        .issue(
            "metadata-test".into(),
            TokenPermissions::ReadOnly,
            vec![connection_id],
            None,
        )
        .expect("issue a read-only token");
    let token = tokens.authenticate(&plaintext).expect("authenticate");
    let audit_state = Arc::new(AuditState::new());
    let provider = Arc::new(GuardedProvider {
        connection_id,
        policy: Arc::new(PolicyConfig::default()),
        audit: audit.clone(),
        audit_state: audit_state.clone(),
        connection: Arc::new(ControlledConnection {
            behavior: ControlledWriteBehavior::ConfirmedTimeoutThenSuccess,
            metadata_behavior,
            rollback_behavior: RollbackBehavior::Succeeds,
            attempts: AtomicUsize::new(0),
            committed_writes: AtomicUsize::new(0),
        }),
    });
    let mut bridge = McpBridge::new(provider, tokens);
    bridge.query_timeout_secs = timeout_secs;
    MetadataHarness {
        bridge,
        token,
        connection_id,
        audit,
        audit_state,
        _token_dir: dir,
    }
}

#[tokio::test]
async fn a_read_scoped_agent_may_read_table_metadata_and_a_page() {
    let harness = metadata_harness(30, Arc::new(RecordingAuditSink::recording()));

    let tables = harness
        .bridge
        .list_tables(&harness.token, harness.connection_id)
        .await
        .expect("read scope is enough to list tables");
    assert!(tables.items.is_empty());
    assert!(!tables.truncated);

    let columns = harness
        .bridge
        .describe_table(&harness.token, harness.connection_id, None, "jobs".into())
        .await
        .expect("read scope is enough to describe a table");
    assert!(columns.is_empty());

    let schema = harness
        .bridge
        .table_schema(&harness.token, harness.connection_id, None, "jobs".into())
        .await
        .expect("read scope is enough for table metadata");
    assert!(schema.columns.is_empty());

    let page = harness
        .bridge
        .browse_table(&harness.token, harness.connection_id, None, "jobs".into(), 0, 10)
        .await
        .expect("read scope is enough for a page");
    assert!(page.rows.is_empty());

    let count = harness
        .bridge
        .count_rows(
            &harness.token,
            harness.connection_id,
            Some("public".into()),
            "jobs".into(),
        )
        .await
        .expect("read scope is enough for an exact count");
    assert_eq!(count, 3);

    let events = harness.audit.events.lock().expect("event lock");
    let terminal = events
        .iter()
        .filter(|event| event.phase == AuditRecordPhase::Outcome)
        .collect::<Vec<_>>();
    assert_eq!(
        terminal.len(),
        11,
        "metadata reads plus bounded query snapshots are audited: {events:?}"
    );
    assert_eq!(
        terminal
            .iter()
            .filter(|event| event.operation_class == AuditOperationClass::TransactionRollback)
            .count(),
        2,
        "both read-only query snapshot rollbacks are audited: {terminal:?}"
    );
    assert!(
        terminal
            .iter()
            .all(|event| event.terminal_status == AuditTerminalStatus::Succeeded),
        "{terminal:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn hanging_policy_guard_metadata_records_a_terminal_audit_outcome() {
    for metadata_behavior in [MetadataBehavior::HangIndexes, MetadataBehavior::HangForeignKeys] {
        let harness = metadata_harness_with_behavior(1, Arc::new(RecordingAuditSink::recording()), metadata_behavior);

        let error = harness
            .bridge
            .table_schema(&harness.token, harness.connection_id, None, "jobs".into())
            .await
            .expect_err("hanging metadata must reach the operation deadline");
        assert!(error.contains("timed out"), "{error}");

        let events = harness.audit.events.lock().expect("event lock");
        let intents = events
            .iter()
            .filter(|event| event.phase == AuditRecordPhase::Intent)
            .count();
        let outcomes = events
            .iter()
            .filter(|event| event.phase == AuditRecordPhase::Outcome)
            .collect::<Vec<_>>();
        assert_eq!(
            intents,
            outcomes.len(),
            "no guarded metadata operation may stay open: {events:?}"
        );
        assert_eq!(
            outcomes.last().map(|event| event.terminal_status),
            Some(AuditTerminalStatus::Unknown),
            "{outcomes:?}"
        );
        assert!(
            outcomes[..outcomes.len() - 1]
                .iter()
                .all(|event| event.terminal_status == AuditTerminalStatus::Succeeded),
            "{outcomes:?}"
        );
    }
}

#[tokio::test]
async fn a_timed_out_metadata_read_is_refused_without_a_half_open_audit_operation() {
    let harness = metadata_harness(0, Arc::new(RecordingAuditSink::recording()));

    let list_error = harness
        .bridge
        .list_tables(&harness.token, harness.connection_id)
        .await
        .expect_err("an expired deadline must refuse the table list");
    assert!(list_error.contains("timed out"), "{list_error}");

    let describe_error = harness
        .bridge
        .describe_table(&harness.token, harness.connection_id, None, "jobs".into())
        .await
        .expect_err("an expired deadline must refuse the column list");
    assert!(describe_error.contains("timed out"), "{describe_error}");

    let schema_error = harness
        .bridge
        .table_schema(&harness.token, harness.connection_id, None, "jobs".into())
        .await
        .expect_err("an expired deadline must refuse the metadata read");
    assert!(schema_error.contains("timed out"), "{schema_error}");

    let page_error = harness
        .bridge
        .browse_table(&harness.token, harness.connection_id, None, "jobs".into(), 0, 10)
        .await
        .expect_err("an expired deadline must refuse the page");
    assert!(page_error.contains("timed out"), "{page_error}");

    let count_error = harness
        .bridge
        .count_rows(&harness.token, harness.connection_id, None, "jobs".into())
        .await
        .expect_err("an expired deadline must refuse the count");
    assert!(count_error.contains("timed out"), "{count_error}");

    let events = harness.audit.events.lock().expect("event lock");
    let intents = events.iter().filter(|e| e.phase == AuditRecordPhase::Intent).count();
    let outcomes = events
        .iter()
        .filter(|e| e.phase == AuditRecordPhase::Outcome)
        .collect::<Vec<_>>();
    assert_eq!(intents, outcomes.len(), "no audit operation may stay open: {events:?}");
    assert!(
        outcomes
            .iter()
            .all(|e| e.terminal_status == AuditTerminalStatus::TimedOut),
        "{outcomes:?}"
    );
    drop(events);
    assert!(!harness.audit_state.governed_writes_disabled());
}

#[tokio::test]
async fn a_metadata_read_is_denied_when_audit_intent_cannot_be_persisted() {
    let harness = metadata_harness(30, Arc::new(RecordingAuditSink::unavailable()));

    for (tool, error) in [
        (
            "list_tables",
            harness
                .bridge
                .list_tables(&harness.token, harness.connection_id)
                .await
                .err(),
        ),
        (
            "describe_table",
            harness
                .bridge
                .describe_table(&harness.token, harness.connection_id, None, "jobs".into())
                .await
                .err(),
        ),
        (
            "table_schema",
            harness
                .bridge
                .table_schema(&harness.token, harness.connection_id, None, "jobs".into())
                .await
                .err(),
        ),
        (
            "browse_table",
            harness
                .bridge
                .browse_table(&harness.token, harness.connection_id, None, "jobs".into(), 0, 10)
                .await
                .err(),
        ),
        (
            "count_rows",
            harness
                .bridge
                .count_rows(&harness.token, harness.connection_id, None, "jobs".into())
                .await
                .err(),
        ),
        (
            "list_objects",
            harness
                .bridge
                .list_objects(
                    &harness.token,
                    harness.connection_id,
                    bookie_core::CatalogObjectKind::Routine,
                    None,
                )
                .await
                .err(),
        ),
    ] {
        let error = error.unwrap_or_else(|| panic!("{tool} must be denied when audit is unavailable"));
        assert!(error.contains("denied"), "{tool}: {error}");
    }
}

#[tokio::test]
async fn the_audit_journal_links_a_preview_and_its_commit_by_the_preview_id() {
    let audit = Arc::new(RecordingAuditSink::recording());
    let harness = preview_harness_with_audit(RollbackBehavior::Succeeds, audit.clone());
    let sql = "INSERT INTO jobs(id) VALUES (1)";

    let WriteOutcome::Preview { preview_id, .. } = harness
        .bridge
        .execute_write_structured(&harness.token, harness.connection_id, sql, WriteMode::Preview)
        .await
        .expect("the preview rolls back")
    else {
        panic!("a preview returns a preview outcome");
    };
    let previewed = {
        let events = audit.events.lock().expect("event lock");
        assert!(
            events.len() >= 4,
            "the statement and the rollback each leave an intent and an outcome"
        );
        assert!(
            events.iter().all(|event| event.correlation_id == Some(preview_id)),
            "{:?}",
            events
                .iter()
                .map(|event| (event.operation_class, event.correlation_id))
                .collect::<Vec<_>>()
        );
        events.len()
    };

    let _ = harness
        .bridge
        .execute_write_structured(
            &harness.token,
            harness.connection_id,
            sql,
            WriteMode::Commit(preview_id),
        )
        .await;
    let events = audit.events.lock().expect("event lock");
    assert!(events.len() > previewed, "the commit attempt is audited too");
    assert!(
        events.iter().all(|event| event.correlation_id == Some(preview_id)),
        "the commit carries the id of the preview it was approved from"
    );
}
