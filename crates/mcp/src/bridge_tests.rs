use std::sync::Arc;

use super::{
    EngineCheck, McpBridge, McpLimits, count_from_value, count_statement, nontransactional_engine_check,
    preview_may_implicitly_commit, sql_looks_like_write, validated_identifier,
};
use crate::tokens::TokenStore;
use bookie_core::Value;
use std::sync::atomic::{AtomicUsize, Ordering};

struct UnverifiedProvider {
    connection_calls: AtomicUsize,
}

#[async_trait::async_trait]
impl super::ConnectionProvider for UnverifiedProvider {
    async fn list_saved_connections(&self) -> Result<Vec<bookie_storage::SavedConnection>, String> {
        Ok(Vec::new())
    }

    async fn connection(
        &self,
        _connection_id: uuid::Uuid,
        _principal: bookie_policy::Principal,
    ) -> Result<Arc<dyn bookie_core::Connection>, String> {
        self.connection_calls.fetch_add(1, Ordering::Relaxed);
        Err("unchecked connection was requested".into())
    }
}

#[tokio::test]
async fn default_driver_bound_open_does_not_fall_back_to_unchecked_connection() {
    let provider = UnverifiedProvider {
        connection_calls: AtomicUsize::new(0),
    };
    let result = super::ConnectionProvider::connection_for_driver(
        &provider,
        uuid::Uuid::new_v4(),
        bookie_policy::Principal::human_gui(),
        "postgres",
    )
    .await;

    assert!(result.is_err());
    assert_eq!(provider.connection_calls.load(Ordering::Relaxed), 0);
}

struct NoProvider;

#[async_trait::async_trait]
impl super::ConnectionProvider for NoProvider {
    async fn list_saved_connections(&self) -> Result<Vec<bookie_storage::SavedConnection>, String> {
        Ok(Vec::new())
    }
    async fn connection(
        &self,
        _connection_id: uuid::Uuid,
        _principal: bookie_policy::Principal,
    ) -> Result<Arc<dyn bookie_core::Connection>, String> {
        Err("no connections in this test".into())
    }
}

struct SavedDataQueryProvider {
    connection_id: uuid::Uuid,
    driver_id: &'static str,
}

#[async_trait::async_trait]
impl super::ConnectionProvider for SavedDataQueryProvider {
    async fn list_saved_connections(&self) -> Result<Vec<bookie_storage::SavedConnection>, String> {
        Ok(vec![
            serde_json::from_value(serde_json::json!({
                "id": self.connection_id,
                "name": self.driver_id,
                "driver_id": self.driver_id,
                "host": "localhost",
                "port": if self.driver_id == "oracle" { 1521 } else { 9000 },
                "database": "test",
                "username": "test"
            }))
            .unwrap(),
        ])
    }

    async fn connection(
        &self,
        _connection_id: uuid::Uuid,
        _principal: bookie_policy::Principal,
    ) -> Result<Arc<dyn bookie_core::Connection>, String> {
        Err(format!(
            "{} data connection should not be opened for tools:read",
            self.driver_id
        ))
    }
}

struct EngineSwappedProvider {
    connection_id: uuid::Uuid,
    asked_for: std::sync::Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl super::ConnectionProvider for EngineSwappedProvider {
    async fn list_saved_connections(&self) -> Result<Vec<bookie_storage::SavedConnection>, String> {
        SavedDataQueryProvider {
            connection_id: self.connection_id,
            driver_id: "postgres",
        }
        .list_saved_connections()
        .await
    }

    async fn connection(
        &self,
        _connection_id: uuid::Uuid,
        _principal: bookie_policy::Principal,
    ) -> Result<Arc<dyn bookie_core::Connection>, String> {
        Err("a data query must not open without naming its authorized engine".into())
    }

    async fn connection_for_driver(
        &self,
        _connection_id: uuid::Uuid,
        _principal: bookie_policy::Principal,
        driver_id: &str,
    ) -> Result<Arc<dyn bookie_core::Connection>, String> {
        self.asked_for.lock().unwrap().push(driver_id.to_string());
        Err("the open connection is a duckdb connection".into())
    }
}

#[tokio::test]
async fn data_queries_open_only_a_connection_of_the_authorized_engine() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(TokenStore::open(dir.path().join("tokens.json")).unwrap());
    let connection_id = uuid::Uuid::new_v4();
    let (_, bearer) = store
        .issue(
            "reader".into(),
            crate::auth::TokenPermissions::ReadOnly,
            vec![connection_id],
            None,
        )
        .unwrap();
    let provider = Arc::new(EngineSwappedProvider {
        connection_id,
        asked_for: std::sync::Mutex::new(Vec::new()),
    });
    let bridge = McpBridge::new(provider.clone(), store);
    let token = bridge.authenticate(&bearer).unwrap();

