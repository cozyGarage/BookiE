#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use async_trait::async_trait;
use bookie_core::{
    ColumnInfo, ConnectOptions, Connection, DatabaseDriver, DriverError, Environment, ExecResult, OperationControl,
    QueryResult, TableInfo, TlsConfig, Value,
};
use bookie_mcp::{ConnectionProvider, McpBridge, McpLimits, TokenPermissions, TokenStore, WriteMode};
use bookie_policy::{
    AuditError, AuditEvent, AuditRecordPhase, AuditSink, AuditState, AuditTerminalStatus, AutoApproveSink,
    GuardContext, PolicyConfig, PolicyGuard, Principal, WritePolicy,
};
use bookie_storage::SavedConnection;
use drivers_postgres::PgDriver;
use testcontainers::{ContainerAsync, ImageExt};
use testcontainers_modules::{postgres::Postgres, testcontainers::runners::AsyncRunner};
use uuid::Uuid;

const POSTGRES_TAG: &str = "16-alpine";

async fn start_postgres() -> (ContainerAsync<Postgres>, String, u16) {
    let container = Postgres::default()
        .with_tag(POSTGRES_TAG)
        .start()
        .await
        .expect("start PostgreSQL fixture");
    let host = container.get_host().await.expect("PostgreSQL host").to_string();
    let port = container.get_host_port_ipv4(5432).await.expect("PostgreSQL port");
    (container, host, port)
}

struct PostgresProvider {
    connection_id: Uuid,
    saved: SavedConnection,
    connection: Arc<dyn Connection>,
}

#[async_trait]
impl ConnectionProvider for PostgresProvider {
    async fn list_saved_connections(&self) -> Result<Vec<SavedConnection>, String> {
        Ok(vec![self.saved.clone()])
    }

    async fn connection(&self, connection_id: Uuid, _principal: Principal) -> Result<Arc<dyn Connection>, String> {
        (connection_id == self.connection_id)
            .then(|| self.connection.clone())
            .ok_or_else(|| "unexpected PostgreSQL connection id".into())
    }

    async fn connection_for_driver(
        &self,
        connection_id: Uuid,
        principal: Principal,
        driver_id: &str,
    ) -> Result<Arc<dyn Connection>, String> {
        if driver_id != self.saved.driver_id.as_str() {
            return Err("authorized engine mismatch".into());
        }
        self.connection(connection_id, principal).await
    }
}

fn mcp_context(
    connection: Arc<dyn Connection>,
    host: String,
    port: u16,
    limits: McpLimits,
) -> (Uuid, McpBridge, bookie_mcp::McpToken, tempfile::TempDir) {
    let connection_id = Uuid::new_v4();
    let saved = SavedConnection {
        auth_source: None,
        id: connection_id,
        name: "PostgreSQL enum fixture".into(),
        driver_id: "postgres".into(),
        host,
        port,
        socket_dir: None,
        socket_path: None,
        database: "postgres".into(),
        username: "postgres".into(),
        use_tls: false,
        tls_mode: None,
        tls_root_cert: None,
        tls_client_cert: None,
        tls_client_key: None,
        read_only: true,
        auth_mode: Default::default(),
        environment: Environment::Local,
        ssh: None,
        last_opened_at: None,
        connect_timeout_secs: None,
        query_timeout_secs: None,
        attached_databases: Vec::new(),
        tls_strict_encryption: false,
    };
    let provider = Arc::new(PostgresProvider {
        connection_id,
        saved,
        connection,
    });
    let directory = tempfile::tempdir().expect("token directory");
    let tokens = Arc::new(TokenStore::open(directory.path().join("tokens.json")).expect("token store"));
    let (_metadata, plaintext) = tokens
        .issue(
            "PostgreSQL enum round trip".into(),
            TokenPermissions::ReadOnly,
            vec![connection_id],
            None,
        )
        .expect("issue read-only MCP token");
    let bridge = McpBridge::with_limits(provider, tokens, limits);
    let token = bridge.authenticate(&plaintext).expect("authenticate MCP token");
    (connection_id, bridge, token, directory)
}

