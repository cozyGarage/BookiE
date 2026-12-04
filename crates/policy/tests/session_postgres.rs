#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bookie_core::{ConnectOptions, Connection, DatabaseDriver, DriverError, Environment, OperationControl, Value};
use bookie_policy::{
    AuditError, AuditEvent, AuditOperationClass, AuditRecordPhase, AuditSink, AuditState, AuditTerminalStatus,
    AuditTransactionOutcome, AutoApproveSink, GuardContext, PolicyConfig, PolicyGuard, Principal,
};
use drivers_postgres::PgDriver;
use testcontainers::core::{IntoContainerPort, WaitFor};
use testcontainers::{ContainerAsync, GenericImage, ImageExt};
use testcontainers_modules::postgres::Postgres;
use testcontainers_modules::testcontainers::runners::AsyncRunner;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct CapturingAudit {
    events: Mutex<Vec<AuditEvent>>,
}

impl CapturingAudit {
    fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl AuditSink for CapturingAudit {
    async fn record(&self, event: AuditEvent) -> Result<(), AuditError> {
        self.events.lock().expect("event lock").push(event);
        Ok(())
    }
}

fn outcomes_of(audit: &CapturingAudit, class: AuditOperationClass) -> Vec<AuditEvent> {
    audit
        .events
        .lock()
        .expect("event lock")
        .iter()
        .filter(|event| event.operation_class == class && event.phase == AuditRecordPhase::Outcome)
        .cloned()
        .collect()
}

async fn start_pg() -> (ContainerAsync<Postgres>, ConnectOptions) {
    let container = Postgres::default()
        .with_tag("16-alpine")
        .with_network("bridge")
        .start()
        .await
        .expect("start postgres container");
    let host = container.get_host().await.expect("host").to_string();
    let port = container.get_host_port_ipv4(5432).await.expect("port");
    let opts = ConnectOptions {
        host,
        port,
        database: "postgres".into(),
        username: "postgres".into(),
        password: secrecy::SecretString::new("postgres".to_string().into()),
        tls: bookie_core::TlsConfig::disabled(),
        ..Default::default()
    };
    (container, opts)
}

async fn connect(opts: ConnectOptions) -> Box<dyn Connection> {
    PgDriver.connect(opts).await.expect("connect")
}

async fn start_pgbouncer(
    upstream: &ConnectOptions,
    postgres_container_ip: &std::net::IpAddr,
) -> (ContainerAsync<GenericImage>, ConnectOptions) {
    const PGBOUNCER_PORT: u16 = 6432;
    let container = GenericImage::new("edoburu/pgbouncer", "v1.24.1-p1")
        .with_wait_for(WaitFor::Nothing)
        .with_exposed_port(PGBOUNCER_PORT.tcp())
        // Use the default bridge for both services. PgBouncer reaches Postgres
        // by container IP, and the test reaches PgBouncer by its mapped port;
        // neither hop assumes that two containers share loopback.
        .with_network("bridge")
        .with_env_var("DB_HOST", postgres_container_ip.to_string())
        .with_env_var("DB_PORT", "5432")
        .with_env_var("DB_USER", "postgres")
        .with_env_var("DB_PASSWORD", "postgres")
        .with_env_var("DB_NAME", "*")
        .with_env_var("AUTH_TYPE", "scram-sha-256")
        .with_env_var("POOL_MODE", "transaction")
        .with_env_var("LISTEN_PORT", PGBOUNCER_PORT.to_string())
        .with_env_var("MAX_PREPARED_STATEMENTS", "200")
        .with_env_var("ADMIN_USERS", "postgres")
        .with_env_var("DEFAULT_POOL_SIZE", "5")
        .start()
        .await
        .expect("start pgbouncer");
    let options = ConnectOptions {
        host: container.get_host().await.expect("pgbouncer host").to_string(),
        port: container
            .get_host_port_ipv4(PGBOUNCER_PORT.tcp())
            .await
            .expect("published pgbouncer port"),
        ..upstream.clone()
    };
    (container, options)
}

async fn connect_pgbouncer_when_ready(
    options: &ConnectOptions,
    container: &ContainerAsync<GenericImage>,
) -> Box<dyn Connection> {
    let mut last_error = String::from("no connection attempt completed");
    for _ in 0..40 {
        match PgDriver.connect(options.clone()).await {
            Ok(connection) => match connection.query("SELECT 1").await {
                Ok(_) => return connection,
                Err(error) => last_error = format!("health query: {error}"),
            },
            Err(error) => last_error = format!("connect: {error}"),
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let stdout = container
        .stdout_to_vec()
        .await
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_else(|error| format!("could not read stdout: {error}"));
    let stderr = container
        .stderr_to_vec()
        .await
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_else(|error| format!("could not read stderr: {error}"));
    panic!("PgBouncer did not accept a connection: {last_error}; stdout: {stdout}; stderr: {stderr}");
}

async fn wait_for_active_query(observer: &dyn Connection, marker: &str) {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let result = observer
                .query(&format!(
                    "SELECT count(*)::bigint FROM pg_stat_activity WHERE pid <> pg_backend_pid() AND state = 'active' AND query LIKE '%{marker}%'"
                ))
                .await
                .expect("observe query dispatch");
            if matches!(result.rows.first().and_then(|row| row.first()), Some(Value::Int(count)) if *count > 0) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("query must reach PostgreSQL before cancellation");
}

fn no_timeout() -> OperationControl {
    OperationControl::new(CancellationToken::new(), None)
}

fn guard_context(audit: Arc<CapturingAudit>, audit_state: Arc<AuditState>) -> GuardContext {
    GuardContext {
        connection_id: Uuid::nil(),
        connection_name: "policy-session-postgres-test".into(),
        driver_id: "postgres".into(),
        environment: Environment::Local,
        read_only: false,
        principal: Principal::human_gui(),
        policy: Arc::new(PolicyConfig::default()),
        approval: Arc::new(AutoApproveSink),
        audit,
        audit_state,
    }
}

async fn run(session: &mut Box<dyn bookie_core::Session>, sql: &str) -> Result<bookie_core::QueryResult, DriverError> {
    session.query_params_controlled(sql, &[], &no_timeout()).await
}

#[tokio::test]
#[ignore = "requires docker"]
async fn guarded_completion_metadata_uses_each_postgres_sessions_search_path() {
    let (_container, opts) = start_pg().await;
    let raw = connect(opts).await;
    for statement in [
        "CREATE SCHEMA completion_first",
        "CREATE SCHEMA completion_second",
        "CREATE TABLE completion_first.search_path_probe (first_only INT)",
        "CREATE TABLE completion_second.search_path_probe (second_only INT)",
    ] {
        raw.execute(statement).await.expect("prepare search path fixture");
    }

    let audit = Arc::new(CapturingAudit::new());
    let guard = PolicyGuard::new(
        Arc::from(raw),
        guard_context(audit.clone(), Arc::new(AuditState::new())),
    );
    let mut first = guard.open_session().await.expect("open first session");
    let mut second = guard.open_session().await.expect("open second session");
    run(&mut first, "SET search_path TO completion_first, completion_second")
        .await
        .expect("set first session path");
    run(&mut second, "SET search_path TO completion_second, completion_first")
        .await
        .expect("set second session path");

    for (session, expected) in [(&mut first, "first_only"), (&mut second, "second_only")] {
        let columns = session
            .fetch_completion_columns_controlled(None, "search_path_probe", &no_timeout())
            .await
            .expect("governed completion lookup");
        assert_eq!(columns, [expected]);
    }

    let metadata = outcomes_of(&audit, AuditOperationClass::Read);
    assert_eq!(metadata.len(), 2);
    assert!(metadata.iter().all(|event| {
        event.decision_rule == "metadata_read" && event.terminal_status == AuditTerminalStatus::Succeeded
    }));
    first.close().await.expect("close first session");
    second.close().await.expect("close second session");
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_postgres_commit_after_savepoint_recovery_matches_the_audit_and_stored_rows() {
    let (_container, opts) = start_pg().await;
    let raw = connect(opts.clone()).await;
    raw.execute("CREATE TABLE savepoint_probe (id INT PRIMARY KEY)")
        .await
        .expect("create table");
    let audit = Arc::new(CapturingAudit::new());
    let guard = PolicyGuard::new(
        Arc::from(raw),
        guard_context(audit.clone(), Arc::new(AuditState::new())),
    );
    let mut session = guard.open_session().await.expect("open session");
    for sql in [
        "BEGIN",
        "SAVEPOINT outer_recovery",
        "INSERT INTO savepoint_probe VALUES (2)",
        "SAVEPOINT recovery",
    ] {
        run(&mut session, sql).await.expect("prepare transaction");
    }
    let error = run(&mut session, "SELECT 1 / 0").await.expect_err("abort transaction");
    assert!(matches!(error, DriverError::Query { sqlstate: Some(code), .. } if code == "22012"));
    for sql in [
        "ROLLBACK TO SAVEPOINT recovery",
        "INSERT INTO savepoint_probe VALUES (3)",
        "RELEASE SAVEPOINT recovery",
        "COMMIT",
    ] {
        run(&mut session, sql).await.expect("recover and commit");
    }
    session.close().await.expect("close");

    let fresh = connect(opts).await;
    let stored = fresh
        .query("SELECT id FROM savepoint_probe ORDER BY id")
        .await
        .expect("read committed rows");
    assert_eq!(stored.rows, vec![vec![Value::Int(2)], vec![Value::Int(3)]]);
    let commits = outcomes_of(&audit, AuditOperationClass::TransactionCommit);
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].terminal_status, AuditTerminalStatus::Succeeded);
    assert_eq!(commits[0].transaction_outcome, AuditTransactionOutcome::Committed);
    let writes = outcomes_of(&audit, AuditOperationClass::Mutation);
    assert_eq!(writes.len(), 2);
    assert!(commits[0].batch_id.is_some());
    assert!(writes.iter().all(|write| write.batch_id == commits[0].batch_id));
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_commit_on_a_server_aborted_postgres_transaction_is_audited_as_rolled_back() {
    let (_container, opts) = start_pg().await;
    let raw = connect(opts).await;
    raw.execute("CREATE TABLE d1_probe (id INT PRIMARY KEY)").await.unwrap();

    let audit = Arc::new(CapturingAudit::new());
    let audit_state = Arc::new(AuditState::new());
    let inner: Arc<dyn Connection> = Arc::from(raw);
    let guard = PolicyGuard::new(inner.clone(), guard_context(audit.clone(), audit_state.clone()));
    let mut session = guard.open_session().await.expect("open session");

    run(&mut session, "BEGIN").await.expect("begin");
    run(&mut session, "INSERT INTO d1_probe (id) VALUES (1)")
        .await
        .expect("first insert");
    let cancelled = session
        .query_params_controlled(
            "SELECT pg_sleep(5)",
            &[],
            &OperationControl::with_timeout(Duration::from_millis(300)),
        )
        .await;
    assert!(
        matches!(cancelled, Err(DriverError::TimedOut)),
        "the deadline must cancel the sleep server-side and abort the transaction: {cancelled:?}"
    );

    let commit = run(&mut session, "COMMIT").await;
    assert!(
        commit.is_ok(),
        "postgres accepts COMMIT on an aborted transaction and rolls back silently: {commit:?}"
    );
    session.close().await.expect("close");

    let commits = outcomes_of(&audit, AuditOperationClass::TransactionCommit);
    assert_eq!(commits.len(), 1);
    assert_eq!(
        commits[0].transaction_outcome,
        AuditTransactionOutcome::RolledBack,
        "the audit must record what postgres actually did, not what the client asked for"
    );
    assert_eq!(commits[0].terminal_status, AuditTerminalStatus::Succeeded);

    let after = inner
        .query("SELECT count(*)::bigint FROM d1_probe")
        .await
        .expect("verify row count");
    assert_eq!(after.rows, vec![vec![Value::Int(0)]]);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_read_scoped_agent_sleep_times_out_is_audited_and_keeps_its_session_usable() {
    let (_container, opts) = start_pg().await;
    let raw = connect(opts).await;
    let audit = Arc::new(CapturingAudit::new());
    let mut context = guard_context(audit.clone(), Arc::new(AuditState::new()));
    context.read_only = true;
    context.principal = Principal::Agent {
        token: "read-only".into(),
        client: None,
        model: None,
    };
    let guard = PolicyGuard::new(Arc::from(raw), context);
    let mut session = guard.open_session().await.expect("open agent session");

    let timed_out = session
        .query_params_controlled(
            "SELECT pg_sleep(5)",
            &[],
            &OperationControl::with_timeout(Duration::from_millis(300)),
        )
        .await;
    assert!(matches!(timed_out, Err(DriverError::TimedOut)), "{timed_out:?}");

    let recovered = session
        .query_params_controlled("SELECT 1", &[], &OperationControl::with_timeout(Duration::from_secs(2)))
        .await
        .expect("session remains usable after the server cancels pg_sleep");
    assert_eq!(recovered.rows, vec![vec![Value::Int(1)]]);
    session.close().await.expect("close agent session");

    let sleep_hash = audit.hash_sql("SELECT pg_sleep(5)").await.unwrap().value;
    let sleep_events = audit
        .events
        .lock()
        .expect("event lock")
        .iter()
        .filter(|event| event.sql_hash == sleep_hash)
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(sleep_events.len(), 2);
    assert_eq!(sleep_events[0].phase, AuditRecordPhase::Intent);
    assert_eq!(sleep_events[1].phase, AuditRecordPhase::Outcome);
    assert_eq!(sleep_events[0].operation_id, sleep_events[1].operation_id);
    assert_eq!(sleep_events[1].operation_class, AuditOperationClass::Read);
    assert!(matches!(&sleep_events[1].principal, Principal::Agent { .. }));
    assert_eq!(sleep_events[1].terminal_status, AuditTerminalStatus::TimedOut);
    assert_eq!(
        sleep_events[1].error_category,
        Some(bookie_policy::AuditErrorCategory::Timeout)
    );
}

#[tokio::test]
#[ignore = "requires docker"]
async fn cancelling_a_governed_write_through_pgbouncer_is_audited_and_not_replayed() {
    let (postgres, upstream) = start_pg().await;
    let postgres_container_ip = postgres.get_bridge_ip_address().await.expect("Postgres bridge IP");
    let admin = connect(upstream.clone()).await;
    admin
        .execute("CREATE TABLE governed_pool_write (id int PRIMARY KEY)")
        .await
        .expect("create write fixture");
    let observer = connect(upstream.clone()).await;
    let (pgbouncer, pooled_options) = start_pgbouncer(&upstream, &postgres_container_ip).await;
    let raw = connect_pgbouncer_when_ready(&pooled_options, &pgbouncer).await;
    let audit = Arc::new(CapturingAudit::new());
    let guard = PolicyGuard::new(
        Arc::from(raw),
        guard_context(audit.clone(), Arc::new(AuditState::new())),
    );
    let mut session = guard.open_session().await.expect("open governed pooler session");
    let statement = "WITH pause AS MATERIALIZED (SELECT pg_sleep(30)) INSERT INTO governed_pool_write SELECT 1 FROM pause RETURNING id /* bookie_governed_pgbouncer_write */";
    let token = CancellationToken::new();
    let control = OperationControl::new(token.clone(), None);
    let cancel_after_dispatch = async {
        wait_for_active_query(&*observer, "bookie_governed_pgbouncer_write").await;
        token.cancel();
    };
    let (result, ()) = tokio::join!(
        session.query_params_controlled(statement, &[], &control),
        cancel_after_dispatch
    );
    assert!(matches!(result, Err(DriverError::Cancelled)), "{result:?}");

    let statement_hash = audit.hash_sql(statement).await.expect("hash statement").value;
    let statement_events = audit
        .events
        .lock()
        .expect("event lock")
        .iter()
        .filter(|event| event.sql_hash == statement_hash)
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(statement_events.len(), 2, "one intent and one terminal outcome");
    assert_eq!(statement_events[0].phase, AuditRecordPhase::Intent);
    assert_eq!(statement_events[1].phase, AuditRecordPhase::Outcome);
    assert_eq!(statement_events[0].operation_id, statement_events[1].operation_id);
    assert_eq!(statement_events[1].terminal_status, AuditTerminalStatus::Cancelled);

    let stored = observer
        .query("SELECT count(*)::bigint FROM governed_pool_write")
        .await
        .expect("verify cancelled write was rolled back");
    assert_eq!(stored.rows, vec![vec![Value::Int(0)]]);
    assert_eq!(
        run(&mut session, "SELECT 1").await.unwrap().rows,
        vec![vec![Value::Int(1)]]
    );
    session.close().await.expect("close governed session");
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_commit_failing_on_a_deferred_constraint_closes_the_batch() {
    let (_container, opts) = start_pg().await;
    let raw = connect(opts).await;
    raw.execute("CREATE TABLE d2_parent (id INT PRIMARY KEY)")
        .await
        .unwrap();
    raw.execute(
        "CREATE TABLE d2_child (id INT PRIMARY KEY, parent_id INT REFERENCES d2_parent(id) DEFERRABLE INITIALLY DEFERRED)",
    )
    .await
    .unwrap();

    let audit = Arc::new(CapturingAudit::new());
    let audit_state = Arc::new(AuditState::new());
    let inner: Arc<dyn Connection> = Arc::from(raw);
    let guard = PolicyGuard::new(inner.clone(), guard_context(audit.clone(), audit_state.clone()));
    let mut session = guard.open_session().await.expect("open session");

    run(&mut session, "BEGIN").await.expect("begin");
    run(&mut session, "INSERT INTO d2_child (id, parent_id) VALUES (1, 999)")
        .await
        .expect("insert passes until the deferred check runs");
    assert!(session.transaction_open());

    let commit = run(&mut session, "COMMIT").await;
    assert!(
        commit.is_err(),
        "the deferred foreign key must fail exactly at commit time"
    );
    assert!(
        !session.transaction_open(),
        "a definite commit failure must close the batch instead of leaving it open"
    );

    run(&mut session, "BEGIN")
        .await
        .expect("a fresh transaction must be startable after the closed batch");
    session.close().await.expect("close");

    let commits = outcomes_of(&audit, AuditOperationClass::TransactionCommit);
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].terminal_status, AuditTerminalStatus::Failed);
    assert_eq!(commits[0].transaction_outcome, AuditTransactionOutcome::Failed);

    let after = inner
        .query("SELECT count(*)::bigint FROM d2_child")
        .await
        .expect("verify row count");
    assert_eq!(after.rows, vec![vec![Value::Int(0)]]);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn closing_a_session_with_an_open_transaction_rolls_it_back_on_real_postgres() {
    let (_container, opts) = start_pg().await;
    let raw = connect(opts.clone()).await;
    raw.execute("CREATE TABLE d8_probe (id INT PRIMARY KEY, v INT)")
        .await
        .unwrap();
    raw.execute("INSERT INTO d8_probe (id, v) VALUES (1, 1)").await.unwrap();

    let audit = Arc::new(CapturingAudit::new());
    let audit_state = Arc::new(AuditState::new());
    let inner: Arc<dyn Connection> = Arc::from(raw);
    let guard = PolicyGuard::new(inner, guard_context(audit.clone(), audit_state.clone()));
    let mut session = guard.open_session().await.expect("open session");

    run(&mut session, "BEGIN").await.expect("begin");
    run(&mut session, "UPDATE d8_probe SET v = 2 WHERE id = 1")
        .await
        .expect("write");

    session.close().await.expect("close");

    let rollbacks = outcomes_of(&audit, AuditOperationClass::TransactionRollback);
    assert_eq!(rollbacks.len(), 1);
    assert_eq!(rollbacks[0].transaction_outcome, AuditTransactionOutcome::RolledBack);
    assert!(!audit_state.governed_writes_disabled());

    let fresh = connect(opts).await;
    let after = fresh
        .query("SELECT v FROM d8_probe WHERE id = 1")
        .await
        .expect("verify row on a fresh connection");
    assert_eq!(after.rows, vec![vec![Value::Int(1)]]);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_read_only_repeatable_read_session_keeps_one_snapshot_across_offset_pages() {
    let (_container, opts) = start_pg().await;
    let raw = connect(opts.clone()).await;
    raw.execute("CREATE TABLE snapshot_probe (id INT PRIMARY KEY, payload TEXT NOT NULL)")
        .await
        .unwrap();
    raw.execute("INSERT INTO snapshot_probe VALUES (1, 'one'), (2, 'two'), (3, 'three')")
        .await
        .unwrap();

    let audit = Arc::new(CapturingAudit::new());
    let audit_state = Arc::new(AuditState::new());
    let inner: Arc<dyn Connection> = Arc::from(raw);
    let guard = PolicyGuard::new(inner, guard_context(audit.clone(), audit_state));
    let mut session = guard.open_session().await.expect("open session");

    run(&mut session, "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .expect("begin read snapshot");
    let first_page = run(
        &mut session,
        "SELECT id::bigint, payload FROM snapshot_probe ORDER BY id LIMIT 2 OFFSET 0",
    )
    .await
    .expect("first snapshot read");
    assert_eq!(
        first_page.rows,
        vec![
            vec![Value::Int(1), Value::Text("one".into())],
            vec![Value::Int(2), Value::Text("two".into())]
        ]
    );

    let writer = connect(opts).await;
    writer
        .execute("UPDATE snapshot_probe SET payload = 'two-updated' WHERE id = 2")
        .await
        .unwrap();
    writer.execute("DELETE FROM snapshot_probe WHERE id = 3").await.unwrap();
    writer
        .execute("INSERT INTO snapshot_probe VALUES (4, 'four')")
        .await
        .unwrap();

    let second_page = run(
        &mut session,
        "SELECT id::bigint, payload FROM snapshot_probe ORDER BY id LIMIT 2 OFFSET 2",
    )
    .await
    .expect("second snapshot read");
    assert_eq!(second_page.rows, vec![vec![Value::Int(3), Value::Text("three".into())]]);
    run(&mut session, "ROLLBACK").await.expect("close snapshot");
    session.close().await.expect("close session");

    let current = writer
        .query("SELECT id::bigint, payload FROM snapshot_probe ORDER BY id")
        .await
        .expect("verify writer state");
    assert_eq!(
        current.rows,
        vec![
            vec![Value::Int(1), Value::Text("one".into())],
            vec![Value::Int(2), Value::Text("two-updated".into())],
            vec![Value::Int(4), Value::Text("four".into())]
        ]
    );

    let reads = outcomes_of(&audit, AuditOperationClass::Read);
    assert_eq!(reads.len(), 3);
    assert_eq!(reads[0].terminal_status, AuditTerminalStatus::Succeeded);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_read_only_connection_cannot_enable_writes_with_begin_read_write() {
    let (_container, mut opts) = start_pg().await;
    opts.read_only = true;
    let raw = connect(opts.clone()).await;
    let audit = Arc::new(CapturingAudit::new());
    let mut context = guard_context(audit.clone(), Arc::new(AuditState::new()));
    context.read_only = true;
    let guard = PolicyGuard::new(Arc::from(raw), context);
    let mut session = guard.open_session().await.expect("open session");

    let begin = run(&mut session, "BEGIN READ WRITE").await;
    assert!(matches!(begin, Err(DriverError::PolicyDenied(_))), "{begin:?}");
    assert!(!session.transaction_open());
    assert!(run(&mut session, "SELECT lo_creat(-1)").await.is_err());
    run(&mut session, "BEGIN")
        .await
        .expect("default read-only transaction begins");
    assert!(session.transaction_open());
    assert!(run(&mut session, "SELECT lo_creat(-1)").await.is_err());
    run(&mut session, "ROLLBACK")
        .await
        .expect("close read-only transaction");
    session.close().await.expect("close session");

    let verify = connect(opts).await;
    let large_objects = verify
        .query("SELECT count(*)::bigint FROM pg_largeobject_metadata")
        .await
        .expect("read large object metadata");
    assert_eq!(large_objects.rows, vec![vec![Value::Int(0)]]);

    let events = audit.events.lock().expect("event lock");
    let denied = events
        .iter()
        .filter(|event| {
            event.phase == AuditRecordPhase::Outcome && event.terminal_status == AuditTerminalStatus::Denied
        })
        .count();
    assert_eq!(denied, 3);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn an_agent_cannot_expose_sensitive_sources_through_renamed_or_record_projections() {
    let (_container, opts) = start_pg().await;
    let raw = connect(opts).await;
    raw.execute("CREATE TABLE cards (pan TEXT NOT NULL, amount BIGINT NOT NULL)")
        .await
        .unwrap();
    raw.execute("INSERT INTO cards VALUES ('4111111111111111', 7)")
        .await
        .unwrap();
    let audit = Arc::new(CapturingAudit::new());
    let mut context = guard_context(audit, Arc::new(AuditState::new()));
    context.environment = Environment::Prod;
    context.principal = Principal::Agent {
        token: "mask-test".into(),
        client: None,
        model: None,
    };
    let guard = PolicyGuard::new(Arc::from(raw), context);
    for sql in [
        "SELECT d.p FROM (SELECT pan AS p FROM cards) d",
        "SELECT c.p FROM cards AS c(p, amount)",
        "SELECT CAST(c AS text) AS payload FROM cards c",
        "SELECT array_agg(c)::text AS payload FROM cards c",
        "SELECT (SELECT p FROM cards AS c(p, amount)) AS payload",
        "SELECT CAST(array_agg(c.*) AS text) AS payload FROM cards c",
    ] {
        let result = guard.query_params_controlled(sql, &[], &no_timeout()).await.unwrap();
        assert_eq!(result.rows, vec![vec![Value::Text("***REDACTED***".into())]], "{sql}");
    }
    let visible = guard
        .query_params_controlled("SELECT c.amount FROM cards c", &[], &no_timeout())
        .await
        .unwrap();
    assert_eq!(visible.rows, vec![vec![Value::Int(7)]]);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn an_agent_cannot_expose_sensitive_json_through_an_outer_alias() {
    let (_container, opts) = start_pg().await;
    let raw = connect(opts).await;
    raw.execute("CREATE TABLE cards (pan TEXT NOT NULL, amount BIGINT NOT NULL)")
        .await
        .unwrap();
    raw.execute("INSERT INTO cards VALUES ('4111111111111111', 7)")
        .await
        .unwrap();
    let mut context = guard_context(Arc::new(CapturingAudit::new()), Arc::new(AuditState::new()));
    context.environment = Environment::Prod;
    context.principal = Principal::Agent {
        token: "mask-test".into(),
        client: None,
        model: None,
    };
    let guard = PolicyGuard::new(Arc::from(raw), context);
    let result = guard
        .query_params_controlled(
            "SELECT outer_row.payload FROM (SELECT json_agg(card) AS payload FROM cards AS card) AS outer_row",
            &[],
            &no_timeout(),
        )
        .await
        .unwrap();

    assert_eq!(result.rows, vec![vec![Value::Text("***REDACTED***".into())]]);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn an_agent_cannot_expose_sensitive_columns_through_table_to_xml() {
    let (_container, opts) = start_pg().await;
    let raw = connect(opts).await;
    raw.execute("CREATE TABLE cards (pan TEXT NOT NULL, amount BIGINT NOT NULL)")
        .await
        .unwrap();
    raw.execute("INSERT INTO cards VALUES ('4111111111111111', 7)")
        .await
        .unwrap();
    let mut context = guard_context(Arc::new(CapturingAudit::new()), Arc::new(AuditState::new()));
    context.environment = Environment::Prod;
    context.principal = Principal::Agent {
        token: "mask-test".into(),
        client: None,
        model: None,
    };
    let guard = PolicyGuard::new(Arc::from(raw), context);

    let result = guard
        .query_params_controlled(
            "SELECT table_to_xml('cards'::regclass, true, false, '')",
            &[],
            &no_timeout(),
        )
        .await
        .unwrap();

    assert_eq!(result.rows, vec![vec![Value::Text("***REDACTED***".into())]]);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn typed_postgres_commit_reports_rollback_and_recovered_commit_with_matching_rows() {
    use bookie_core::SessionCommitOutcome;

    let (_container, opts) = start_pg().await;
    let raw = connect(opts.clone()).await;
    raw.execute("CREATE TABLE typed_commit_probe (id INT PRIMARY KEY)")
        .await
        .expect("create table");
    let audit = Arc::new(CapturingAudit::new());
    let guard = PolicyGuard::new(
        Arc::from(raw),
        guard_context(audit.clone(), Arc::new(AuditState::new())),
    );
    let mut session = guard.open_session().await.expect("open session");
    for (id, recover, expected, rows) in [
        (1, false, SessionCommitOutcome::RolledBack, 0),
        (2, true, SessionCommitOutcome::Committed, 1),
    ] {
        run(&mut session, "BEGIN").await.expect("begin");
        run(&mut session, &format!("INSERT INTO typed_commit_probe VALUES ({id})"))
            .await
            .expect("insert");
        run(&mut session, "SAVEPOINT recovery").await.expect("savepoint");
        run(&mut session, "SELECT 1 / 0").await.expect_err("abort transaction");
        if recover {
            run(&mut session, "ROLLBACK TO recovery").await.expect("recover");
        }
        assert_eq!(
            session.commit_controlled(&no_timeout()).await.expect("finish"),
            expected
        );
        let fresh = connect(opts.clone()).await;
        let stored = fresh
            .query("SELECT id FROM typed_commit_probe")
            .await
            .expect("read rows");
        assert_eq!(stored.rows.len(), rows);
        let outcomes = outcomes_of(&audit, AuditOperationClass::TransactionCommit);
        let expected_audit = match expected {
            SessionCommitOutcome::Committed => AuditTransactionOutcome::Committed,
            SessionCommitOutcome::RolledBack => AuditTransactionOutcome::RolledBack,
        };
        assert_eq!(
            outcomes.last().expect("commit audit").transaction_outcome,
            expected_audit
        );
    }
    session.close().await.expect("close");
}

#[tokio::test]
#[ignore = "requires docker"]
async fn cancelling_copy_after_the_server_receives_rows_is_audited_and_keeps_the_session() {
    let (_container, opts) = start_pg().await;
    let raw = connect(opts.clone()).await;
    for statement in [
        "CREATE TABLE copy_cancel_probe (id int PRIMARY KEY)",
        "CREATE FUNCTION hold_copy_row() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
            IF NEW.id = 2 THEN PERFORM pg_advisory_xact_lock(218062); END IF;
            RETURN NEW;
        END; $$",
        "CREATE TRIGGER hold_copy_row BEFORE INSERT ON copy_cancel_probe
            FOR EACH ROW EXECUTE FUNCTION hold_copy_row()",
    ] {
        raw.execute(statement).await.expect("prepare COPY fixture");
    }
    let observer = connect(opts).await;
    let mut blocker = observer.open_session().await.expect("open lock holder");
    run(&mut blocker, "SELECT pg_advisory_lock(218062)")
        .await
        .expect("hold the second row in its trigger");

    let audit = Arc::new(CapturingAudit::new());
    let guard = PolicyGuard::new(
        Arc::from(raw),
        guard_context(audit.clone(), Arc::new(AuditState::new())),
    );
    let mut session = guard.open_session().await.expect("open governed session");
    let backend = run(&mut session, "SELECT pg_backend_pid()").await.unwrap().rows[0][0].clone();
    let Value::Int(pid) = backend else {
        panic!("expected an integer backend PID");
    };
    let control = OperationControl::with_timeout(Duration::from_secs(30));
    let blocked = format!(
        "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE pid = {pid}
         AND wait_event_type = 'Lock' AND wait_event = 'advisory'
         AND query LIKE 'COPY copy_cancel_probe%')"
    );
    let stop = async {
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let activity = observer.query(&blocked).await.expect("observe COPY wait");
                if activity.rows[0][0] == Value::Bool(true) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("COPY must reach the second row before cancellation");
        control.cancellation_token().cancel();
    };
    let copy =
        session.query_result_sets_params_controlled("COPY copy_cancel_probe FROM STDIN;\n1\n2\n\\.", &[], &control);
    let (result, ()) = tokio::join!(copy, stop);
    assert!(matches!(result, Err(DriverError::Cancelled)));

    let outcomes = outcomes_of(&audit, AuditOperationClass::UnknownWrite);
    assert_eq!(outcomes.len(), 1);
    assert_eq!(outcomes[0].terminal_status, AuditTerminalStatus::Cancelled);
    assert!(
        audit
            .events
            .lock()
            .unwrap()
            .iter()
            .any(|event| { event.phase == AuditRecordPhase::Intent && event.operation_id == outcomes[0].operation_id })
    );
    assert_eq!(
        run(&mut session, "SELECT pg_backend_pid()").await.unwrap().rows[0][0],
        Value::Int(pid)
    );
    let stored = run(&mut session, "SELECT count(*) FROM copy_cancel_probe")
        .await
        .unwrap();
    assert_eq!(stored.rows[0][0], Value::Int(0), "the first row must also roll back");
    session.close().await.expect("close governed session");
    blocker.close().await.expect("release advisory lock");
}
