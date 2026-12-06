#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bookie_core::{ConnectOptions, Connection, DatabaseDriver, Environment, TlsConfig, Value};
use bookie_mcp::{ConnectionProvider, McpBridge, TokenPermissions, TokenStore, WriteMode};
use bookie_policy::{
    AuditError, AuditEvent, AuditRecordPhase, AuditSink, AuditState, AuditTerminalStatus, AutoApproveSink,
    GuardContext, PolicyConfig, PolicyGuard, Principal,
};
use bookie_storage::SavedConnection;
use drivers_mysql::MysqlDriver;
use testcontainers::{ContainerAsync, Image, ImageExt, core::ExecCommand, runners::AsyncRunner};
use testcontainers_modules::{mariadb::Mariadb, mysql::Mysql};
use uuid::Uuid;

const MYSQL_TEST_TAG: &str = "8.4.13";

struct Provider {
    saved: SavedConnection,
    connection: Arc<dyn Connection>,
}

#[async_trait]
impl ConnectionProvider for Provider {
    async fn list_saved_connections(&self) -> Result<Vec<SavedConnection>, String> {
        Ok(vec![self.saved.clone()])
    }

    async fn connection(&self, _: Uuid, _: Principal) -> Result<Arc<dyn Connection>, String> {
        Ok(self.connection.clone())
    }
}

struct Fixture<I: Image> {
    _container: ContainerAsync<I>,
    bridge: McpBridge,
    token: bookie_mcp::McpToken,
    connection_id: Uuid,
    connection: Arc<dyn Connection>,
    saved: SavedConnection,
    _directory: tempfile::TempDir,
    sql_cli: &'static str,
    sql_password_arg: &'static str,
}

async fn fixture() -> Fixture<Mysql> {
    let container = Mysql::default()
        .with_tag(MYSQL_TEST_TAG)
        .with_env_var("MYSQL_ROOT_PASSWORD", "bookie_test")
        .with_cmd([
            "--mysql-native-password=ON",
            "--authentication-policy=mysql_native_password",
        ])
        .start()
        .await
        .unwrap();
    fixture_with_container(container, "bookie_test", "mysql", "-pbookie_test").await
}

async fn mariadb_fixture() -> Fixture<Mariadb> {
    let container = Mariadb::default().start().await.unwrap();
    fixture_with_container(container, "", "mariadb", "--password=").await
}

async fn fixture_with_container<I: Image>(
    container: ContainerAsync<I>,
    password: &str,
    sql_cli: &'static str,
    sql_password_arg: &'static str,
) -> Fixture<I> {
    let host = container.get_host().await.unwrap().to_string();
    let port = container.get_host_port_ipv4(3306).await.unwrap();
    let connection = MysqlDriver
        .connect(ConnectOptions {
            host: host.clone(),
            port,
            database: "test".into(),
            username: "root".into(),
            password: secrecy::SecretString::new(password.to_string().into()),
            tls: TlsConfig::disabled(),
            ..Default::default()
        })
        .await
        .unwrap();
    for sql in [
        "CREATE TABLE legacy (id INT PRIMARY KEY, v INT) ENGINE=MyISAM",
        "CREATE TABLE modern (id INT PRIMARY KEY, v INT) ENGINE=InnoDB",
        "INSERT INTO legacy VALUES (1, 1)",
        "INSERT INTO modern VALUES (1, 1)",
    ] {
        connection.execute(sql).await.unwrap();
    }
    let connection: Arc<dyn Connection> = Arc::from(connection);
    let connection_id = Uuid::new_v4();
    let saved = SavedConnection {
        auth_source: None,
        id: connection_id,
        name: "MySQL preview fixture".into(),
        driver_id: "mysql".into(),
        host,
        port,
        socket_dir: None,
        socket_path: None,
        database: "test".into(),
        username: "root".into(),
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
    };
    let directory = tempfile::tempdir().unwrap();
    let tokens = Arc::new(TokenStore::open(directory.path().join("tokens.json")).unwrap());
    let (_metadata, plaintext) = tokens
        .issue("preview".into(), TokenPermissions::ReadWrite, vec![connection_id], None)
        .unwrap();
    let bridge = McpBridge::new(
        Arc::new(Provider {
            saved: saved.clone(),
            connection: connection.clone(),
        }),
        tokens,
    );
    let token = bridge.authenticate(&plaintext).unwrap();

    Fixture {
        _container: container,
        bridge,
        token,
        connection_id,
        connection,
        saved,
        _directory: directory,
        sql_cli,
        sql_password_arg,
    }
}