    let query = bridge
        .execute_query(&token, connection_id, "SELECT 1")
        .await
        .unwrap_err();
    let browse = bridge
        .browse_table(&token, connection_id, None, "items".into(), 0, 10)
        .await
        .unwrap_err();

    assert!(query.contains("duckdb"), "{query}");
    assert!(browse.contains("duckdb"), "{browse}");
    assert_eq!(*provider.asked_for.lock().unwrap(), vec!["postgres", "postgres"]);
}

#[tokio::test]
async fn a_preview_opens_only_a_connection_of_the_engine_its_checks_assume() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(TokenStore::open(dir.path().join("tokens.json")).unwrap());
    let connection_id = uuid::Uuid::new_v4();
    let (_, bearer) = store
        .issue(
            "writer".into(),
            crate::auth::TokenPermissions::ReadWrite,
            vec![connection_id],
            None,
        )
        .unwrap();
    let provider = Arc::new(EngineSwappedProvider {
        connection_id,
        asked_for: std::sync::Mutex::new(Vec::new()),
    });
    let bridge = McpBridge::new(provider.clone(), store);
    let token = bridge.authenticate(&bearer).unwrap();

    let outcome = bridge
        .execute_write_structured(
            &token,
            connection_id,
            "CREATE TABLE t (id int)",
            super::WriteMode::Preview,
        )
        .await;

    assert!(outcome.is_err());
    assert_eq!(*provider.asked_for.lock().unwrap(), vec!["postgres"]);
}

#[test]
fn bridge_shutdown_cancels_every_owned_operation_control() {
    let dir = tempfile::tempdir().unwrap();
    let tokens = Arc::new(TokenStore::open(dir.path().join("tokens.json")).unwrap());
    let shutdown = tokio_util::sync::CancellationToken::new();
    let bridge = McpBridge::with_shutdown_token(Arc::new(NoProvider), tokens, shutdown);
    let control = bridge.operation_control();

    bridge.shutdown();

    assert!(control.cancellation_token().is_cancelled());
    assert!(bridge.operation_control().cancellation_token().is_cancelled());
}

/// H-adjacent finding: a failed authenticate never resolves to a token
/// id, so it never reached the per-token rate limiter and could be
/// retried without bound, each attempt taking the token store's
/// cross-process file lock.
#[test]
fn repeated_failed_authentication_is_rate_limited_even_with_no_valid_token() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(TokenStore::open(dir.path().join("tokens.json")).unwrap());
    let bridge = McpBridge::with_limits(
        Arc::new(NoProvider),
        store,
        McpLimits {
            requests_per_minute: 2,
            ..McpLimits::default()
        },
    );

    assert!(bridge.authenticate("guess-1").is_err());
    assert!(bridge.authenticate("guess-2").is_err());
    let third = bridge.authenticate("guess-3").unwrap_err();
    assert!(third.contains("rate limit"), "{third}");
}