#[tokio::test]
#[ignore = "requires docker"]
async fn repeated_small_mcp_reads_reuse_a_postgres_backend() {
    let (_container, host, port) = start_postgres().await;
    let connection: Arc<dyn Connection> = Arc::from(
        PgDriver
            .connect(ConnectOptions {
                host: host.clone(),
                port,
                database: "postgres".into(),
                username: "postgres".into(),
                password: secrecy::SecretString::new("postgres".to_string().into()),
                tls: TlsConfig::disabled(),
                ..Default::default()
            })
            .await
            .expect("connect PostgreSQL driver"),
    );
    let (connection_id, bridge, token, _directory) = mcp_context(connection, host, port, McpLimits::default());
    bridge
        .execute_query(&token, connection_id, "SELECT pg_backend_pid()::bigint")
        .await
        .expect("warm the bounded MCP read pool");
    let mut backend_pids = std::collections::BTreeSet::new();

    for _ in 0..8 {
        let batch = bridge
            .execute_query(&token, connection_id, "SELECT pg_backend_pid()::bigint")
            .await
            .expect("execute a small bounded MCP read");
        assert!(!batch.truncated, "the one-row result should fit within the MCP budget");
        let Some(Value::Int(pid)) = batch
            .result_sets
            .first()
            .and_then(|result| result.rows.first())
            .and_then(|row| row.first())
        else {
            panic!("PostgreSQL did not return a backend PID: {batch:?}");
        };
        backend_pids.insert(*pid);
    }

    assert!(
        backend_pids.len() < 8,
        "bounded reads should reuse PostgreSQL backends instead of opening one per read: {backend_pids:?}"
    );
}

#[tokio::test]
#[ignore = "requires docker"]
async fn postgres_notices_reach_mcp_query_and_exports() {
    let (_container, host, port) = start_postgres().await;
    let connection = PgDriver
        .connect(ConnectOptions {
            host: host.clone(),
            port,
            database: "postgres".into(),
            username: "postgres".into(),
            password: secrecy::SecretString::new("postgres".to_string().into()),
            tls: TlsConfig::disabled(),
            ..Default::default()
        })
        .await
        .expect("connect PostgreSQL driver");
    connection.execute("CREATE FUNCTION public.mcp_notice() RETURNS integer LANGUAGE plpgsql AS $$ BEGIN RAISE NOTICE 'fixture notice'; RETURN 7; END $$")
        .await.expect("create notice fixture");
    let (id, bridge, token, _directory) = mcp_context(Arc::from(connection), host, port, McpLimits::default());
    for (tool, format) in [
        ("execute_query", "json"),
        ("export_data", "json"),
        ("export_data", "csv"),
    ] {
        let response = bookie_mcp::dispatch(
            &bridge,
            &token,
            tool,
            serde_json::json!({
                "connection_id": id, "sql": "SELECT public.mcp_notice()", "format": format,
            }),
        )
        .await
        .expect("dispatch query");
        assert_eq!(
            response["server_messages"]["items"][0]["severity"], "notice",
            "{tool} {format}"
        );
        assert_eq!(
            response["server_messages"]["items"][0]["text"], "fixture notice",
            "{tool} {format}"
        );
        assert_eq!(response["server_messages"]["omitted"], 0);
    }
}

