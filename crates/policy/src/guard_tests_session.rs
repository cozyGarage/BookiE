use super::*;
use bookie_core::sql_syntax::script::LexicalSettings;

#[path = "guard_tests_session/blast_radius.rs"]
mod blast_radius;
#[path = "guard_tests_session/capped_read.rs"]
mod capped_read;
#[path = "guard_tests_session/completion_metadata.rs"]
mod completion_metadata;
#[path = "guard_tests_session/prod_commit_approval.rs"]
mod prod_commit_approval;
#[path = "guard_tests_session/read_only_begin.rs"]
mod read_only_begin;
#[path = "guard_tests_session/savepoint_recovery.rs"]
mod savepoint_recovery;
#[path = "guard_tests_session/server_ended_session.rs"]
mod server_ended_session;
#[path = "guard_tests_session/transaction_blast_radius.rs"]
mod transaction_blast_radius;

#[derive(Default)]
struct SessionScript {
    sent: Mutex<Vec<String>>,
    lose_on: Option<&'static str>,
    fail_once_on: Option<&'static str>,
    disconnect_on: Option<&'static str>,
    server_ended_on: Option<&'static str>,
    server_rolled_back_on: Option<&'static str>,
    query_error_on: Option<&'static str>,
    panic_on_close: bool,
    panic_on_status: bool,
    panic_once_on_status: std::sync::atomic::AtomicBool,
    result_sets_on: Option<&'static str>,
    query_rows_affected: Option<u64>,
    completion_targets: Mutex<Vec<(Option<String>, String)>>,
    completion_timed_out: bool,
    blast_count: Option<i64>,
    lexical_settings: Option<LexicalSettings>,
    lexical_settings_reads: std::sync::atomic::AtomicUsize,
    honor_deadline: bool,
    capped_releasing_on: Option<&'static str>,
}

struct ScriptedSession {
    script: Arc<SessionScript>,
    usable: bool,
    failed_once: bool,
}

#[async_trait]
impl bookie_core::Session for ScriptedSession {
    async fn query_params_controlled(
        &mut self,
        sql: &str,
        _params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        if self.script.honor_deadline
            && control
                .deadline()
                .is_some_and(|deadline| deadline <= tokio::time::Instant::now())
        {
            return Err(DriverError::TimedOut);
        }
        self.script.sent.lock().expect("sent lock").push(sql.to_string());
        if let Some(count) = self
            .script
            .blast_count
            .filter(|_| sql.to_ascii_lowercase().contains("count("))
        {
            let mut counted = empty_result();
            counted.rows = vec![vec![Value::Int(count)]].into();
            return Ok(counted);
        }
        if self.script.disconnect_on == Some(sql) {
            return Err(DriverError::Disconnected);
        }
        if self.script.server_rolled_back_on == Some(sql) {
            self.usable = false;
            return Err(DriverError::TransactionRolledBackByServer {
                reason: "25P03: terminating connection due to idle-in-transaction timeout".into(),
            });
        }
        if self.script.server_ended_on == Some(sql) {
            self.usable = false;
            return Err(DriverError::SessionEndedByServer {
                reason: "57P01: terminating connection due to administrator command".into(),
            });
        }
        if self.script.query_error_on == Some(sql) {
            return Err(DriverError::Query {
                message: "deferred foreign key constraint violated".into(),
                sqlstate: Some("23503".into()),
                position: None,
                hint: None,
            });
        }
        if !self.failed_once && self.script.fail_once_on == Some(sql) {
            self.failed_once = true;
            return Err(DriverError::TimedOut);
        }
        if self.script.lose_on == Some(sql) {
            self.usable = false;
            return Err(DriverError::Cancelled);
        }
        Ok(empty_result())
    }

    async fn query_result_sets_params_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<bookie_core::QueryResultBatch, DriverError> {
        if self.script.result_sets_on != Some(sql) {
            return self
                .query_params_controlled(sql, params, control)
                .await
                .map(bookie_core::QueryResultBatch::single);
        }
        self.script.sent.lock().expect("sent lock").push(sql.to_string());
        Ok(bookie_core::QueryResultBatch {
            result_sets: vec![secret_set("first-secret"), secret_set("second-secret")],
            truncated: false,
            messages: Default::default(),
            rows_affected: self.script.query_rows_affected,
        })
    }

    async fn query_result_sets_bounded_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        _max_rows: usize,
        _max_bytes: usize,
        control: &OperationControl,
    ) -> Result<bookie_core::QueryResultBatch, DriverError> {
        let mut batch = self.query_result_sets_params_controlled(sql, params, control).await?;
        if self.script.capped_releasing_on == Some(sql) {
            batch.truncated = true;
            self.usable = false;
        }
        Ok(batch)
    }

    async fn fetch_completion_columns_controlled(
        &mut self,
        schema: Option<&str>,
        table: &str,
        _control: &OperationControl,
    ) -> Result<Vec<String>, DriverError> {
        self.script
            .completion_targets
            .lock()
            .expect("completion target lock")
            .push((schema.map(str::to_string), table.to_string()));
        if self.script.completion_timed_out {
            return Err(DriverError::TimedOut);
        }
        Ok(vec!["id".into()])
    }

    async fn lexical_settings_controlled(
        &mut self,
        _control: &OperationControl,
    ) -> Result<Option<LexicalSettings>, DriverError> {
        self.script
            .lexical_settings_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(self.script.lexical_settings)
    }

    fn is_usable(&self) -> bool {
        if self.script.panic_on_status
            || self
                .script
                .panic_once_on_status
                .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            panic!("secret session status panic")
        }
        self.usable
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        if self.script.panic_on_close {
            panic!("codec read past the end of the buffer")
        }
        Ok(())
    }
}

pub(super) struct SessionConn {
    script: Arc<SessionScript>,
}

impl SessionConn {
    pub(super) fn panicking_status() -> Self {
        Self {
            script: Arc::new(SessionScript {
                panic_on_status: true,
                ..SessionScript::default()
            }),
        }
    }

    pub(super) fn panicking_status_once() -> Self {
        Self {
            script: Arc::new(SessionScript {
                panic_once_on_status: std::sync::atomic::AtomicBool::new(true),
                ..SessionScript::default()
            }),
        }
    }
}

#[async_trait]
impl Connection for SessionConn {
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

    async fn execute(&self, _: &str) -> Result<ExecResult, DriverError> {
        Ok(ExecResult { rows_affected: 0 })
    }

    async fn execute_params(&self, _: &str, _: &[Value]) -> Result<ExecResult, DriverError> {
        Ok(ExecResult { rows_affected: 0 })
    }