#[test]
fn rate_limited_guesses_do_not_wait_for_the_token_store_lock() {
    use std::fs::OpenOptions;
    use std::sync::mpsc;
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(TokenStore::open(dir.path().join("tokens.json")).unwrap());
    let bridge = Arc::new(McpBridge::with_limits(
        Arc::new(NoProvider),
        store.clone(),
        McpLimits {
            requests_per_minute: 1,
            ..McpLimits::default()
        },
    ));
    assert!(bridge.authenticate("guess-1").is_err());

    let lock_path = store.path().with_file_name("tokens.json.lock");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)
        .unwrap();
    lock.lock().unwrap();
    let (started, was_started) = mpsc::channel();
    let (completed, result) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        started.send(()).unwrap();
        completed.send(bridge.authenticate("guess-2")).unwrap();
    });
    was_started.recv().unwrap();
    let outcome = result.recv_timeout(Duration::from_secs(1));
    drop(lock);
    worker.join().unwrap();

    assert!(matches!(outcome, Ok(Err(error)) if error.contains("rate limit")));
}

#[test]
fn valid_tokens_are_not_throttled_by_the_failed_attempt_budget() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(TokenStore::open(dir.path().join("tokens.json")).unwrap());
    let (_meta, plaintext) = store
        .issue("agent".into(), crate::auth::TokenPermissions::ReadOnly, vec![], None)
        .unwrap();
    let bridge = McpBridge::with_limits(
        Arc::new(NoProvider),
        store,
        McpLimits {
            requests_per_minute: 2,
            ..McpLimits::default()
        },
    );

    for _ in 0..5 {
        bridge
            .authenticate(&plaintext)
            .expect("a valid token keeps authenticating");
    }
    assert!(bridge.authenticate("guess-1").is_err());
    assert!(bridge.authenticate("guess-2").is_err());
    let third = bridge.authenticate("guess-3").unwrap_err();
    assert!(third.contains("rate limit"), "{third}");
}

#[test]
fn a_valid_token_still_authenticates_after_the_failed_attempt_budget_is_spent() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(TokenStore::open(dir.path().join("tokens.json")).unwrap());
    let (_meta, plaintext) = store
        .issue("agent".into(), crate::auth::TokenPermissions::ReadOnly, vec![], None)
        .unwrap();
    let bridge = McpBridge::with_limits(
        Arc::new(NoProvider),
        store,
        McpLimits {
            requests_per_minute: 2,
            ..McpLimits::default()
        },
    );

    for guess in ["guess-1", "guess-2", "guess-3", "guess-4"] {
        assert!(bridge.authenticate(guess).is_err());
    }
    bridge
        .authenticate(&plaintext)
        .expect("another caller's failures cannot lock out a valid token");
}

#[test]
fn a_token_issued_by_another_store_survives_a_spent_failed_attempt_budget() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tokens.json");
    let store = Arc::new(TokenStore::open(path.clone()).unwrap());
    let issuer = TokenStore::open(path).unwrap();
    let bridge = McpBridge::with_limits(
        Arc::new(NoProvider),
        store,
        McpLimits {
            requests_per_minute: 2,
            ..McpLimits::default()
        },
    );

    for guess in ["guess-1", "guess-2", "guess-3", "guess-4"] {
        assert!(bridge.authenticate(guess).is_err());
    }
    let (_, plaintext) = issuer
        .issue("agent".into(), crate::auth::TokenPermissions::ReadOnly, vec![], None)
        .unwrap();

    bridge
        .authenticate(&plaintext)
        .expect("a token added by another process is still valid");
}

#[test]
fn a_count_statement_quotes_the_target_for_the_engine() {
    assert_eq!(
        count_statement("postgres", Some("public"), "items").unwrap(),
        "SELECT COUNT(*) AS row_count FROM \"public\".\"items\""
    );
    assert_eq!(
        count_statement("mysql", None, "items").unwrap(),
        "SELECT COUNT(*) AS row_count FROM `items`"
    );
    assert_eq!(
        count_statement("mssql", None, "it]ems").unwrap(),
        "SELECT COUNT_BIG(*) AS row_count FROM [it]]ems]"
    );
}