#[tokio::test]
#[ignore = "requires docker"]
async fn postgres_custom_enum_labels_and_sql_null_survive_mcp_query_tool() {
    let (_container, host, port) = start_postgres().await;
    let connection = PgDriver
        .connect(ConnectOptions {
            host: host.clone(),
            port,
            database: "postgres".into(),
            username: "postgres".into(),
            password: secrecy::SecretString::new("postgres".to_string().into()),
            tls: TlsConfig::disabled(),
            ..Default::default()
        })
        .await
        .expect("connect PostgreSQL driver");
    for sql in [
        "CREATE SCHEMA mcp_enum",
        "CREATE TYPE mcp_enum.state AS ENUM ('NULL', '', '東京🙂', 'ready', E'\\\\N', E'\\\\NN')",
        "CREATE TABLE mcp_enum.rows (id INT PRIMARY KEY, status mcp_enum.state)",
        "CREATE TABLE mcp_enum.target_rows (id INT PRIMARY KEY, status mcp_enum.state)",
        "INSERT INTO mcp_enum.rows VALUES (1, 'NULL'), (2, ''), (3, '東京🙂'), (4, NULL), (5, E'\\\\N'), (6, E'\\\\NN')",
    ] {
        connection.execute(sql).await.expect("seed enum fixture");
    }
    let target_columns = connection
        .fetch_columns(Some("mcp_enum"), "target_rows")
        .await
        .expect("fetch import target enum metadata");
    let connection: Arc<dyn Connection> = Arc::from(connection);

    let (connection_id, bridge, token, _directory) = mcp_context(connection.clone(), host, port, McpLimits::default());

    let sql = "SELECT id, status::text AS label, pg_typeof(status)::text AS native_type FROM mcp_enum.rows ORDER BY id";
    let response = bookie_mcp::dispatch(
        &bridge,
        &token,
        "execute_query",
        serde_json::json!({
            "connection_id": connection_id.to_string(),
            "sql": sql,
        }),
    )
    .await
    .expect("dispatch PostgreSQL enum query through MCP");

    assert_eq!(response["value_format"], "bookie-tagged-v1");
    assert_eq!(response["columns"], serde_json::json!(["id", "label", "native_type"]));
    assert_eq!(
        response["rows"],
        serde_json::json!([
            [{"$type":"int64","value":"1"}, {"$type":"text","value":"NULL"}, {"$type":"text","value":"mcp_enum.state"}],
            [{"$type":"int64","value":"2"}, {"$type":"text","value":""}, {"$type":"text","value":"mcp_enum.state"}],
            [{"$type":"int64","value":"3"}, {"$type":"text","value":"東京🙂"}, {"$type":"text","value":"mcp_enum.state"}],
            [{"$type":"int64","value":"4"}, {"$type":"null"}, {"$type":"text","value":"mcp_enum.state"}],
            [{"$type":"int64","value":"5"}, {"$type":"text","value":"\\N"}, {"$type":"text","value":"mcp_enum.state"}],
            [{"$type":"int64","value":"6"}, {"$type":"text","value":"\\NN"}, {"$type":"text","value":"mcp_enum.state"}],
        ])
    );
    assert_eq!(response["truncated"], false);

    let numeric_response = bookie_mcp::dispatch(
        &bridge,
        &token,
        "execute_query",
        serde_json::json!({
            "connection_id": connection_id.to_string(),
            "sql": concat!(
                "SELECT 9007199254740993::bigint AS wide, -9007199254740993::bigint AS negative_wide, ",
                "123456789012345678.12345678::numeric AS exact_decimal, ",
                "12345678901234567890.123456789012345::numeric AS high_precision_numeric, ",
                "'{\"wide\":9007199254740993,\"fraction\":1.234567890123456789}'::jsonb AS nested, ",
                r#"'{ "wide": 9007199254740993, "duplicate": 1, "duplicate": 2, "fraction": 1.2300e+20 }'::json AS raw_nested"#
            ),
        }),
    )
    .await
    .expect("dispatch PostgreSQL numeric boundary query through MCP");
    assert_eq!(numeric_response["value_format"], "bookie-tagged-v1");
    assert_eq!(
        numeric_response["rows"][0],
        serde_json::json!([
            {"$type":"int64", "value":"9007199254740993"},
            {"$type":"int64", "value":"-9007199254740993"},
            {"$type":"decimal", "value":"123456789012345678.12345678"},
            {"$type":"text", "value":"12345678901234567890.123456789012345"},
            {
                "$type":"json",
                "value": {
                    "$type":"json_object",
                    "value": {
                        "wide":{"$type":"json_number","value":"9007199254740993"},
                        "fraction":{"$type":"json_number","value":"1.234567890123456789"}
                    }
                }
            },
            {
                "$type":"json_text",
                "value":"{ \"wide\": 9007199254740993, \"duplicate\": 1, \"duplicate\": 2, \"fraction\": 1.2300e+20 }"
            }
        ])
    );

    let json_export = bookie_mcp::dispatch(
        &bridge,
        &token,
        "export_data",
        serde_json::json!({
            "connection_id": connection_id.to_string(),
            "sql": sql,
            "format": "json",
        }),
    )
    .await
    .expect("export PostgreSQL enum rows as MCP JSON");
    assert_eq!(json_export["format"], "json");
    assert_eq!(json_export["columns"], response["columns"]);
    assert_eq!(json_export["rows"], response["rows"]);

    let csv_sql = "SELECT id, status::text AS status FROM mcp_enum.rows ORDER BY id";
    let csv_export = bookie_mcp::dispatch(
        &bridge,
        &token,
        "export_data",
        serde_json::json!({
            "connection_id": connection_id.to_string(),
            "sql": csv_sql,
            "format": "csv",
        }),
    )
    .await
    .expect("export PostgreSQL enum rows as MCP CSV");
    assert_eq!(csv_export["format"], "csv");
    assert_eq!(csv_export["null_marker"], "\\NNN");
    assert_eq!(
        csv_export["content"],
        "id,status\n1,NULL\n2,\"\"\n3,東京🙂\n4,\\NNN\n5,\\N\n6,\\NN\n"
    );

    let null_marker = csv_export["null_marker"].as_str().expect("CSV null marker");
    let content = csv_export["content"].as_str().expect("CSV content");
    let import_options = bookie_core::import::CsvImportOptions {
        null_marker: null_marker.to_owned(),
        ..Default::default()
    };
    let sheet = bookie_core::import::read_csv(content.as_bytes(), &import_options, None)
        .expect("read MCP CSV with its declared null marker");
    let mapping = [Some(0), Some(1)];
    let plan = bookie_core::import::build_insert_plan(
        &bookie_core::import::ImportTarget {
            driver_id: "postgres",

            capabilities: bookie_core::DriverCapabilities::default(),
            schema: Some("mcp_enum"),
            table: "target_rows",
            columns: &target_columns,
            mapping: &mapping,
        },
        &sheet,
        &import_options,
    )
    .expect("plan native enum import from MCP CSV");
    for row in &plan.rows {
        connection
            .execute_params(&plan.statement, row)
            .await
            .expect("import MCP CSV row");
    }
    let restored = connection
        .query("SELECT id, status::text, pg_typeof(status)::text FROM mcp_enum.target_rows ORDER BY id")
        .await
        .expect("read native MCP CSV import");
    assert_eq!(
        restored.rows,
        vec![
            vec![
                Value::Int(1),
                Value::Text("NULL".into()),
                Value::Text("mcp_enum.state".into())
            ],
            vec![
                Value::Int(2),
                Value::Text(String::new()),
                Value::Text("mcp_enum.state".into())
            ],
            vec![
                Value::Int(3),
                Value::Text("東京🙂".into()),
                Value::Text("mcp_enum.state".into())
            ],
            vec![Value::Int(4), Value::Null, Value::Text("mcp_enum.state".into())],
            vec![
                Value::Int(5),
                Value::Text("\\N".into()),
                Value::Text("mcp_enum.state".into())
            ],
            vec![
                Value::Int(6),
                Value::Text("\\NN".into()),
                Value::Text("mcp_enum.state".into())
            ],
        ]
    );
}