struct GuardedProvider {
    saved: SavedConnection,
    connection: Arc<dyn Connection>,
    audit: Arc<TestAudit>,
}

#[derive(Default)]
struct TestAudit(Mutex<Vec<AuditEvent>>);

#[async_trait]
impl AuditSink for TestAudit {
    async fn record(&self, event: AuditEvent) -> Result<(), AuditError> {
        self.0.lock().unwrap().push(event);
        Ok(())
    }
}

#[async_trait]
impl ConnectionProvider for GuardedProvider {
    async fn list_saved_connections(&self) -> Result<Vec<SavedConnection>, String> {
        Ok(vec![self.saved.clone()])
    }

    async fn connection(&self, _: Uuid, principal: Principal) -> Result<Arc<dyn Connection>, String> {
        Ok(Arc::new(PolicyGuard::new(
            self.connection.clone(),
            GuardContext {
                connection_id: self.saved.id,
                connection_name: self.saved.name.clone(),
                driver_id: "mysql".into(),
                environment: Environment::Local,
                read_only: false,
                principal,
                policy: Arc::new(PolicyConfig::default()),
                approval: Arc::new(AutoApproveSink),
                audit: self.audit.clone(),
                audit_state: Arc::new(AuditState::new()),
            },
        )))
    }
}