#[test]
fn a_hostile_identifier_cannot_escape_its_quotes() {
    let sql = count_statement("postgres", None, "items\"; TRUNCATE users --").unwrap();
    assert_eq!(
        sql,
        "SELECT COUNT(*) AS row_count FROM \"items\"\"; TRUNCATE users --\""
    );
    assert!(validated_identifier("").is_err());
    assert!(validated_identifier("  ").is_err());
    assert!(validated_identifier("items\nitems").is_err());
    assert!(validated_identifier("items\0").is_err());
    assert!(validated_identifier(&"x".repeat(1024)).is_err());
}

#[test]
fn only_a_non_negative_integer_count_is_accepted() {
    assert_eq!(count_from_value(&Value::Int(7)).unwrap(), 7);
    assert_eq!(
        count_from_value(&Value::Int(i64::from(i32::MAX) + 1)).unwrap(),
        2_147_483_648
    );
    assert_eq!(count_from_value(&Value::Decimal(12.into())).unwrap(), 12);
    assert!(count_from_value(&Value::Int(-1)).is_err());
    assert!(count_from_value(&Value::Text("7".into())).is_err());
    assert!(count_from_value(&Value::Null).is_err());
}

#[test]
fn the_default_limits_are_the_values_the_bridge_has_always_used() {
    let limits = McpLimits::default();
    assert_eq!(limits.requests_per_minute, 120);
    assert_eq!(limits.max_rows, 500);
    assert_eq!(limits.query_timeout_secs, 30);
}

#[test]
fn only_a_provable_read_skips_the_write_scope_check() {
    for sql in ["SELECT 1", "SELECT id FROM t WHERE id = 1"] {
        assert!(!sql_looks_like_write(sql, "postgres"), "{sql}");
    }
    for sql in [
        "DELETE FROM t WHERE id = 1",
        "CREATE TABLE t (id int)",
        "SELECT pg_read_file('/etc/passwd')",
        "COPY t TO PROGRAM 'sh'",
        "this is not sql at all",
        "",
    ] {
        assert!(sql_looks_like_write(sql, "postgres"), "{sql}");
    }
}

#[test]
fn external_source_functions_need_the_write_scope_on_clickhouse_and_sql_server() {
    for sql in [
        "SELECT * FROM file('/etc/passwd', 'CSV')",
        "SELECT * FROM `url`('http://x', 'CSV')",
        "SELECT * FROM s3('https://b/x.csv', 'CSV')",
        "SELECT * FROM remote('h', db.t)",
    ] {
        assert!(sql_looks_like_write(sql, "clickhouse"), "{sql}");
    }
    for sql in [
        "SELECT * FROM OPENROWSET('SQLNCLI', 'Server=o;', 'SELECT 1') AS d",
        "SELECT * FROM [OPENQUERY](linked, 'SELECT 1')",
        "SELECT * FROM OPENDATASOURCE('SQLNCLI', 'Data Source=o;').db.dbo.t",
    ] {
        assert!(sql_looks_like_write(sql, "mssql"), "{sql}");
    }
    assert!(!sql_looks_like_write("SELECT file FROM t", "clickhouse"));
    assert!(!sql_looks_like_write("SELECT * FROM dbo.t", "mssql"));
}

#[test]
fn unknown_mysql_and_oracle_functions_require_the_write_scope() {
    for (sql, driver) in [
        ("SELECT purge_old_orders()", "mysql"),
        ("SELECT app.purge_old_orders() FROM dual", "oracle"),
    ] {
        assert!(sql_looks_like_write(sql, driver), "{driver}: {sql}");
    }
    for (sql, driver) in [
        ("SELECT LOWER(name) FROM orders", "mysql"),
        ("SELECT LOWER(name) FROM orders", "oracle"),
    ] {
        assert!(!sql_looks_like_write(sql, driver), "{driver}: {sql}");
    }
}

#[test]
fn unknown_clickhouse_functions_require_the_write_scope() {
    for sql in ["SELECT app.purge_old_orders()", "SELECT * FROM app.external_rows()"] {
        assert!(sql_looks_like_write(sql, "clickhouse"), "{sql}");
    }
    for sql in ["SELECT count() FROM orders", "SELECT number FROM numbers(10)"] {
        assert!(!sql_looks_like_write(sql, "clickhouse"), "{sql}");
    }
}