#[tokio::test]
#[ignore = "requires docker"]
async fn postgres_domain_over_enum_values_survive_mcp_query_export_and_csv_import() {
    let (_container, host, port) = start_postgres().await;
    let connection = PgDriver
        .connect(ConnectOptions {
            host: host.clone(),
            port,
            database: "postgres".into(),
            username: "postgres".into(),
            password: secrecy::SecretString::new("postgres".to_string().into()),
            tls: TlsConfig::disabled(),
            ..Default::default()
        })
        .await
        .expect("connect PostgreSQL driver");
    for sql in [
        "CREATE SCHEMA mcp_domain_enum",
        "CREATE TYPE mcp_domain_enum.state AS ENUM ('NULL', '', '東京', 'ready')",
        "CREATE DOMAIN mcp_domain_enum.state_domain AS mcp_domain_enum.state",
        "CREATE TABLE mcp_domain_enum.rows (id INT PRIMARY KEY, status mcp_domain_enum.state_domain)",
        "CREATE TABLE mcp_domain_enum.target_rows (id INT PRIMARY KEY, status mcp_domain_enum.state_domain)",
        "INSERT INTO mcp_domain_enum.rows VALUES (1, 'NULL'), (2, ''), (3, '東京'), (4, NULL)",
    ] {
        connection.execute(sql).await.expect("seed domain enum fixture");
    }
    let target_columns = connection
        .fetch_columns(Some("mcp_domain_enum"), "target_rows")
        .await
        .expect("fetch domain import target metadata");
    assert_eq!(target_columns[1].enum_type.as_ref().unwrap().name, "state");
    let connection: Arc<dyn Connection> = Arc::from(connection);
    let (connection_id, bridge, token, _directory) = mcp_context(connection.clone(), host, port, McpLimits::default());

    let sql = "SELECT id, status, pg_typeof(status)::text AS native_type \
               FROM mcp_domain_enum.rows ORDER BY id";
    let response = bookie_mcp::dispatch(
        &bridge,
        &token,
        "execute_query",
        serde_json::json!({
            "connection_id": connection_id.to_string(),
            "sql": sql,
        }),
    )
    .await
    .expect("query PostgreSQL domain values through MCP");
    assert_eq!(
        response["rows"],
        serde_json::json!([
            [{"$type":"int64","value":"1"}, {"$type":"text","value":"NULL"}, {"$type":"text","value":"mcp_domain_enum.state_domain"}],
            [{"$type":"int64","value":"2"}, {"$type":"text","value":""}, {"$type":"text","value":"mcp_domain_enum.state_domain"}],
            [{"$type":"int64","value":"3"}, {"$type":"text","value":"東京"}, {"$type":"text","value":"mcp_domain_enum.state_domain"}],
            [{"$type":"int64","value":"4"}, {"$type":"null"}, {"$type":"text","value":"mcp_domain_enum.state_domain"}],
        ])
    );
    assert_eq!(response["truncated"], false);

    let json_export = bookie_mcp::dispatch(
        &bridge,
        &token,
        "export_data",
        serde_json::json!({
            "connection_id": connection_id.to_string(),
            "sql": sql,
            "format": "json",
        }),
    )
    .await
    .expect("export domain values as MCP JSON");
    assert_eq!(json_export["rows"], response["rows"]);
    assert_eq!(json_export["format"], "json");

    let csv_sql = "SELECT id, status FROM mcp_domain_enum.rows ORDER BY id";
    let csv_export = bookie_mcp::dispatch(
        &bridge,
        &token,
        "export_data",
        serde_json::json!({
            "connection_id": connection_id.to_string(),
            "sql": csv_sql,
            "format": "csv",
        }),
    )
    .await
    .expect("export domain values as MCP CSV");
    assert_eq!(csv_export["null_marker"], "\\N");
    assert_eq!(csv_export["content"], "id,status\n1,NULL\n2,\"\"\n3,東京\n4,\\N\n");

    let options = bookie_core::import::CsvImportOptions {
        null_marker: csv_export["null_marker"].as_str().unwrap().into(),
        ..Default::default()
    };
    let content = csv_export["content"].as_str().unwrap();
    let sheet = bookie_core::import::read_csv(content.as_bytes(), &options, None).unwrap();
    let plan = bookie_core::import::build_insert_plan(
        &bookie_core::import::ImportTarget {
            driver_id: "postgres",

            capabilities: bookie_core::DriverCapabilities::default(),
            schema: Some("mcp_domain_enum"),
            table: "target_rows",
            columns: &target_columns,
            mapping: &[Some(0), Some(1)],
        },
        &sheet,
        &options,
    )
    .unwrap();
    for row in &plan.rows {
        connection
            .execute_params(&plan.statement, row)
            .await
            .expect("import domain MCP CSV row");
    }
    let restored = connection
        .query(
            "SELECT id, status::text, pg_typeof(status)::text \
             FROM mcp_domain_enum.target_rows ORDER BY id",
        )
        .await
        .expect("verify native MCP domain CSV import");
    assert_eq!(
        restored.rows,
        vec![
            vec![
                Value::Int(1),
                Value::Text("NULL".into()),
                Value::Text("mcp_domain_enum.state_domain".into())
            ],
            vec![
                Value::Int(2),
                Value::Text(String::new()),
                Value::Text("mcp_domain_enum.state_domain".into())
            ],
            vec![
                Value::Int(3),
                Value::Text("東京".into()),
                Value::Text("mcp_domain_enum.state_domain".into())
            ],
            vec![
                Value::Int(4),
                Value::Null,
                Value::Text("mcp_domain_enum.state_domain".into())
            ],
        ]
    );
}