    async fn execute_in_transaction(&self, _: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError> {
        Ok(vec![])
    }

    async fn open_session(&self) -> Result<Box<dyn bookie_core::Session>, DriverError> {
        Ok(Box::new(ScriptedSession {
            script: self.script.clone(),
            usable: true,
            failed_once: false,
        }))
    }

    fn supports_server_cancellation(&self) -> bool {
        if self.script.panic_on_status {
            panic!("secret capability panic")
        }
        false
    }

    async fn ping(&self) -> Result<(), DriverError> {
        Ok(())
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

struct Harness {
    guard: PolicyGuard,
    script: Arc<SessionScript>,
    audit: Arc<SequenceAuditSink>,
    audit_state: Arc<AuditState>,
}

fn harness(script: SessionScript, read_only: bool) -> Harness {
    harness_with_driver(script, read_only, "postgres")
}

fn harness_with_driver(script: SessionScript, read_only: bool, driver_id: &str) -> Harness {
    harness_with_principal(script, read_only, driver_id, Principal::human_gui(), Environment::Local)
}

fn harness_with_principal(
    script: SessionScript,
    read_only: bool,
    driver_id: &str,
    principal: Principal,
    environment: Environment,
) -> Harness {
    let script = Arc::new(script);
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let audit_state = Arc::new(AuditState::new());
    let mut ctx = context(
        principal,
        environment,
        PolicyConfig::default(),
        Arc::new(AutoApproveSink),
        audit.clone(),
        audit_state.clone(),
    );
    ctx.read_only = read_only;
    ctx.driver_id = driver_id.into();
    let inner: Arc<dyn Connection> = Arc::new(SessionConn { script: script.clone() });
    Harness {
        guard: PolicyGuard::new(inner, ctx),
        script,
        audit,
        audit_state,
    }
}

#[tokio::test]
async fn mysql_session_mode_cannot_hide_a_commit_inside_a_string() {
    let h = harness_with_driver(SessionScript::default(), false, "mysql");
    let mut session = h.guard.open_session().await.expect("open session");

    let error = run(&mut session, r#"SELECT 'x\'; COMMIT -- '"#)
        .await
        .expect_err("session-mode-dependent SQL must be refused");

    assert!(matches!(error, DriverError::PolicyDenied(_)), "{error:?}");
    assert!(h.script.sent.lock().expect("sent lock").is_empty());
    let events = h.audit.events.lock().expect("audit lock");
    let outcomes = events
        .iter()
        .filter(|event| event.phase == AuditRecordPhase::Outcome)
        .collect::<Vec<_>>();
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0].terminal_status, AuditTerminalStatus::Denied);
    assert_eq!(outcomes[0].error_category, Some(AuditErrorCategory::Policy));
}

#[tokio::test]
async fn mysql_session_allows_a_statement_stable_under_its_reported_lexical_mode() {
    let script = SessionScript {
        lexical_settings: Some(LexicalSettings::default_for(bookie_core::sql_syntax::SqlGrammar::MySql)),
        ..SessionScript::default()
    };
    let h = harness_with_driver(script, false, "mysql");
    let mut session = h.guard.open_session().await.expect("open session");
    let sql = r#"SELECT 'x\'; COMMIT -- '"#;

    run(&mut session, sql)
        .await
        .expect("the statement is stable under the reported backslash-escape mode");

    assert_eq!(*h.script.sent.lock().expect("sent lock"), vec![sql]);
    assert_eq!(
        h.script
            .lexical_settings_reads
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert!(
        h.audit
            .events
            .lock()
            .expect("audit lock")
            .iter()
            .all(|event| event.terminal_status != AuditTerminalStatus::Denied)
    );
}

#[tokio::test]
async fn mysql_mode_change_cannot_retokenize_later_statements_in_the_same_request() {
    let script = SessionScript {
        lexical_settings: Some(LexicalSettings::default_for(bookie_core::sql_syntax::SqlGrammar::MySql)),
        ..SessionScript::default()
    };
    let h = harness_with_driver(script, false, "mysql");
    let mut session = h.guard.open_session().await.expect("open session");
    let sql = "SET SESSION sql_mode = 'NO_BACKSLASH_ESCAPES'; SELECT 'x\\'; DROP TABLE users; SELECT 'z'";

    let error = run(&mut session, sql)
        .await
        .expect_err("a mode change cannot alter policy token boundaries mid-request");

    assert!(matches!(error, DriverError::PolicyDenied(_)), "{error:?}");
    assert!(h.script.sent.lock().expect("sent lock").is_empty());
}

#[tokio::test]
async fn mysql_ansi_quotes_cannot_change_a_quoted_value_into_a_write_statement() {
    let script = SessionScript {
        lexical_settings: Some(LexicalSettings::from_mysql_sql_mode("ANSI_QUOTES")),
        ..SessionScript::default()
    };
    let h = harness_with_driver(script, false, "mysql");
    let mut session = h.guard.open_session().await.expect("open session");
    let sql = r#"SELECT "x\"; DELETE FROM users; --""#;

    let error = run(&mut session, sql)
        .await
        .expect_err("the active ANSI_QUOTES mode changes the token boundary");

    assert!(matches!(error, DriverError::PolicyDenied(_)), "{error:?}");
    assert!(h.script.sent.lock().expect("sent lock").is_empty());
    assert_eq!(
        h.script
            .lexical_settings_reads
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
}

#[tokio::test]
async fn mysql_session_skips_lexical_settings_lookup_for_mode_stable_sql() {
    let h = harness_with_driver(SessionScript::default(), false, "mysql");
    let mut session = h.guard.open_session().await.expect("open session");

    run(&mut session, "SELECT 1")
        .await
        .expect("ordinary SQL is independent of the lexical mode");

    assert_eq!(
        h.script
            .lexical_settings_reads
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}

#[tokio::test]
async fn postgres_copy_from_stdin_is_refused_before_dispatch_on_a_read_only_connection() {
    let h = harness(SessionScript::default(), true);
    let mut session = h.guard.open_session().await.expect("open session");

    let error = run(&mut session, "COPY items (id) FROM STDIN;\n1\n\\.")
        .await
        .expect_err("a read-only connection must refuse COPY FROM STDIN");

    assert!(matches!(error, DriverError::PolicyDenied(_)), "{error:?}");
    assert!(h.script.sent.lock().expect("sent lock").is_empty());
}

#[tokio::test]
async fn postgres_copy_from_stdin_is_refused_before_dispatch_for_an_agent() {
    let h = harness_with_principal(
        SessionScript::default(),
        false,
        "postgres",
        Principal::Agent {
            token: "raw-agent-token".into(),
            client: Some("copy-test".into()),
            model: None,
        },
        Environment::Local,
    );
    let mut session = h.guard.open_session().await.expect("open session");

    let error = run(&mut session, "COPY items (id) FROM STDIN;\n1\n\\.")
        .await
        .expect_err("agents must be refused COPY FROM STDIN before dispatch");

    assert!(matches!(error, DriverError::PolicyDenied(_)), "{error:?}");
    assert!(h.script.sent.lock().expect("sent lock").is_empty());
}

#[tokio::test]
async fn postgres_read_only_begin_is_audited_as_a_read_and_refuses_writes_before_dispatch() {
    let h = harness(SessionScript::default(), false);
    let mut session = h.guard.open_session().await.expect("open session");

    run(&mut session, "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .expect("read-only transaction begins");
    assert!(session.transaction_open());
    let write = run(&mut session, "DELETE FROM items WHERE id = 1")
        .await
        .expect_err("read-only transaction refuses writes");
    assert!(matches!(write, DriverError::ReadOnly), "{write:?}");
    let session_effect = run(&mut session, "SELECT pg_advisory_lock(1)")
        .await
        .expect_err("read-only transaction refuses session side effects");
    assert!(matches!(session_effect, DriverError::ReadOnly), "{session_effect:?}");
    assert_eq!(
        *h.script.sent.lock().expect("sent lock"),
        vec!["BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY"]
    );
    run(&mut session, "COMMIT")
        .await
        .expect("read-only transaction commits");

    let events = h.audit.events.lock().expect("event lock");
    let begin = events
        .iter()
        .find(|event| event.operation_class == AuditOperationClass::Read && event.phase == AuditRecordPhase::Outcome)
        .expect("read-only begin outcome is audited");
    assert_eq!(begin.operation_class, AuditOperationClass::Read);
    assert_eq!(begin.terminal_status, AuditTerminalStatus::Succeeded);
}

#[tokio::test]
async fn a_read_scoped_agent_can_open_and_audit_a_postgres_read_snapshot() {
    let h = harness_with_principal(
        SessionScript::default(),
        true,
        "postgres",
        Principal::Agent {
            token: "raw-agent-token".into(),
            client: Some("session-test".into()),
            model: None,
        },
        Environment::Staging,
    );
    let mut session = h.guard.open_session().await.expect("open session");

    run(&mut session, "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .expect("read-scoped agent can start a read snapshot");
    run(&mut session, "SELECT 1").await.expect("read-scoped query");
    let write = run(&mut session, "DELETE FROM items WHERE id = 1")
        .await
        .expect_err("read-scoped agent cannot write in the snapshot");
    assert!(matches!(write, DriverError::ReadOnly), "{write:?}");
    assert_eq!(
        *h.script.sent.lock().expect("sent lock"),
        vec!["BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY", "SELECT 1"]
    );
    run(&mut session, "ROLLBACK").await.expect("rollback snapshot");

    let events = h.audit.events.lock().expect("event lock");
    let begin_events = events
        .iter()
        .filter(|event| event.decision_rule == "read_only_snapshot")
        .collect::<Vec<_>>();
    assert_eq!(begin_events.len(), 2);
    assert!(
        begin_events
            .iter()
            .all(|event| event.operation_class == AuditOperationClass::Read)
    );
    assert!(begin_events.iter().any(|event| event.phase == AuditRecordPhase::Intent));
    assert!(
        begin_events
            .iter()
            .any(|event| event.phase == AuditRecordPhase::Outcome)
    );
    let serialized = serde_json::to_string(&*events).expect("serialize events");
    assert!(!serialized.contains("raw-agent-token"));
}

#[tokio::test]
async fn read_only_mode_survives_commit_and_chain() {
    let h = harness(SessionScript::default(), false);
    let mut session = h.guard.open_session().await.expect("open session");

    run(&mut session, "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .expect("begin");
    run(&mut session, "COMMIT AND CHAIN").await.expect("commit and chain");
    let error = run(&mut session, "DELETE FROM items WHERE id = 1")
        .await
        .expect_err("chained transaction keeps read-only mode");
    assert!(matches!(error, DriverError::ReadOnly), "{error:?}");
    assert_eq!(
        *h.script.sent.lock().expect("sent lock"),
        vec!["BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY", "COMMIT AND CHAIN"]
    );
}

#[tokio::test]
async fn a_read_only_begin_without_snapshot_isolation_is_refused_before_dispatch() {
    let h = harness(SessionScript::default(), false);
    let mut session = h.guard.open_session().await.expect("open session");

    let error = run(&mut session, "BEGIN READ ONLY")
        .await
        .expect_err("read committed does not provide a transaction-wide snapshot");
    assert!(matches!(error, DriverError::PolicyDenied(_)), "{error:?}");
    assert!(!session.transaction_open());
    assert!(h.script.sent.lock().expect("sent lock").is_empty());
}

#[tokio::test]
async fn mysql_read_only_begin_sets_snapshot_isolation_before_starting() {
    let h = harness_with_driver(SessionScript::default(), false, "mysql");
    let mut session = h.guard.open_session().await.expect("open session");

    run(&mut session, "START TRANSACTION READ ONLY")
        .await
        .expect("MySQL read-only transaction begins");
    assert!(session.transaction_open());
    assert_eq!(
        *h.script.sent.lock().expect("sent lock"),
        [
            "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ",
            "START TRANSACTION READ ONLY"
        ]
    );
}

async fn run(session: &mut Box<dyn bookie_core::Session>, sql: &str) -> Result<QueryResult, DriverError> {
    session
        .query_params_controlled(sql, &[], &OperationControl::with_timeout(Duration::from_secs(5)))
        .await
}

fn outcomes_of(audit: &SequenceAuditSink, class: AuditOperationClass) -> Vec<AuditEvent> {
    audit
        .events
        .lock()
        .expect("event lock")
        .iter()
        .filter(|event| event.operation_class == class && event.phase == AuditRecordPhase::Outcome)
        .cloned()
        .collect()
}

#[tokio::test]
async fn a_mysql_session_transaction_refuses_a_statement_that_would_commit_it() {
    let h = harness_with_driver(SessionScript::default(), false, "mysql");
    let mut session = h.guard.open_session().await.expect("open session");

    run(&mut session, "BEGIN").await.expect("begin");
    run(&mut session, "UPDATE items SET v = 1 WHERE id = 1")
        .await
        .expect("write");
    let ddl = run(&mut session, "CREATE TABLE audit_copy (id INT)")
        .await
        .expect_err("DDL would commit the open transaction");
    assert!(matches!(ddl, DriverError::PolicyDenied { .. }), "{ddl:?}");
    assert!(session.transaction_open());
    let sent = h.script.sent.lock().expect("sent lock").clone();
    assert!(!sent.iter().any(|sql| sql.contains("CREATE TABLE")), "{sent:?}");

    run(&mut session, "SAVEPOINT s").await.expect("savepoint");
    run(&mut session, "SELECT 1").await.expect("read");
    run(&mut session, "ROLLBACK").await.expect("rollback");
    let rollbacks = outcomes_of(&h.audit, AuditOperationClass::TransactionRollback);
    assert_eq!(rollbacks[0].transaction_outcome, AuditTransactionOutcome::RolledBack);
}

#[tokio::test]
async fn a_session_runs_its_own_transaction_and_audits_the_rollback_against_its_batch() {
    let h = harness(SessionScript::default(), false);
    let mut session = h.guard.open_session().await.expect("open session");

    run(&mut session, "BEGIN").await.expect("begin is allowed in a session");
    assert!(session.transaction_open());
    run(&mut session, "UPDATE items SET v = 1 WHERE id = 1")
        .await
        .expect("write");
    run(&mut session, "ROLLBACK TO SAVEPOINT s")
        .await
        .expect("savepoint rollback stays inside");
    assert!(session.transaction_open());
    run(&mut session, "ROLLBACK").await.expect("rollback");
    assert!(!session.transaction_open());

    let rollbacks = outcomes_of(&h.audit, AuditOperationClass::TransactionRollback);
    assert_eq!(rollbacks.len(), 1);
    assert_eq!(rollbacks[0].transaction_outcome, AuditTransactionOutcome::RolledBack);
    let events = h.audit.events.lock().expect("event lock");
    let write = events
        .iter()
        .find(|event| {
            event.operation_class.is_write() && event.operation_class != AuditOperationClass::TransactionRollback
        })
        .expect("the write is audited");
    assert_eq!(write.batch_id, rollbacks[0].batch_id);
    assert!(write.batch_id.is_some());
    assert_eq!(
        *h.script.sent.lock().expect("sent lock"),
        vec![
            "BEGIN",
            "SELECT count(*) FROM items WHERE id = 1",
            "UPDATE items SET v = 1 WHERE id = 1",
            "ROLLBACK TO SAVEPOINT s",
            "ROLLBACK"
        ]
    );
}

#[tokio::test]
async fn a_committed_session_transaction_records_the_commit() {
    let h = harness(SessionScript::default(), false);
    let mut session = h.guard.open_session().await.expect("open session");

    for sql in ["BEGIN", "INSERT INTO items VALUES (1)", "COMMIT"] {
        run(&mut session, sql).await.expect(sql);
    }

    let commits = outcomes_of(&h.audit, AuditOperationClass::TransactionCommit);
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].transaction_outcome, AuditTransactionOutcome::Committed);
    assert!(!session.transaction_open());
}

#[tokio::test]
async fn a_failed_rollback_keeps_the_batch_until_a_retry_succeeds() {
    let h = harness(
        SessionScript {
            fail_once_on: Some("ROLLBACK"),
            ..SessionScript::default()
        },
        false,
    );
    let mut session = h.guard.open_session().await.expect("open session");
    run(&mut session, "BEGIN").await.expect("begin");
    run(&mut session, "UPDATE items SET v = 1 WHERE id = 1")
        .await
        .expect("write");

    assert!(matches!(
        run(&mut session, "ROLLBACK").await,
        Err(DriverError::TimedOut)
    ));
    assert!(session.transaction_open());
    run(&mut session, "ROLLBACK").await.expect("retry rollback");
    assert!(!session.transaction_open());

    let rollbacks = outcomes_of(&h.audit, AuditOperationClass::TransactionRollback);
    assert_eq!(rollbacks.len(), 2);
    assert_eq!(rollbacks[0].batch_id, rollbacks[1].batch_id);
    assert_eq!(rollbacks[1].transaction_outcome, AuditTransactionOutcome::RolledBack);
}

#[tokio::test]
async fn policy_still_denies_a_write_inside_a_session_on_a_read_only_connection() {
    let h = harness(SessionScript::default(), true);
    let mut session = h.guard.open_session().await.expect("open session");

    run(&mut session, "BEGIN").await.expect("begin");
    let error = run(&mut session, "DELETE FROM items WHERE id = 1")
        .await
        .expect_err("read-only must deny the write");

    assert!(
        matches!(error, DriverError::PolicyDenied(_) | DriverError::ReadOnly),
        "{error:?}"
    );
    assert!(
        !h.script
            .sent
            .lock()
            .expect("sent lock")
            .iter()
            .any(|sql| sql.starts_with("DELETE"))
    );
}

#[tokio::test]
async fn a_read_only_mysql_connection_cannot_enable_read_write_transactions() {
    let h = harness_with_driver(SessionScript::default(), true, "mysql");
    let mut session = h.guard.open_session().await.expect("open session");

    for sql in [
        "SET SESSION TRANSACTION READ WRITE",
        "SET SESSION transaction_read_only = OFF",
        "SET SESSION tx_read_only = 0",
        "SET @@session.transaction_read_only = 0",
        "SET @@session.tx_read_only = 0",
    ] {
        let error = run(&mut session, sql)
            .await
            .expect_err("read-only connection must refuse a read-write session mode");
        assert!(
            matches!(error, DriverError::PolicyDenied(_) | DriverError::ReadOnly),
            "{sql}: {error:?}"
        );
    }
    assert!(h.script.sent.lock().expect("sent lock").is_empty());
}

#[tokio::test]
async fn a_read_only_mysql_connection_does_not_execute_routines() {
    let h = harness_with_driver(SessionScript::default(), true, "mysql");
    let mut session = h.guard.open_session().await.expect("open session");

    for sql in ["CALL change_read_only_mode()", "SELECT change_read_only_mode()"] {
        let error = run(&mut session, sql)
            .await
            .expect_err(&format!("read-only connection must refuse {sql}"));
        assert!(
            matches!(error, DriverError::PolicyDenied(_) | DriverError::ReadOnly),
            "{sql}: {error:?}"
        );
    }
    assert!(h.script.sent.lock().expect("sent lock").is_empty());
}

#[tokio::test]
async fn a_read_only_mysql_connection_allows_known_pure_functions() {
    let h = harness_with_driver(SessionScript::default(), true, "mysql");
    let mut session = h.guard.open_session().await.expect("open session");

    let queries = [
        "SELECT CONCAT('book', UPPER('ie'))",
        "SELECT DATABASE()",
        "SELECT CURRENT_USER()",
    ];
    for sql in queries {
        run(&mut session, sql)
            .await
            .expect("known pure functions are safe on read-only connections");
    }

    assert_eq!(h.script.sent.lock().expect("sent lock").as_slice(), queries,);
}

#[tokio::test]
async fn closing_a_session_with_an_open_transaction_rolls_it_back_and_audits_it() {
    let h = harness(SessionScript::default(), false);
    let mut session = h.guard.open_session().await.expect("open session");
    run(&mut session, "BEGIN").await.expect("begin");
    run(&mut session, "UPDATE items SET v = 2 WHERE id = 1")
        .await
        .expect("write");

    session.close().await.expect("rollback and close");

    assert_eq!(
        h.script.sent.lock().expect("sent lock").last().map(String::as_str),
        Some("ROLLBACK")
    );
    let rollbacks = outcomes_of(&h.audit, AuditOperationClass::TransactionRollback);
    assert_eq!(rollbacks.len(), 1);
    assert_eq!(rollbacks[0].transaction_outcome, AuditTransactionOutcome::RolledBack);
    assert!(!h.audit_state.governed_writes_disabled());
}

#[tokio::test]
async fn closing_after_a_failed_rollback_surfaces_and_audits_unknown_outcome() {
    let h = harness(
        SessionScript {
            fail_once_on: Some("ROLLBACK"),
            ..SessionScript::default()
        },
        false,
    );
    let mut session = h.guard.open_session().await.expect("open session");
    run(&mut session, "BEGIN").await.expect("begin");
    run(&mut session, "UPDATE items SET v = 2 WHERE id = 1")
        .await
        .expect("write");

    let error = session.close().await.expect_err("rollback failure must be reported");
    assert!(matches!(error, DriverError::TimedOut));
    assert_eq!(
        h.script.sent.lock().expect("sent lock").last().map(String::as_str),
        Some("ROLLBACK")
    );
    let rollbacks = outcomes_of(&h.audit, AuditOperationClass::TransactionRollback);
    assert_eq!(rollbacks.len(), 2);
    assert_eq!(rollbacks[0].transaction_outcome, AuditTransactionOutcome::Pending);
    assert_eq!(rollbacks[1].transaction_outcome, AuditTransactionOutcome::Unknown);
    assert!(h.audit_state.governed_writes_disabled());
}

#[tokio::test]
async fn a_session_lost_mid_transaction_after_a_write_records_an_unknown_outcome() {
    let h = harness(
        SessionScript {
            lose_on: Some("SELECT pg_sleep(60)"),
            ..SessionScript::default()
        },
        false,
    );
    let mut session = h.guard.open_session().await.expect("open session");
    run(&mut session, "BEGIN").await.expect("begin");
    run(&mut session, "UPDATE items SET v = 3 WHERE id = 1")
        .await
        .expect("write");
    let _ = run(&mut session, "SELECT pg_sleep(60)").await;
    assert!(!session.is_usable());

    let close = session.close().await.expect_err("unknown outcome must be reported");
    assert!(matches!(close, DriverError::OperationOutcomeUnknown { .. }));

    let rollbacks = outcomes_of(&h.audit, AuditOperationClass::TransactionRollback);
    assert_eq!(rollbacks.len(), 1);
    assert_eq!(rollbacks[0].transaction_outcome, AuditTransactionOutcome::Unknown);
    assert!(h.audit_state.governed_writes_disabled());
    assert_ne!(
        h.script.sent.lock().expect("sent lock").last().map(String::as_str),
        Some("ROLLBACK")
    );
}

#[tokio::test]
async fn losing_a_read_only_snapshot_keeps_governed_writes_available() {
    let h = harness(
        SessionScript {
            lose_on: Some("SELECT pg_sleep(60)"),
            ..SessionScript::default()
        },
        false,
    );
    let mut session = h.guard.open_session().await.expect("open session");
    run(&mut session, "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .expect("begin read only");
    let _ = run(&mut session, "SELECT pg_sleep(60)").await;
    assert!(!session.is_usable());

    session
        .close()
        .await
        .expect("nothing was written, so the close has no unknown outcome");

    assert!(!h.audit_state.governed_writes_disabled());
    let rollbacks = outcomes_of(&h.audit, AuditOperationClass::TransactionRollback);
    assert_eq!(rollbacks.len(), 1);
    assert_ne!(rollbacks[0].terminal_status, AuditTerminalStatus::Unknown);
    assert_eq!(rollbacks[0].transaction_outcome, AuditTransactionOutcome::RolledBack);
}

#[tokio::test]
async fn a_lost_rollback_of_a_read_only_snapshot_keeps_governed_writes_available() {
    let h = harness(
        SessionScript {
            disconnect_on: Some("ROLLBACK"),
            ..SessionScript::default()
        },
        false,
    );
    let mut session = h.guard.open_session().await.expect("open session");
    run(&mut session, "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .expect("begin read only");
    let _ = run(&mut session, "ROLLBACK").await;
    let _ = session.close().await;

    assert!(!h.audit_state.governed_writes_disabled());
    let rollbacks = outcomes_of(&h.audit, AuditOperationClass::TransactionRollback);
    assert_eq!(rollbacks.len(), 1, "the ended snapshot is recorded once: {rollbacks:?}");
    assert!(
        rollbacks
            .iter()
            .all(|event| event.terminal_status != AuditTerminalStatus::Unknown),
        "{rollbacks:?}"
    );
}

#[tokio::test]
async fn a_statement_on_a_retired_session_is_refused_before_dispatch() {
    let h = harness(
        SessionScript {
            lose_on: Some("SELECT pg_sleep(60)"),
            ..SessionScript::default()
        },
        false,
    );
    let mut session = h.guard.open_session().await.expect("open session");
    let _ = run(&mut session, "SELECT pg_sleep(60)").await;
    assert!(!session.is_usable());

    let error = run(&mut session, "SELECT 1")
        .await
        .expect_err("a retired session refuses");
    assert!(matches!(error, DriverError::PolicyDenied(_)), "{error:?}");
    assert_eq!(*h.script.sent.lock().expect("sent lock"), vec!["SELECT pg_sleep(60)"]);
}

#[tokio::test]
async fn a_disconnected_error_retires_the_session_even_when_the_driver_reports_it_usable() {
    let h = harness(
        SessionScript {
            disconnect_on: Some("UPDATE items SET v = 1 WHERE id = 1"),
            ..SessionScript::default()
        },
        false,
    );
    let mut session = h.guard.open_session().await.expect("open session");
    run(&mut session, "BEGIN").await.expect("begin");
    let error = run(&mut session, "UPDATE items SET v = 1 WHERE id = 1")
        .await
        .expect_err("disconnected");
    assert!(matches!(error, DriverError::Disconnected));
    assert!(!session.is_usable());

    let refused = run(&mut session, "SELECT 1")
        .await
        .expect_err("retired session refuses");
    assert!(matches!(refused, DriverError::PolicyDenied(_)), "{refused:?}");

    let close = session.close().await.expect_err("unknown outcome must be reported");
    assert!(matches!(close, DriverError::OperationOutcomeUnknown { .. }));
    let rollbacks = outcomes_of(&h.audit, AuditOperationClass::TransactionRollback);
    assert_eq!(rollbacks.len(), 1);
    assert_eq!(rollbacks[0].transaction_outcome, AuditTransactionOutcome::Unknown);
}

#[tokio::test]
async fn commit_without_a_preceding_begin_is_refused() {
    let h = harness(SessionScript::default(), false);
    let mut session = h.guard.open_session().await.expect("open session");

    let error = run(&mut session, "COMMIT").await.expect_err("no transaction is open");
    assert!(matches!(error, DriverError::PolicyDenied(_)), "{error:?}");
    assert!(h.script.sent.lock().expect("sent lock").is_empty());
}

#[tokio::test]
async fn transaction_control_hidden_in_a_script_is_refused_and_never_reaches_the_database() {
    for script in [
        "SELECT 1; COMMIT",
        "BEGIN; UPDATE jobs SET done = true; COMMIT",
        "SELECT 1; ROLLBACK",
        "SELECT 1; BEGIN",
    ] {
        let h = harness(SessionScript::default(), false);
        let mut session = h.guard.open_session().await.expect("open session");

        run(&mut session, "BEGIN").await.expect("begin");
        let error = run(&mut session, script)
            .await
            .expect_err("script with transaction control");

        assert!(matches!(error, DriverError::PolicyDenied(_)), "{script}: {error:?}");
        assert!(session.transaction_open(), "{script}");
        assert_eq!(*h.script.sent.lock().expect("sent lock"), vec!["BEGIN"], "{script}");
    }
}

#[tokio::test]
async fn sql_server_tran_statements_drive_the_session_transaction() {
    let h = harness_with_driver(SessionScript::default(), false, "mssql");
    let mut session = h.guard.open_session().await.expect("open session");

    run(&mut session, "BEGIN TRAN").await.expect("begin tran");
    assert!(session.transaction_open());
    run(&mut session, "UPDATE items SET v = 1 WHERE id = 1")
        .await
        .expect("write");
    run(&mut session, "ROLLBACK TRAN").await.expect("rollback tran");
    assert!(!session.transaction_open());

    let rollbacks = outcomes_of(&h.audit, AuditOperationClass::TransactionRollback);
    assert_eq!(rollbacks.len(), 1);
    assert_eq!(rollbacks[0].transaction_outcome, AuditTransactionOutcome::RolledBack);
}

#[tokio::test]
async fn sql_server_tran_hidden_in_a_batch_is_refused_and_never_reaches_the_database() {
    for script in [
        "BEGIN TRAN UPDATE items SET v = 1 WHERE id = 1",
        "UPDATE items SET v = 1 WHERE id = 1 COMMIT TRAN",
        "ROLLBACK TRAN outer_name",
        "SAVE TRAN savepoint_name",
    ] {
        let h = harness_with_driver(SessionScript::default(), false, "mssql");
        let mut session = h.guard.open_session().await.expect("open session");

        run(&mut session, "BEGIN TRAN").await.expect("begin tran");
        let error = run(&mut session, script).await.expect_err("hidden transaction control");

        assert!(matches!(error, DriverError::PolicyDenied(_)), "{script}: {error:?}");
        assert!(session.transaction_open(), "{script}");
        assert_eq!(
            *h.script.sent.lock().expect("sent lock"),
            vec!["BEGIN TRAN"],
            "{script}"
        );
    }
}

#[tokio::test]
async fn a_nested_begin_is_refused() {
    let h = harness(SessionScript::default(), false);
    let mut session = h.guard.open_session().await.expect("open session");

    run(&mut session, "BEGIN").await.expect("begin");
    let error = run(&mut session, "BEGIN").await.expect_err("nested begin is refused");
    assert!(matches!(error, DriverError::PolicyDenied(_)), "{error:?}");
    assert!(session.transaction_open());
    assert_eq!(*h.script.sent.lock().expect("sent lock"), vec!["BEGIN"]);
}

#[tokio::test]
async fn a_denied_statement_inside_a_transaction_does_not_block_the_following_commit() {
    let h = harness(SessionScript::default(), true);
    let mut session = h.guard.open_session().await.expect("open session");

    run(&mut session, "BEGIN").await.expect("begin");
    run(&mut session, "DELETE FROM items WHERE id = 1")
        .await
        .expect_err("read-only denies the write");
    run(&mut session, "COMMIT").await.expect("commit still succeeds");
    assert!(!session.transaction_open());

    let commits = outcomes_of(&h.audit, AuditOperationClass::TransactionCommit);
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].transaction_outcome, AuditTransactionOutcome::Committed);
}

#[tokio::test]
async fn a_timed_out_statement_inside_a_postgres_transaction_leaves_the_commit_rolled_back() {
    let h = harness(
        SessionScript {
            fail_once_on: Some("UPDATE items SET v = 1 WHERE id = 1"),
            ..SessionScript::default()
        },
        false,
    );
    let mut session = h.guard.open_session().await.expect("open session");
    run(&mut session, "BEGIN").await.expect("begin");
    assert!(matches!(
        run(&mut session, "UPDATE items SET v = 1 WHERE id = 1").await,
        Err(DriverError::TimedOut)
    ));
    run(&mut session, "COMMIT")
        .await
        .expect("the commit itself is dispatched successfully");
    assert!(!session.transaction_open());

    let commits = outcomes_of(&h.audit, AuditOperationClass::TransactionCommit);
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].terminal_status, AuditTerminalStatus::Succeeded);
    assert_eq!(commits[0].transaction_outcome, AuditTransactionOutcome::RolledBack);
}

#[tokio::test]
async fn rollback_and_chain_starts_a_fresh_batch() {
    let h = harness(SessionScript::default(), false);
    let mut session = h.guard.open_session().await.expect("open session");

    run(&mut session, "BEGIN").await.expect("begin");
    run(&mut session, "UPDATE items SET v = 1 WHERE id = 1")
        .await
        .expect("write");
    run(&mut session, "ROLLBACK AND CHAIN")
        .await
        .expect("rollback and chain");
    assert!(session.transaction_open());

    let rollbacks = outcomes_of(&h.audit, AuditOperationClass::TransactionRollback);
    assert_eq!(rollbacks.len(), 1);
    assert_eq!(rollbacks[0].transaction_outcome, AuditTransactionOutcome::RolledBack);

    run(&mut session, "ROLLBACK").await.expect("second rollback");
    assert!(!session.transaction_open());
    let rollbacks = outcomes_of(&h.audit, AuditOperationClass::TransactionRollback);
    assert_eq!(rollbacks.len(), 2);
    assert_ne!(rollbacks[0].batch_id, rollbacks[1].batch_id);
}

#[tokio::test]
async fn a_disconnected_commit_writes_an_unknown_terminal_state_and_retires_the_session() {
    let h = harness(
        SessionScript {
            disconnect_on: Some("COMMIT"),
            ..SessionScript::default()
        },
        false,
    );
    let mut session = h.guard.open_session().await.expect("open session");
    run(&mut session, "BEGIN").await.expect("begin");
    run(&mut session, "INSERT INTO items VALUES (1)").await.expect("write");

    let error = run(&mut session, "COMMIT").await.expect_err("disconnected");
    assert!(matches!(error, DriverError::Disconnected));
    assert!(!session.is_usable());

    let commits = outcomes_of(&h.audit, AuditOperationClass::TransactionCommit);
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].terminal_status, AuditTerminalStatus::Unknown);
    assert_eq!(commits[0].transaction_outcome, AuditTransactionOutcome::Unknown);
    assert!(h.audit_state.governed_writes_disabled());

    let close = session.close().await.expect_err("unknown outcome must be reported");
    assert!(matches!(close, DriverError::OperationOutcomeUnknown { .. }));
    let rollbacks = outcomes_of(&h.audit, AuditOperationClass::TransactionRollback);
    assert_eq!(rollbacks.len(), 1);
    assert_eq!(rollbacks[0].transaction_outcome, AuditTransactionOutcome::Unknown);
}

#[tokio::test]
async fn a_timed_out_commit_writes_a_timed_out_terminal_state_and_stays_open_for_retry() {
    let h = harness(
        SessionScript {
            fail_once_on: Some("COMMIT"),
            ..SessionScript::default()
        },
        false,
    );
    let mut session = h.guard.open_session().await.expect("open session");
    run(&mut session, "BEGIN").await.expect("begin");
    run(&mut session, "INSERT INTO items VALUES (1)").await.expect("write");

    assert!(matches!(run(&mut session, "COMMIT").await, Err(DriverError::TimedOut)));
    assert!(session.transaction_open());
    run(&mut session, "COMMIT").await.expect("retry commit");
    assert!(!session.transaction_open());

    let commits = outcomes_of(&h.audit, AuditOperationClass::TransactionCommit);
    assert_eq!(commits.len(), 2);
    assert_eq!(commits[0].terminal_status, AuditTerminalStatus::TimedOut);
    assert_eq!(commits[0].transaction_outcome, AuditTransactionOutcome::Pending);
    assert_eq!(commits[1].terminal_status, AuditTerminalStatus::Succeeded);
    assert_eq!(commits[1].transaction_outcome, AuditTransactionOutcome::Committed);
}

#[tokio::test]
async fn a_definite_commit_failure_closes_the_batch_instead_of_leaving_it_open() {
    let h = harness(
        SessionScript {
            query_error_on: Some("COMMIT"),
            ..SessionScript::default()
        },
        false,
    );
    let mut session = h.guard.open_session().await.expect("open session");
    run(&mut session, "BEGIN").await.expect("begin");
    run(&mut session, "INSERT INTO items VALUES (1)").await.expect("write");

    let error = run(&mut session, "COMMIT")
        .await
        .expect_err("deferred constraint failure");
    assert!(matches!(error, DriverError::Query { .. }), "{error:?}");
    assert!(
        !session.transaction_open(),
        "the engine already ended the transaction, so the batch must not stay open"
    );

    let commits = outcomes_of(&h.audit, AuditOperationClass::TransactionCommit);
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].terminal_status, AuditTerminalStatus::Failed);