#[test]
fn a_mysql_preview_is_refused_for_statements_that_implicitly_commit() {
    for sql in [
        "DROP TABLE orders",
        "ALTER TABLE orders ADD COLUMN note text",
        "TRUNCATE TABLE orders",
        "CREATE TABLE copy_of_orders (id int)",
        "RENAME TABLE orders TO old_orders",
        "CREATE INDEX idx_orders_id ON orders (id)",
        "DROP DATABASE shop",
        "COMMIT",
        "START TRANSACTION",
        "LOCK TABLES orders WRITE",
        "GRANT ALL ON *.* TO 'u'@'%'",
        "this is not sql",
        "UPDATE orders SET note = 'x' WHERE id = 1; DROP TABLE orders",
        "DELETE FROM orders WHERE id = 1; COMMIT",
        "SET autocommit = 1",
    ] {
        assert!(preview_may_implicitly_commit("mysql", sql), "{sql}");
    }
}

#[test]
fn a_mysql_preview_still_runs_for_plain_row_changes() {
    for sql in [
        "UPDATE orders SET note = 'x' WHERE id = 1",
        "DELETE FROM orders WHERE id = 1",
        "INSERT INTO orders (id) VALUES (1)",
        "SELECT * FROM orders",
    ] {
        assert!(!preview_may_implicitly_commit("mysql", sql), "{sql}");
    }
}

#[test]
fn engines_with_transactional_ddl_are_not_refused_for_ddl() {
    for driver in ["postgres", "sqlite"] {
        assert!(!preview_may_implicitly_commit(driver, "DROP TABLE orders"), "{driver}");
    }
}

fn engine_query(sql: &str) -> String {
    match nontransactional_engine_check("mysql", sql) {
        EngineCheck::Query(query) => query,
        _ => String::new(),
    }
}

#[test]
fn an_unqualified_table_is_checked_in_the_current_database() {
    let query = engine_query("UPDATE legacy SET v = 2 WHERE id = 1");
    assert!(
        query.contains("table_schema = DATABASE() AND table_name = 'legacy'"),
        "{query}"
    );
}

#[test]
fn a_schema_qualified_table_is_checked_in_its_own_database() {
    let query = engine_query("UPDATE other_db.legacy SET v = 2 WHERE id = 1");
    assert!(
        query.contains("table_schema = 'other_db' AND table_name = 'legacy'"),
        "{query}"
    );
    assert!(
        !query.contains("table_schema = DATABASE() AND table_name = 'legacy'"),
        "{query}"
    );
}

#[test]
fn backticked_parts_and_dots_inside_them_are_split_correctly() {
    let query = engine_query("UPDATE `my.db`.`odd.table` SET v = 2 WHERE id = 1");
    assert!(
        query.contains("table_schema = 'my.db' AND table_name = 'odd.table'"),
        "{query}"
    );
}

#[test]
fn a_single_quote_in_a_name_cannot_break_out_of_the_literal() {
    let query = engine_query("UPDATE `a'b`.`c'd` SET v = 2 WHERE id = 1");
    assert!(
        query.contains("table_schema = 'a''b' AND table_name = 'c''d'"),
        "{query}"
    );
}

#[test]
fn a_name_with_a_backslash_is_refused_because_its_escaping_depends_on_the_sql_mode() {
    assert!(matches!(
        nontransactional_engine_check("mysql", "UPDATE `a\\b`.`c` SET v = 2 WHERE id = 1"),
        EngineCheck::Refuse
    ));
    assert!(matches!(
        nontransactional_engine_check("mysql", "UPDATE `c\\d` SET v = 2 WHERE id = 1"),
        EngineCheck::Refuse
    ));
}