struct LoseOneAcknowledgement {
    connection: Arc<dyn Connection>,
    lose_acknowledgement: AtomicBool,
    attempts: Arc<AtomicUsize>,
}

#[async_trait]
impl Connection for LoseOneAcknowledgement {
    async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError> {
        self.connection.list_tables().await
    }

    async fn fetch_columns(&self, schema: Option<&str>, table: &str) -> Result<Vec<ColumnInfo>, DriverError> {
        self.connection.fetch_columns(schema, table).await
    }

    async fn fetch_rows(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
    ) -> Result<QueryResult, DriverError> {
        self.connection.fetch_rows(schema, table, offset, limit).await
    }

    async fn query(&self, sql: &str) -> Result<QueryResult, DriverError> {
        self.connection.query(sql).await
    }

    async fn execute(&self, sql: &str) -> Result<ExecResult, DriverError> {
        self.connection.execute(sql).await
    }

    async fn execute_controlled(&self, sql: &str, control: &OperationControl) -> Result<ExecResult, DriverError> {
        let result = self.connection.execute_controlled(sql, control).await?;
        self.attempts.fetch_add(1, Ordering::SeqCst);
        if self.lose_acknowledgement.swap(false, Ordering::SeqCst) {
            return Err(DriverError::OperationOutcomeUnknown {
                source: Box::new(DriverError::Disconnected),
            });
        }
        Ok(result)
    }