    let new_batch_begin = run(&mut session, "BEGIN").await;
    assert!(
        new_batch_begin.is_ok(),
        "a fresh BEGIN must be accepted after the batch closed"
    );
}

#[tokio::test]
async fn read_snapshot_refusals_record_one_terminal_outcome_and_keep_the_snapshot_open() {
    let h = harness(SessionScript::default(), false);
    let mut session = h.guard.open_session().await.expect("open session");
    run(&mut session, "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .expect("begin");
    for sql in ["DELETE FROM items WHERE id = 1", "SELECT pg_advisory_lock(1)"] {
        let before = h.audit.events.lock().expect("events").len();
        assert!(matches!(run(&mut session, sql).await, Err(DriverError::ReadOnly)));
        let events = h.audit.events.lock().expect("events");
        let added = &events[before..];
        assert_eq!(added.len(), 1);
        assert_eq!(added[0].phase, AuditRecordPhase::Outcome);
        assert_eq!(added[0].terminal_status, AuditTerminalStatus::Denied);
        assert!(added[0].batch_id.is_some());
        assert!(session.transaction_open());
    }
    assert_eq!(
        *h.script.sent.lock().expect("sent"),
        vec!["BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY"]
    );
}

#[tokio::test]
async fn structural_session_refusals_record_one_terminal_outcome_without_dispatch() {
    for (driver, sql) in [
        ("postgres", "BEGIN READ ONLY"),
        ("mysql", "BEGIN READ ONLY"),
        ("mysql", "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY"),
        ("postgres", "SELECT 1; COMMIT"),
        ("postgres", "COMMIT"),
        ("postgres", "ROLLBACK"),
    ] {
        let h = harness_with_driver(SessionScript::default(), false, driver);
        let mut session = h.guard.open_session().await.expect("open session");
        assert!(
            matches!(run(&mut session, sql).await, Err(DriverError::PolicyDenied(_))),
            "{sql}"
        );
        assert!(h.script.sent.lock().expect("sent").is_empty());
        let events = h.audit.events.lock().expect("events");
        assert_eq!(events.len(), 1, "{sql}");
        assert_eq!(events[0].phase, AuditRecordPhase::Outcome);
        assert_eq!(events[0].terminal_status, AuditTerminalStatus::Denied);
    }
}

#[tokio::test]
async fn a_failed_refusal_audit_still_blocks_dispatch_and_preserves_the_open_snapshot() {
    let h = harness(SessionScript::default(), false);
    let mut session = h.guard.open_session().await.expect("open session");
    run(&mut session, "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .expect("begin");
    h.audit
        .failures
        .lock()
        .expect("failures")
        .push(AuditRecordPhase::Outcome);
    assert!(matches!(
        run(&mut session, "DELETE FROM items WHERE id = 1").await,
        Err(DriverError::PolicyDenied(_))
    ));
    assert_eq!(
        *h.script.sent.lock().expect("sent"),
        vec!["BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY"]
    );
    assert!(session.transaction_open());
    run(&mut session, "ROLLBACK").await.expect("rollback");
    assert!(!session.transaction_open());
}

#[tokio::test]
async fn a_nested_begin_and_a_retired_session_each_audit_their_refusal_once() {
    let h = harness(
        SessionScript {
            disconnect_on: Some("SELECT 1"),
            ..SessionScript::default()
        },
        false,
    );
    let mut session = h.guard.open_session().await.expect("open session");
    run(&mut session, "BEGIN").await.expect("begin");
    assert!(matches!(
        run(&mut session, "BEGIN").await,
        Err(DriverError::PolicyDenied(_))
    ));
    assert!(matches!(
        run(&mut session, "SELECT 1").await,
        Err(DriverError::Disconnected)
    ));
    assert!(matches!(
        run(&mut session, "SELECT 2").await,
        Err(DriverError::PolicyDenied(_))
    ));
    let events = h.audit.events.lock().expect("events");
    assert_eq!(
        events
            .iter()
            .filter(|event| event.phase == AuditRecordPhase::Outcome
                && event.terminal_status == AuditTerminalStatus::Denied)
            .count(),
        2
    );
    assert_eq!(*h.script.sent.lock().expect("sent"), vec!["BEGIN", "SELECT 1"]);
}

#[tokio::test]
async fn journal_lockdown_refusals_audit_without_dispatch_and_leave_rollback_available() {
    for (begin, sql) in [
        (true, "COMMIT"),
        (true, "INSERT INTO items VALUES (1)"),
        (false, "INSERT INTO items VALUES (1)"),
    ] {
        let h = harness(SessionScript::default(), false);
        let mut session = h.guard.open_session().await.expect("open session");
        if begin {
            run(&mut session, "BEGIN").await.expect("begin");
        }
        h.audit_state.disable_after_audit_failure();
        let before = h.audit.events.lock().expect("events").len();
        assert!(matches!(
            run(&mut session, sql).await,
            Err(DriverError::PolicyDenied(_))
        ));
        {
            let events = h.audit.events.lock().expect("events");
            assert_eq!(events.len() - before, 1, "{sql}");
            assert_eq!(events[before].terminal_status, AuditTerminalStatus::Denied);
            assert_eq!(events[before].phase, AuditRecordPhase::Outcome);
        }
        assert_eq!(h.script.sent.lock().expect("sent").len(), usize::from(begin));
        assert_eq!(session.transaction_open(), begin);
        if begin {
            run(&mut session, "ROLLBACK").await.expect("rollback");
            assert!(!session.transaction_open());
        }
    }
}

#[tokio::test]
async fn a_panicking_session_close_is_contained_and_reports_the_connection() {
    let h = harness(
        SessionScript {
            panic_on_close: true,
            ..SessionScript::default()
        },
        false,
    );
    let fault = Arc::new(super::fault::RecordingFault::default());
    let session = h
        .guard
        .clone()
        .with_fault_sink(fault.clone())
        .open_session()
        .await
        .expect("open session");

    let error = session.close().await.expect_err("a close panic becomes an error");

    assert!(matches!(error, DriverError::Internal(_)), "{error:?}");
    assert!(!error.to_string().contains("codec read past the end"));
    assert_eq!(*fault.operations.lock().expect("fault lock"), vec!["SESSION CLOSE"]);
}

fn secret_set(value: &str) -> QueryResult {
    QueryResult {
        columns: vec![ColumnInfo {
            name: "password".into(),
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
        rows: vec![vec![Value::Text(value.into())]].into(),
        truncated: false,
    }
}

const TWO_SETS: &str = "SELECT password FROM accounts";

async fn run_sets(
    session: &mut Box<dyn bookie_core::Session>,
    sql: &str,
) -> Result<bookie_core::QueryResultBatch, DriverError> {
    session
        .query_result_sets_params_controlled(sql, &[], &OperationControl::with_timeout(Duration::from_secs(5)))
        .await
}

#[tokio::test]
async fn a_session_batch_returns_every_result_set_in_order() {
    let h = harness(
        SessionScript {
            result_sets_on: Some(TWO_SETS),
            ..SessionScript::default()
        },
        false,
    );
    let mut session = h.guard.open_session().await.expect("open session");

    let batch = run_sets(&mut session, TWO_SETS).await.expect("batch");

    assert_eq!(batch.result_sets.len(), 2);
    assert_eq!(batch.result_sets[0].rows[0][0], Value::Text("first-secret".into()));
    assert_eq!(batch.result_sets[1].rows[0][0], Value::Text("second-secret".into()));
}

#[tokio::test]
async fn an_agent_sees_every_result_set_of_a_session_batch_masked() {
    let agent = Principal::Agent {
        token: "agent-token".into(),
        client: None,
        model: None,
    };
    let h = harness_with_principal(
        SessionScript {
            result_sets_on: Some(TWO_SETS),
            ..SessionScript::default()
        },
        false,
        "postgres",
        agent,
        Environment::Local,
    );
    let mut session = h.guard.open_session().await.expect("open session");

    let batch = run_sets(&mut session, TWO_SETS).await.expect("batch");

    for set in &batch.result_sets {
        assert_eq!(set.rows[0][0], Value::Text("***REDACTED***".into()));
    }
}

#[tokio::test]
async fn the_audit_outcome_of_a_session_batch_counts_the_rows_of_every_set() {
    let h = harness(
        SessionScript {
            result_sets_on: Some(TWO_SETS),
            ..SessionScript::default()
        },
        false,
    );
    let mut session = h.guard.open_session().await.expect("open session");

    run_sets(&mut session, TWO_SETS).await.expect("batch");

    let reads = outcomes_of(&h.audit, AuditOperationClass::Read);
    assert_eq!(reads.last().and_then(|event| event.rows_affected), Some(2));
}

#[tokio::test]
async fn a_session_write_audits_server_affected_rows_separately_from_returning_rows() {
    const SQL: &str = "INSERT INTO accounts VALUES (1) RETURNING id";
    let h = harness(
        SessionScript {
            result_sets_on: Some(SQL),
            query_rows_affected: Some(5),
            ..SessionScript::default()
        },
        false,
    );
    let mut session = h.guard.open_session().await.expect("open session");

    let result = run_sets(&mut session, SQL).await.expect("result");

    assert_eq!(result.retained_rows(), 2);
    assert_eq!(result.rows_affected, Some(5));
    let writes = outcomes_of(&h.audit, AuditOperationClass::Mutation);
    assert_eq!(writes.last().and_then(|event| event.rows_affected), Some(5));
}

#[tokio::test]
async fn a_single_result_statement_in_a_session_batch_call_keeps_working() {
    let h = harness(SessionScript::default(), false);
    let mut session = h.guard.open_session().await.expect("open session");

    let batch = run_sets(&mut session, "SELECT 1").await.expect("batch");

    assert_eq!(batch.result_sets.len(), 1);
    assert_eq!(*h.script.sent.lock().expect("sent lock"), vec!["SELECT 1"]);
}