#[test]
fn several_tables_are_each_checked_in_their_own_database() {
    let query = engine_query("UPDATE orders o JOIN other_db.legacy l ON l.id = o.id SET o.v = 2");
    assert!(
        query.contains("table_schema = DATABASE() AND table_name = 'orders'"),
        "{query}"
    );
    assert!(
        query.contains("table_schema = 'other_db' AND table_name = 'legacy'"),
        "{query}"
    );
    assert!(query.contains(") OR ("), "{query}");
}

#[test]
fn only_the_read_only_information_schema_is_exempt_from_the_engine_check() {
    let query = engine_query("INSERT INTO audit SELECT table_name FROM information_schema.tables");
    assert!(query.contains("table_schema <> 'information_schema'"), "{query}");
}

#[test]
fn writable_system_schemas_and_a_database_named_sys_are_still_checked() {
    for sql in [
        "UPDATE performance_schema.setup_consumers SET enabled = 'NO'",
        "UPDATE sys.legacy SET v = 2 WHERE id = 1",
    ] {
        let query = engine_query(sql);
        assert!(!query.contains("NOT IN ('information_schema'"), "{sql}: {query}");
        assert!(query.contains("table_schema <> 'information_schema'"), "{sql}: {query}");
        assert!(
            query.contains("table_schema = 'performance_schema'") || query.contains("table_schema = 'sys'"),
            "{sql}: {query}"
        );
    }
}

#[test]
fn only_mysql_has_an_engine_check_and_a_statement_without_tables_needs_none() {
    assert!(matches!(
        nontransactional_engine_check("postgres", "UPDATE t SET v = 1"),
        EngineCheck::NotApplicable
    ));
    assert!(matches!(
        nontransactional_engine_check("mysql", "SELECT 1"),
        EngineCheck::NotApplicable
    ));
}

#[test]
fn identifiers_follow_the_core_rule_including_unicode_line_separators() {
    assert_eq!(validated_identifier("  orders  ").as_deref(), Ok("orders"));
    for hostile in ["orders\u{2028}x", "or\u{2029}ders", "or\nders"] {
        let error = validated_identifier(hostile).expect_err(hostile);
        assert!(error.contains("control characters"), "{error}");
    }
    assert!(validated_identifier("   ").is_err());
    assert!(validated_identifier(&"x".repeat(257)).is_err());
}

#[test]
fn a_quote_in_a_mysql_table_name_is_escaped_in_the_engine_check() {
    let query = engine_query("UPDATE `o'brien`.`it's` SET v = 2 WHERE id = 1");
    assert!(
        query.contains("table_schema = 'o''brien' AND table_name = 'it''s'"),
        "{query}"
    );
}

#[test]
fn read_only_data_queries_require_an_enforced_engine_boundary_and_deny_unknown_engines() {
    for driver_id in [
        "cassandra",
        "clickhouse",
        "duckdb",
        "mongodb",
        "mssql",
        "mysql",
        "oracle",
        "postgres",
        "redis",
        "sqlite",
        "Postgres",
        "postgresql",
        "unknown",
        "",
    ] {
        let expected = matches!(driver_id, "mysql" | "postgres" | "sqlite");
        assert_eq!(
            super::authorize_data_query_scope(crate::auth::TokenPermissions::ReadOnly, driver_id).is_ok(),
            expected,
            "{driver_id}"
        );
        assert!(super::authorize_data_query_scope(crate::auth::TokenPermissions::ReadWrite, driver_id).is_ok());
    }
}

#[tokio::test]
async fn a_read_only_token_cannot_query_an_unprotected_engine() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(TokenStore::open(dir.path().join("tokens.json")).unwrap());
    let connection_id = uuid::Uuid::new_v4();
    let (_, bearer) = store
        .issue(
            "reader".into(),
            crate::auth::TokenPermissions::ReadOnly,
            vec![connection_id],
            None,
        )
        .unwrap();
    let bridge = McpBridge::new(Arc::new(NoProvider), store.clone());
    let token = bridge.authenticate(&bearer).unwrap();

    let error = bridge
        .execute_query_controlled(
            &token,
            connection_id,
            "SELECT 1",
            Some("duckdb".into()),
            bridge.operation_control(),
        )
        .await
        .unwrap_err();

    assert!(error.contains("tools:write"), "{error}");

    let browse_bridge = McpBridge::new(
        Arc::new(SavedDataQueryProvider {
            connection_id,
            driver_id: "duckdb",
        }),
        store.clone(),
    );
    let token = browse_bridge.authenticate(&bearer).unwrap();

    let error = browse_bridge
        .browse_table(&token, connection_id, None, "safe_table".into(), 0, 10)
        .await
        .unwrap_err();

    assert!(error.contains("tools:write"), "{error}");
}