    async fn execute_params(&self, sql: &str, params: &[Value]) -> Result<ExecResult, DriverError> {
        self.connection.execute_params(sql, params).await
    }

    async fn execute_in_transaction(&self, statements: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError> {
        self.connection.execute_in_transaction(statements).await
    }

    async fn ping(&self) -> Result<(), DriverError> {
        self.connection.ping().await
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

struct OutcomeAudit(Mutex<Vec<AuditEvent>>);

#[async_trait]
impl AuditSink for OutcomeAudit {
    async fn record(&self, event: AuditEvent) -> Result<(), AuditError> {
        self.0.lock().expect("audit events lock").push(event);
        Ok(())
    }
}

struct WriteProvider {
    connection_id: Uuid,
    saved: SavedConnection,
    connection: Arc<dyn Connection>,
    audit: Arc<OutcomeAudit>,
    audit_state: Arc<AuditState>,
}

#[async_trait]
impl ConnectionProvider for WriteProvider {
    async fn list_saved_connections(&self) -> Result<Vec<SavedConnection>, String> {
        Ok(vec![self.saved.clone()])
    }

    async fn connection(&self, connection_id: Uuid, principal: Principal) -> Result<Arc<dyn Connection>, String> {
        if connection_id != self.connection_id {
            return Err("connection not found".into());
        }
        let mut policy = PolicyConfig::default();
        policy.environments.entry("local".into()).or_default().agent_writes = Some(WritePolicy::Allow);
        Ok(Arc::new(PolicyGuard::new(
            self.connection.clone(),
            GuardContext {
                connection_id,
                connection_name: self.saved.name.clone(),
                driver_id: "postgres".into(),
                environment: Environment::Local,
                read_only: false,
                principal,
                policy: Arc::new(policy),
                approval: Arc::new(AutoApproveSink),
                audit: self.audit.clone(),
                audit_state: self.audit_state.clone(),
            },
        )))
    }

    async fn connection_for_driver(
        &self,
        connection_id: Uuid,
        principal: Principal,
        driver_id: &str,
    ) -> Result<Arc<dyn Connection>, String> {
        if driver_id != self.saved.driver_id.as_str() {
            return Err("authorized engine mismatch".into());
        }
        self.connection(connection_id, principal).await
    }
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_read_only_mcp_query_or_browse_cannot_write_through_a_postgres_function() {
    let (_container, host, port) = start_postgres().await;
    let driver: Arc<dyn Connection> = Arc::from(
        PgDriver
            .connect(ConnectOptions {
                host: host.clone(),
                port,
                database: "postgres".into(),
                username: "postgres".into(),
                password: secrecy::SecretString::new("postgres".to_string().into()),
                tls: TlsConfig::disabled(),
                ..Default::default()
            })
            .await
            .expect("connect PostgreSQL driver"),
    );
    driver
        .execute("CREATE TABLE mcp_read_only_function_calls (id integer)")
        .await
        .expect("create function side-effect table");
    driver
        .execute(
            "CREATE FUNCTION mcp_read_only_write() RETURNS integer LANGUAGE plpgsql AS $$ \
             BEGIN INSERT INTO mcp_read_only_function_calls VALUES (1); RETURN 1; END $$",
        )
        .await
        .expect("create side-effecting function");
    driver
        .execute("CREATE VIEW mcp_read_only_write_view AS SELECT mcp_read_only_write() AS id")
        .await
        .expect("create view that calls the side-effecting function");

    let connection_id = Uuid::new_v4();
    let audit = Arc::new(OutcomeAudit(Mutex::new(Vec::new())));
    let audit_state = Arc::new(AuditState::new());
    let saved = SavedConnection {
        auth_source: None,
        id: connection_id,
        name: "PostgreSQL read-only MCP fixture".into(),
        driver_id: "postgres".into(),
        host,
        port,
        socket_dir: None,
        socket_path: None,
        database: "postgres".into(),
        username: "postgres".into(),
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
    let provider = Arc::new(WriteProvider {
        connection_id,
        saved,
        connection: driver.clone(),
        audit,
        audit_state,
    });
    let directory = tempfile::tempdir().expect("token directory");
    let tokens = Arc::new(TokenStore::open(directory.path().join("tokens.json")).expect("token store"));
    let (_metadata, plaintext) = tokens
        .issue(
            "PostgreSQL read-only MCP fixture".into(),
            TokenPermissions::ReadOnly,
            vec![connection_id],
            None,
        )
        .expect("issue read-only MCP token");
    let bridge = McpBridge::new(provider, tokens);
    let token = bridge.authenticate(&plaintext).expect("authenticate MCP token");

    bridge
        .execute_query(&token, connection_id, "SELECT mcp_read_only_write()")
        .await
        .expect_err("the function's write must fail in the read-only transaction");
    bridge
        .browse_table(
            &token,
            connection_id,
            Some("public".into()),
            "mcp_read_only_write_view".into(),
            0,
            10,
        )
        .await
        .expect_err("view browsing must run inside the same read-only transaction");
    let stored = driver
        .query("SELECT COUNT(*) FROM mcp_read_only_function_calls")
        .await
        .expect("check that the function did not write");
    assert_eq!(stored.rows[0][0], Value::Int(0));
}

#[tokio::test]
#[ignore = "requires docker"]
async fn postgres_lost_write_ack_is_structured_and_never_retried() {
    let (_container, host, port) = start_postgres().await;
    let driver: Arc<dyn Connection> = Arc::from(
        PgDriver
            .connect(ConnectOptions {
                host: host.clone(),
                port,
                database: "postgres".into(),
                username: "postgres".into(),
                password: secrecy::SecretString::new("postgres".to_string().into()),
                tls: TlsConfig::disabled(),
                ..Default::default()
            })
            .await
            .expect("connect PostgreSQL driver"),
    );
    driver
        .execute("CREATE TABLE mcp_lost_ack (id INT PRIMARY KEY)")
        .await
        .expect("create lost acknowledgement fixture");

    let connection_id = Uuid::new_v4();
    let attempts = Arc::new(AtomicUsize::new(0));
    let connection: Arc<dyn Connection> = Arc::new(LoseOneAcknowledgement {
        connection: driver.clone(),
        lose_acknowledgement: AtomicBool::new(true),
        attempts: attempts.clone(),
    });
    let audit = Arc::new(OutcomeAudit(Mutex::new(Vec::new())));
    let audit_state = Arc::new(AuditState::new());
    let saved = SavedConnection {
        auth_source: None,
        id: connection_id,
        name: "PostgreSQL lost acknowledgement fixture".into(),
        driver_id: "postgres".into(),
        host,
        port,
        socket_dir: None,
        socket_path: None,
        database: "postgres".into(),
        username: "postgres".into(),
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
    let provider = Arc::new(WriteProvider {
        connection_id,
        saved,
        connection,
        audit: audit.clone(),
        audit_state: audit_state.clone(),
    });
    let directory = tempfile::tempdir().expect("token directory");
    let tokens = Arc::new(TokenStore::open(directory.path().join("tokens.json")).expect("token store"));
    let (_metadata, plaintext) = tokens
        .issue(
            "PostgreSQL lost acknowledgement fixture".into(),
            TokenPermissions::ReadWrite,
            vec![connection_id],
            None,
        )
        .expect("issue write-scoped MCP token");
    let bridge = McpBridge::new(provider, tokens);
    let token = bridge.authenticate(&plaintext).expect("authenticate MCP token");

    let error = bridge
        .execute_write_structured(
            &token,
            connection_id,
            "INSERT INTO mcp_lost_ack VALUES (1)",
            WriteMode::Commit(
                bridge
                    .mint_preview_for_tests(&token, connection_id, "INSERT INTO mcp_lost_ack VALUES (1)")
                    .await,
            ),
        )
        .await
        .expect_err("the committed write acknowledgement must be lost");
    assert_eq!(error.code, "operation_outcome_unknown");
    assert_eq!(error.operation_outcome, bookie_mcp::OperationOutcome::Unknown);
    assert_eq!(error.transaction_outcome, bookie_mcp::TransactionOutcome::NotApplicable);

    let stored = driver
        .query("SELECT COUNT(*) FROM mcp_lost_ack")
        .await
        .expect("read persisted write");
    assert_eq!(stored.rows[0][0], Value::Int(1));
    assert!(
        audit_state.governed_writes_disabled(),
        "unknown committed write must block future writes"
    );
    assert_eq!(
        bridge
            .execute_write_structured(
                &token,
                connection_id,
                "INSERT INTO mcp_lost_ack VALUES (2)",
                WriteMode::Commit(
                    bridge
                        .mint_preview_for_tests(&token, connection_id, "INSERT INTO mcp_lost_ack VALUES (2)")
                        .await
                )
            )
            .await
            .expect_err("a later write must be refused")
            .code,
        "write_refused"
    );
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    assert_eq!(
        driver.query("SELECT COUNT(*) FROM mcp_lost_ack").await.unwrap().rows[0][0],
        Value::Int(1)
    );

    let events = audit.0.lock().expect("audit events lock");
    assert_eq!(events[0].phase, AuditRecordPhase::Intent);
    assert_eq!(events[1].phase, AuditRecordPhase::Outcome);
    assert_eq!(events[1].terminal_status, AuditTerminalStatus::Unknown);
    assert_eq!(events[2].phase, AuditRecordPhase::Outcome);
    assert_eq!(events[2].terminal_status, AuditTerminalStatus::Denied);
}

#[cfg(target_os = "linux")]
fn resident_bytes() -> usize {
    std::fs::read_to_string("/proc/self/status")
        .expect("read process status")
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .expect("VmRSS field")
        .split_whitespace()
        .next()
        .expect("VmRSS value")
        .parse::<usize>()
        .expect("parse VmRSS")
        .saturating_mul(1024)
}

#[tokio::test]
#[ignore = "requires docker"]
#[cfg(target_os = "linux")]
async fn five_million_row_query_keeps_process_growth_within_mcp_budget_margin() {
    let (_container, host, port) = start_postgres().await;
    let connection = PgDriver
        .connect(ConnectOptions {
            host: host.clone(),
            port,
            database: "postgres".into(),
            username: "postgres".into(),
            password: secrecy::SecretString::new("postgres".to_string().into()),
            tls: TlsConfig::disabled(),
            ..Default::default()
        })
        .await
        .expect("connect PostgreSQL driver");
    let connection: Arc<dyn Connection> = Arc::from(connection);
    const MCP_BYTES: usize = 8 * 1024 * 1024;
    let (connection_id, bridge, token, _directory) = mcp_context(
        connection,
        host,
        port,
        McpLimits {
            max_rows: 500,
            max_response_bytes: MCP_BYTES,
            ..McpLimits::default()
        },
    );
    let baseline = resident_bytes();
    let peak = Arc::new(AtomicUsize::new(baseline));
    let sampled_peak = Arc::clone(&peak);
    let sampler = tokio::spawn(async move {
        let mut interval = tokio::time::interval(std::time::Duration::from_millis(2));
        loop {
            interval.tick().await;
            sampled_peak.fetch_max(resident_bytes(), Ordering::Relaxed);
        }
    });

    let result = bridge
        .execute_query(
            &token,
            connection_id,
            "SELECT n, repeat('x', 65536) FROM generate_series(1, 5000000) AS n",
        )
        .await
        .expect("run bounded MCP query");
    peak.fetch_max(resident_bytes(), Ordering::Relaxed);
    sampler.abort();

    assert!(result.truncated);
    assert!(result.result_sets[0].rows.len() < 500);
    let growth = peak.load(Ordering::Relaxed).saturating_sub(baseline);
    eprintln!("MCP 5M-row RSS growth: {growth} bytes (budget: {MCP_BYTES} bytes)");
    assert!(
        growth <= MCP_BYTES + 32 * 1024 * 1024,
        "measured RSS growth: {growth} bytes"
    );
}