async fn guarded_bridge<I: Image>(fixture: &Fixture<I>, audit: Arc<TestAudit>) -> (McpBridge, bookie_mcp::McpToken) {
    let directory = tempfile::tempdir().unwrap();
    let tokens = Arc::new(TokenStore::open(directory.path().join("tokens.json")).unwrap());
    let (_, plaintext) = tokens
        .issue(
            "read only".into(),
            TokenPermissions::ReadOnly,
            vec![fixture.connection_id],
            None,
        )
        .unwrap();
    let bridge = McpBridge::new(
        Arc::new(GuardedProvider {
            saved: fixture.saved.clone(),
            connection: fixture.connection.clone(),
            audit,
        }),
        tokens,
    );
    let token = bridge.authenticate(&plaintext).unwrap();
    (bridge, token)
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_capped_mcp_read_is_audited_without_a_failure_and_the_connection_keeps_working() {
    let fixture = fixture().await;
    let audit = Arc::new(TestAudit::default());
    let (mut bridge, token) = guarded_bridge(&fixture, audit.clone()).await;
    bridge.max_rows = 1;

    let limited = bridge
        .execute_query(&token, fixture.connection_id, "SELECT 1 UNION ALL SELECT 2")
        .await
        .unwrap();
    assert!(limited.truncated);
    assert_eq!(limited.result_sets[0].rows.len(), 1);
    let next = bridge.execute_query(&token, fixture.connection_id, "SELECT 1").await;
    assert!(next.is_ok(), "{next:?}");

    let events = audit.0.lock().unwrap();
    assert!(
        events
            .iter()
            .filter(|event| event.phase == AuditRecordPhase::Outcome)
            .all(|event| event.terminal_status == AuditTerminalStatus::Succeeded),
        "{events:?}"
    );
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_timed_out_mcp_read_stops_and_the_connection_keeps_working() {
    let fixture = fixture().await;
    let audit = Arc::new(TestAudit::default());
    let (mut bridge, token) = guarded_bridge(&fixture, audit.clone()).await;
    bridge.query_timeout_secs = 1;

    let started = std::time::Instant::now();
    let slow = bridge
        .execute_query(
            &token,
            fixture.connection_id,
            "SELECT COUNT(*) FROM information_schema.columns a, information_schema.columns b, information_schema.columns c",
        )
        .await;
    assert!(slow.is_err(), "{slow:?}");
    assert!(started.elapsed() < std::time::Duration::from_secs(20));
    let next = bridge.execute_query(&token, fixture.connection_id, "SELECT 1").await;
    assert!(next.is_ok(), "{next:?}");

    let events = audit.0.lock().unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.phase == AuditRecordPhase::Outcome
                && event.terminal_status != AuditTerminalStatus::Succeeded),
        "{events:?}"
    );
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_read_only_mcp_query_and_view_cannot_write_through_a_mysql_function() {
    assert_read_only_mcp_query_and_view_cannot_write_through_a_function(fixture().await).await;
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_read_only_mcp_query_and_view_cannot_write_through_a_mariadb_function() {
    assert_read_only_mcp_query_and_view_cannot_write_through_a_function(mariadb_fixture().await).await;
}

async fn assert_read_only_mcp_query_and_view_cannot_write_through_a_function<I: Image>(fixture: Fixture<I>) {
    fixture
        .connection
        .execute("CREATE TABLE side_effect (id INT)")
        .await
        .unwrap();
    let mut setup = fixture
        ._container
        .exec(ExecCommand::new([
            fixture.sql_cli,
            "-uroot",
            fixture.sql_password_arg,
            "test",
            "--delimiter=//",
            "-e",
            "CREATE FUNCTION side_effect_write() RETURNS INT DETERMINISTIC MODIFIES SQL DATA BEGIN INSERT INTO side_effect VALUES (1); RETURN 1; END//",
        ]))
        .await
        .unwrap();
    let _ = setup.stdout_to_vec().await.unwrap();
    let stderr = setup.stderr_to_vec().await.unwrap();
    assert_eq!(
        setup.exit_code().await.unwrap(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&stderr)
    );
    fixture
        .connection
        .execute("CREATE VIEW side_effect_view AS SELECT side_effect_write() AS id")
        .await
        .unwrap();
    let mut setup = fixture
        ._container
        .exec(ExecCommand::new([
            fixture.sql_cli,
            "-uroot",
            fixture.sql_password_arg,
            "test",
            "--delimiter=//",
            "-e",
            "CREATE FUNCTION temp_side_effect_write() RETURNS INT DETERMINISTIC MODIFIES SQL DATA BEGIN INSERT INTO mcp_temp_side_effect VALUES (1); RETURN 1; END//",
        ]))
        .await
        .unwrap();
    let _ = setup.stdout_to_vec().await.unwrap();
    let stderr = setup.stderr_to_vec().await.unwrap();
    assert_eq!(
        setup.exit_code().await.unwrap(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&stderr)
    );
    let mut temp_probe = fixture
        ._container
        .exec(ExecCommand::new([
            fixture.sql_cli,
            "-uroot",
            fixture.sql_password_arg,
            "test",
            "-N",
            "-B",
            "-e",
            "CREATE TEMPORARY TABLE mcp_temp_side_effect (id INT) ENGINE=MEMORY; SELECT temp_side_effect_write()",
        ]))
        .await
        .unwrap();
    let temp_probe_stdout = String::from_utf8(temp_probe.stdout_to_vec().await.unwrap()).unwrap();
    let temp_probe_stderr = temp_probe.stderr_to_vec().await.unwrap();
    assert_eq!(
        temp_probe.exit_code().await.unwrap(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&temp_probe_stderr)
    );
    assert!(
        temp_probe_stdout.lines().any(|line| line.trim() == "1"),
        "{temp_probe_stdout}"
    );
    fixture
        .connection
        .execute("CREATE VIEW temp_side_effect_view AS SELECT temp_side_effect_write() AS id")
        .await
        .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let tokens = Arc::new(TokenStore::open(directory.path().join("tokens.json")).unwrap());
    let (_, plaintext) = tokens
        .issue(
            "read only".into(),
            TokenPermissions::ReadOnly,
            vec![fixture.connection_id],
            None,
        )
        .unwrap();
    let audit = Arc::new(TestAudit::default());
    let mut bridge = McpBridge::new(
        Arc::new(GuardedProvider {
            saved: fixture.saved.clone(),
            connection: fixture.connection.clone(),
            audit: audit.clone(),
        }),
        tokens,
    );
    let token = bridge.authenticate(&plaintext).unwrap();

    let ordinary_read = bridge.execute_query(&token, fixture.connection_id, "SELECT 1").await;
    assert!(ordinary_read.is_ok(), "{ordinary_read:?}");
    let rows = bridge
        .browse_table(&token, fixture.connection_id, None, "modern".into(), 0, 10)
        .await
        .unwrap();
    assert_eq!(rows.rows.len(), 1);
    bridge.max_rows = 1;
    let limited = bridge
        .execute_query(&token, fixture.connection_id, "SELECT 1 UNION ALL SELECT 2")
        .await
        .unwrap();
    assert!(limited.truncated);
    assert_eq!(limited.result_sets[0].rows.len(), 1);
    assert!(
        bridge
            .execute_query(&token, fixture.connection_id, "SELECT 1")
            .await
            .is_ok()
    );
    assert!(
        bridge
            .execute_query(&token, fixture.connection_id, "SELECT side_effect_write()")
            .await
            .is_err()
    );
    assert!(
        bridge
            .execute_query(&token, fixture.connection_id, "SELECT 1")
            .await
            .is_ok()
    );
    assert!(
        bridge
            .browse_table(&token, fixture.connection_id, None, "side_effect_view".into(), 0, 10)
            .await
            .is_err()
    );
    let pool_connection = MysqlDriver
        .connect(ConnectOptions {
            host: fixture.saved.host.clone(),
            port: fixture.saved.port,
            database: "test".into(),
            username: "root".into(),
            password: secrecy::SecretString::new("bookie_test".to_string().into()),
            tls: TlsConfig::disabled(),
            ..Default::default()
        })
        .await
        .unwrap();
    let control = bookie_core::OperationControl::with_timeout(std::time::Duration::from_secs(30));
    let mut session = pool_connection.open_pooled_session_controlled(&control).await.unwrap();
    session
        .query_params_controlled(
            "CREATE TEMPORARY TABLE mcp_temp_side_effect (id INT) ENGINE=MEMORY",
            &[],
            &control,
        )
        .await
        .unwrap();
    let backend_before_reset = session
        .query_params_controlled("SELECT CONNECTION_ID()", &[], &control)
        .await
        .unwrap()
        .rows[0][0]
        .clone();
    session.close().await.unwrap();

    let mut session = pool_connection.open_pooled_session_controlled(&control).await.unwrap();
    let backend_after_reset = session
        .query_params_controlled("SELECT CONNECTION_ID()", &[], &control)
        .await
        .unwrap()
        .rows[0][0]
        .clone();
    assert_eq!(
        backend_after_reset, backend_before_reset,
        "the pool should reuse its idle backend"
    );
    assert!(
        session
            .query_params_controlled("SELECT COUNT(*) FROM mcp_temp_side_effect", &[], &control)
            .await
            .is_err(),
        "the temporary table must not survive the pool reset"
    );
    session.close().await.unwrap();
    let temp_view = bridge
        .execute_query(&token, fixture.connection_id, "SELECT * FROM temp_side_effect_view")
        .await;
    assert!(temp_view.is_err(), "{temp_view:?}");
    assert!(
        bridge
            .execute_query(&token, fixture.connection_id, "SELECT 1")
            .await
            .is_ok()
    );
    let result = fixture
        .connection
        .query("SELECT COUNT(*) FROM side_effect")
        .await
        .unwrap();
    assert_eq!(result.rows[0][0], Value::Int(0));
    let events = audit.0.lock().unwrap();
    assert!(events.iter().any(
        |event| event.phase == AuditRecordPhase::Outcome && event.terminal_status == AuditTerminalStatus::Succeeded
    ));
    assert!(
        events
            .iter()
            .any(|event| event.phase == AuditRecordPhase::Outcome
                && event.terminal_status == AuditTerminalStatus::Failed)
    );
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_preview_is_refused_for_a_myisam_table_and_still_runs_for_innodb() {
    let fixture = fixture().await;
    let (bridge, token, connection_id, connection) = (
        &fixture.bridge,
        &fixture.token,
        fixture.connection_id,
        &fixture.connection,
    );

    let refused = bridge
        .execute_write(
            token,
            connection_id,
            "UPDATE legacy SET v = 2 WHERE id = 1",
            WriteMode::Preview,
        )
        .await;
    let allowed = bridge
        .execute_write(
            token,
            connection_id,
            "UPDATE modern SET v = 2 WHERE id = 1",
            WriteMode::Preview,
        )
        .await;

    assert!(refused.is_err(), "a MyISAM preview cannot be rolled back: {refused:?}");
    assert!(format!("{allowed:?}").contains("rolled_back: true"), "{allowed:?}");
    let rows = connection
        .query("SELECT (SELECT v FROM legacy), (SELECT v FROM modern)")
        .await
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Int(1), Value::Int(1)]]);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_preview_is_refused_for_statements_that_commit_on_their_own_and_nothing_runs() {
    let fixture = fixture().await;
    let (bridge, token, connection_id, connection) = (
        &fixture.bridge,
        &fixture.token,
        fixture.connection_id,
        &fixture.connection,
    );
    for sql in [
        "TRUNCATE TABLE modern",
        "ALTER TABLE modern ADD COLUMN note INT",
        "CREATE TABLE created_by_preview (id INT)",
        "DROP TABLE modern",
        "UPDATE modern SET v = 2 WHERE id = 1; DROP TABLE modern",
        "DELETE FROM modern WHERE id = 1; COMMIT",
    ] {
        let refused = bridge
            .execute_write_structured(token, connection_id, sql, WriteMode::Preview)
            .await;
        let Err(error) = refused else {
            panic!("{sql} must not be previewed: {refused:?}");
        };
        assert_eq!(error.code, "preview_not_transactional", "{sql}: {error:?}");
    }
    let rows = connection
        .query("SELECT (SELECT COUNT(*) FROM modern), (SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = DATABASE() AND table_name = 'created_by_preview'), (SELECT COUNT(*) FROM information_schema.columns WHERE table_schema = DATABASE() AND table_name = 'modern' AND column_name = 'note')")
        .await
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Int(1), Value::Int(0), Value::Int(0)]]);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_preview_is_refused_for_a_myisam_table_in_another_database() {
    let fixture = fixture().await;
    let (bridge, token, connection_id, connection) = (
        &fixture.bridge,
        &fixture.token,
        fixture.connection_id,
        &fixture.connection,
    );
    for sql in [
        "CREATE DATABASE other_db",
        "CREATE TABLE other_db.legacy_elsewhere (id INT PRIMARY KEY, v INT) ENGINE=MyISAM",
        "INSERT INTO other_db.legacy_elsewhere VALUES (1, 1)",
    ] {
        connection.execute(sql).await.unwrap();
    }
    let refused = bridge
        .execute_write_structured(
            token,
            connection_id,
            "UPDATE other_db.legacy_elsewhere SET v = 2 WHERE id = 1",
            WriteMode::Preview,
        )
        .await;
    let Err(error) = refused else {
        panic!("a MyISAM preview in another database cannot be rolled back: {refused:?}");
    };
    assert_eq!(error.code, "preview_not_transactional", "{error:?}");
    let rows = connection
        .query("SELECT v FROM other_db.legacy_elsewhere WHERE id = 1")
        .await
        .unwrap()
        .rows;
    assert_eq!(rows, vec![vec![Value::Int(1)]]);
    connection
        .execute("CREATE TABLE other_db.modern_elsewhere (id INT PRIMARY KEY, v INT) ENGINE=InnoDB")
        .await
        .unwrap();
    connection
        .execute("INSERT INTO other_db.modern_elsewhere VALUES (1, 1)")
        .await
        .unwrap();
    let refused_system = bridge
        .execute_write_structured(
            token,
            connection_id,
            "UPDATE performance_schema.setup_consumers SET enabled = 'YES' WHERE name = 'events_waits_current'",
            WriteMode::Preview,
        )
        .await;
    let Err(error) = refused_system else {
        panic!("a preview of a performance_schema write cannot be rolled back: {refused_system:?}");
    };
    assert_eq!(error.code, "preview_not_transactional", "{error:?}");
    for sql in [
        "UPDATE other_db.modern_elsewhere SET v = 2 WHERE id = 1",
        "UPDATE modern SET v = (SELECT COUNT(*) FROM information_schema.tables) WHERE id = 1",
    ] {
        let allowed = bridge
            .execute_write_structured(token, connection_id, sql, WriteMode::Preview)
            .await;
        assert!(
            format!("{allowed:?}").contains("rolled_back: true"),
            "{sql}: {allowed:?}"
        );
    }
}