#[tokio::test]
async fn a_read_only_token_cannot_execute_clickhouse_data_queries() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(TokenStore::open(dir.path().join("tokens.json")).unwrap());
    let connection_id = uuid::Uuid::new_v4();
    let (_, bearer) = store
        .issue(
            "reader".into(),
            crate::auth::TokenPermissions::ReadOnly,
            vec![connection_id],
            None,
        )
        .unwrap();
    let bridge = McpBridge::new(Arc::new(NoProvider), store);
    let token = bridge.authenticate(&bearer).unwrap();

    let error = bridge
        .execute_query_controlled(
            &token,
            connection_id,
            "SELECT * FROM app.safe_view",
            Some("clickhouse".into()),
            bridge.operation_control(),
        )
        .await
        .unwrap_err();

    assert!(error.contains("tools:write"), "{error}");
}

#[tokio::test]
async fn a_read_only_token_cannot_browse_clickhouse_data() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(TokenStore::open(dir.path().join("tokens.json")).unwrap());
    let connection_id = uuid::Uuid::new_v4();
    let (_, bearer) = store
        .issue(
            "reader".into(),
            crate::auth::TokenPermissions::ReadOnly,
            vec![connection_id],
            None,
        )
        .unwrap();
    let bridge = McpBridge::new(
        Arc::new(SavedDataQueryProvider {
            connection_id,
            driver_id: "clickhouse",
        }),
        store,
    );
    let token = bridge.authenticate(&bearer).unwrap();

    let error = bridge
        .browse_table(&token, connection_id, None, "safe_table".into(), 0, 10)
        .await
        .unwrap_err();

    assert!(error.contains("tools:write"), "{error}");
}

#[tokio::test]
async fn a_read_only_token_cannot_query_an_oracle_view_with_hidden_side_effects() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(TokenStore::open(dir.path().join("tokens.json")).unwrap());
    let connection_id = uuid::Uuid::new_v4();
    let (_, bearer) = store
        .issue(
            "reader".into(),
            crate::auth::TokenPermissions::ReadOnly,
            vec![connection_id],
            None,
        )
        .unwrap();
    let bridge = McpBridge::new(Arc::new(NoProvider), store);
    let token = bridge.authenticate(&bearer).unwrap();

    let error = bridge
        .execute_query_controlled(
            &token,
            connection_id,
            "SELECT * FROM app.side_effect_view",
            Some("oracle".into()),
            bridge.operation_control(),
        )
        .await
        .unwrap_err();

    assert!(error.contains("tools:write"), "{error}");
}

#[tokio::test]
async fn a_read_only_token_cannot_browse_an_oracle_view_with_hidden_side_effects() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(TokenStore::open(dir.path().join("tokens.json")).unwrap());
    let connection_id = uuid::Uuid::new_v4();
    let (_, bearer) = store
        .issue(
            "reader".into(),
            crate::auth::TokenPermissions::ReadOnly,
            vec![connection_id],
            None,
        )
        .unwrap();
    let bridge = McpBridge::new(
        Arc::new(SavedDataQueryProvider {
            connection_id,
            driver_id: "oracle",
        }),
        store,
    );
    let token = bridge.authenticate(&bearer).unwrap();

    let error = bridge
        .browse_table(&token, connection_id, None, "side_effect_view".into(), 0, 10)
        .await
        .unwrap_err();

    assert!(error.contains("tools:write"), "{error}");
}
