#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use std::sync::Arc;

use async_trait::async_trait;
use bookie_core::{
    ColumnInfo, Connection, DriverError, Environment, ExecResult, OperationControl, QueryResult, QueryResultBatch,
    QueryResultBudget, Session, TableInfo, Transaction, Value,
};
use bookie_mcp::{ConnectionProvider, McpBridge, McpLimits, TokenPermissions, TokenStore, dispatch};
use bookie_policy::Principal;
use bookie_storage::SavedConnection;
use uuid::Uuid;

const ROW_BYTES: usize = 4 * 1024 * 1024;
static ROWS_READ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static MAX_BYTES_PASSED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct RowsProvider {
    connection_id: Uuid,
    fixture: RowFixture,
}

struct GuardedRowsProvider {
    connection_id: Uuid,
    audit: Arc<bookie_storage::AuditJournal>,
}

#[async_trait]
impl ConnectionProvider for GuardedRowsProvider {
    async fn list_saved_connections(&self) -> Result<Vec<SavedConnection>, String> {
        Ok(vec![saved_connection(self.connection_id)])
    }

    async fn connection(&self, id: Uuid, principal: Principal) -> Result<Arc<dyn Connection>, String> {
        use bookie_policy::{AuditState, AutoApproveSink, GuardContext, PolicyConfig, PolicyGuard};
        let context = GuardContext {
            connection_id: id,
            connection_name: "fixture".into(),
            driver_id: "postgres".into(),
            environment: Environment::Local,
            read_only: false,
            principal,
            policy: Arc::new(PolicyConfig::default()),
            approval: Arc::new(AutoApproveSink),
            audit: self.audit.clone(),
            audit_state: Arc::new(AuditState::new()),
        };
        Ok(Arc::new(PolicyGuard::new(
            Arc::new(RowsConnection {
                fixture: RowFixture::Escaped,
            }),
            context,
        )))
    }

    async fn connection_for_driver(
        &self,
        id: Uuid,
        principal: Principal,
        driver_id: &str,
    ) -> Result<Arc<dyn Connection>, String> {
        if driver_id != "postgres" {
            return Err("authorized engine mismatch".into());
        }
        self.connection(id, principal).await
    }
}

#[async_trait]
impl ConnectionProvider for RowsProvider {
    async fn list_saved_connections(&self) -> Result<Vec<SavedConnection>, String> {
        Ok(vec![saved_connection(self.connection_id)])
    }

    async fn connection(&self, _: Uuid, _: Principal) -> Result<Arc<dyn Connection>, String> {
        Ok(Arc::new(RowsConnection { fixture: self.fixture }))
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

#[derive(Clone, Copy)]
enum RowFixture {
    Big,
    Escaped,
    Counted,
}

impl RowFixture {
    fn result(self) -> QueryResult {
        match self {
            Self::Big => QueryResult {
                columns: Vec::new(),
                rows: (0..3)
                    .map(|_| vec![Value::Text("x".repeat(ROW_BYTES))])
                    .collect::<Vec<_>>()
                    .into(),
                truncated: false,
            },
            Self::Counted => {
                ROWS_READ.fetch_add(100, std::sync::atomic::Ordering::SeqCst);
                QueryResult {
                    columns: Vec::new(),
                    rows: (0..100).map(|n| vec![Value::Int(n)]).collect::<Vec<_>>().into(),
                    truncated: false,
                }
            }
            Self::Escaped => QueryResult {
                columns: Vec::new(),
                rows: (0..4)
                    .map(|_| vec![Value::Text("\0".repeat(10 * 1024)), Value::Bytes(vec![0; 10 * 1024])])
                    .collect::<Vec<_>>()
                    .into(),
                truncated: false,
            },
        }
    }
}

#[derive(Clone, Copy)]
struct RowsConnection {
    fixture: RowFixture,
}

#[async_trait]
impl Connection for RowsConnection {
    async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError> {
        Ok(Vec::new())
    }

    async fn fetch_columns(&self, _: Option<&str>, _: &str) -> Result<Vec<ColumnInfo>, DriverError> {
        Ok(Vec::new())
    }

    async fn fetch_rows(&self, _: Option<&str>, _: &str, _: u64, _: u64) -> Result<QueryResult, DriverError> {
        Ok(self.fixture.result())
    }

    async fn query(&self, _: &str) -> Result<QueryResult, DriverError> {
        Ok(self.fixture.result())
    }

    async fn query_result_sets_controlled(
        &self,
        sql: &str,
        _: &[Value],
        _: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        let mut batch = QueryResultBatch::single(self.fixture.result());
        if matches!(self.fixture, RowFixture::Escaped) && !sql.contains("WHERE id = 1") {
            batch.result_sets.push(self.fixture.result());
        }
        if matches!(self.fixture, RowFixture::Escaped) {
            batch.messages.push(bookie_core::ServerMessage::new(
                bookie_core::MessageSeverity::Warning,
                Some("01000".into()),
                "check this result",
            ));
            batch.messages.record_omitted(2);
        }
        Ok(batch)
    }

    async fn query_result_sets_bounded_controlled(
        &self,
        sql: &str,
        params: &[Value],
        max_rows: usize,
        max_bytes: usize,
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        if matches!(self.fixture, RowFixture::Counted) {
            MAX_BYTES_PASSED.store(max_bytes, std::sync::atomic::Ordering::SeqCst);
            ROWS_READ.fetch_add(max_rows.saturating_add(1).min(100), std::sync::atomic::Ordering::SeqCst);
            let result = QueryResult {
                columns: Vec::new(),
                rows: (0..max_rows.min(100))
                    .map(|n| vec![Value::Int(n as i64)])
                    .collect::<Vec<_>>()
                    .into(),
                truncated: max_rows < 100,
            };
            return Ok(QueryResultBatch::single(result));
        }
        let mut batch = self.query_result_sets_controlled(sql, params, control).await?;
        let mut budget = QueryResultBudget::with_limits(max_rows, max_bytes);
        for result_set in &mut batch.result_sets {
            let original_len = result_set.rows.len();
            let retained = result_set.rows.iter().take_while(|row| budget.admit(row)).count();
            if retained < original_len {
                result_set.rows.truncate(retained);
                result_set.truncated = true;
                batch.truncated = true;
                break;
            }
        }
        Ok(batch)
    }

    async fn open_session(&self) -> Result<Box<dyn Session>, DriverError> {
        Ok(Box::new(RowsSession(*self)))
    }

    async fn execute(&self, _: &str) -> Result<ExecResult, DriverError> {
        Ok(ExecResult { rows_affected: 0 })
    }

    async fn execute_params(&self, _: &str, _: &[Value]) -> Result<ExecResult, DriverError> {
        Ok(ExecResult { rows_affected: 0 })
    }

    async fn execute_in_transaction(&self, _: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError> {
        Ok(Vec::new())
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

struct RowsSession(RowsConnection);

#[async_trait]
impl Session for RowsSession {
    async fn query_params_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        if sql.starts_with("BEGIN ") || sql == "ROLLBACK" {
            return Ok(QueryResult {
                columns: Vec::new(),
                rows: Vec::new().into(),
                truncated: false,
            });
        }
        self.0
            .query_result_sets_controlled(sql, params, control)
            .await
            .map(|batch| {
                batch.result_sets.into_iter().next().unwrap_or(QueryResult {
                    columns: Vec::new(),
                    rows: Vec::new().into(),
                    truncated: batch.truncated,
                })
            })
    }

    async fn query_result_sets_params_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        self.0.query_result_sets_controlled(sql, params, control).await
    }

    async fn query_result_sets_bounded_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        max_rows: usize,
        max_bytes: usize,
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        self.0
            .query_result_sets_bounded_controlled(sql, params, max_rows, max_bytes, control)
            .await
    }

    fn is_usable(&self) -> bool {
        true
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

#[tokio::test]
async fn guarded_agent_queries_and_exports_do_not_expose_server_messages_or_counts() {
    let directory = tempfile::TempDir::new().unwrap();
    let connection_id = Uuid::new_v4();
    let tokens = Arc::new(TokenStore::open(directory.path().join("tokens.json")).unwrap());
    let (_, plaintext) = tokens
        .issue("notice".into(), TokenPermissions::ReadOnly, vec![connection_id], None)
        .unwrap();
    let token = tokens.authenticate(&plaintext).unwrap();
    let audit = Arc::new(bookie_storage::AuditJournal::open_validated(directory.path().join("audit.jsonl")).unwrap());
    let bridge = McpBridge::new(Arc::new(GuardedRowsProvider { connection_id, audit }), tokens);

    for (tool, format) in [
        ("execute_query", "json"),
        ("export_data", "json"),
        ("export_data", "csv"),
    ] {
        let response = dispatch(
            &bridge,
            &token,
            tool,
            serde_json::json!({
                "connection_id": connection_id, "sql": "SELECT note FROM notes WHERE id = 1", "format": format,
            }),
        )
        .await
        .unwrap();
        assert_eq!(
            response["server_messages"],
            serde_json::json!({"items": [], "omitted": 0})
        );
        assert!(!response.to_string().contains("check this result"));
    }
}

#[tokio::test]
async fn a_query_response_is_cut_at_the_byte_budget_not_only_at_the_row_limit() {
    let directory = tempfile::TempDir::new().unwrap();
    let connection_id = Uuid::new_v4();
    let tokens = Arc::new(TokenStore::open(directory.path().join("tokens.json")).unwrap());
    let (_, plaintext) = tokens
        .issue("bytes".into(), TokenPermissions::ReadOnly, vec![connection_id], None)
        .unwrap();
    let token = tokens.authenticate(&plaintext).unwrap();
    let bridge = McpBridge::new(
        Arc::new(RowsProvider {
            connection_id,
            fixture: RowFixture::Big,
        }),
        tokens,
    );

    let batch = bridge
        .execute_query(&token, connection_id, "SELECT note FROM notes")
        .await
        .unwrap();

    let kept = batch.result_sets[0].rows.len();
    assert!(kept < 3, "12 MiB of rows must not all be returned, kept {kept}");
    assert!(batch.truncated && batch.result_sets[0].truncated);

    let table = bridge
        .browse_table(&token, connection_id, None, "notes".into(), 0, 3)
        .await
        .unwrap();
    assert!(table.rows.len() < 3, "browsing a table is bounded the same way");
    assert!(table.truncated);
}

#[tokio::test]
async fn escaped_text_does_not_exceed_the_serialized_tool_response_budget() {
    const MAX_RESPONSE_BYTES: usize = 256 * 1024;
    let directory = tempfile::TempDir::new().unwrap();
    let connection_id = Uuid::new_v4();
    let tokens = Arc::new(TokenStore::open(directory.path().join("tokens.json")).unwrap());
    let (_, plaintext) = tokens
        .issue("bytes".into(), TokenPermissions::ReadOnly, vec![connection_id], None)
        .unwrap();
    let token = tokens.authenticate(&plaintext).unwrap();
    let bridge = McpBridge::with_limits(
        Arc::new(RowsProvider {
            connection_id,
            fixture: RowFixture::Escaped,
        }),
        tokens,
        McpLimits {
            max_response_bytes: MAX_RESPONSE_BYTES,
            ..McpLimits::default()
        },
    );

    for (tool, arguments) in [
        (
            "execute_query",
            serde_json::json!({"connection_id": connection_id, "sql": "SELECT note FROM notes"}),
        ),
        (
            "browse_table",
            serde_json::json!({"connection_id": connection_id, "table": "notes", "offset": 0, "limit": 4}),
        ),
        (
            "export_data",
            serde_json::json!({"connection_id": connection_id, "sql": "SELECT note FROM notes", "format": "json"}),
        ),
        (
            "export_data",
            serde_json::json!({"connection_id": connection_id, "sql": "SELECT note FROM notes WHERE id = 1", "format": "csv"}),
        ),
    ] {
        assert_tool_response_bounded(&bridge, &token, tool, arguments, MAX_RESPONSE_BYTES).await;
    }
}

async fn assert_tool_response_bounded(
    bridge: &McpBridge,
    token: &bookie_mcp::McpToken,
    tool: &str,
    arguments: serde_json::Value,
    limit: usize,
) {
    let response = dispatch(bridge, token, tool, arguments).await.unwrap();
    let bytes = serde_json::to_vec(&response).unwrap().len();
    assert!(
        bytes <= limit,
        "{tool} encoded {bytes} bytes above its {limit} byte cap"
    );
    assert_eq!(response["truncated"], true, "{tool}");
    if tool != "browse_table" {
        assert_eq!(response["server_messages"]["items"][0]["severity"], "warning");
        assert_eq!(response["server_messages"]["items"][0]["code"], "01000");
        assert_eq!(response["server_messages"]["items"][0]["text"], "check this result");
        assert_eq!(response["server_messages"]["omitted"], 2);
    }
}

fn saved_connection(id: Uuid) -> SavedConnection {
    SavedConnection {
        auth_source: None,
        id,
        name: "timeout-bounds".into(),
        driver_id: "postgres".into(),
        host: "localhost".into(),
        port: 5432,
        socket_dir: None,
        socket_path: None,
        database: "timeout-bounds".into(),
        username: "timeout-bounds".into(),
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
    }
}

#[tokio::test]
async fn execute_query_pushes_its_row_budget_into_the_driver() {
    ROWS_READ.store(0, std::sync::atomic::Ordering::SeqCst);
    MAX_BYTES_PASSED.store(0, std::sync::atomic::Ordering::SeqCst);
    let directory = tempfile::TempDir::new().unwrap();
    let connection_id = Uuid::new_v4();
    let tokens = Arc::new(TokenStore::open(directory.path().join("tokens.json")).unwrap());
    let (_, plaintext) = tokens
        .issue("bounded".into(), TokenPermissions::ReadOnly, vec![connection_id], None)
        .unwrap();
    let token = tokens.authenticate(&plaintext).unwrap();
    let bridge = McpBridge::with_limits(
        Arc::new(RowsProvider {
            connection_id,
            fixture: RowFixture::Counted,
        }),
        tokens,
        McpLimits {
            max_rows: 3,
            ..McpLimits::default()
        },
    );
    let result = bridge
        .execute_query(&token, connection_id, "SELECT note FROM notes")
        .await
        .unwrap();
    assert!(result.truncated);
    assert_eq!(result.result_sets[0].rows.len(), 3);
    assert_eq!(ROWS_READ.load(std::sync::atomic::Ordering::SeqCst), 4);
    assert_eq!(
        MAX_BYTES_PASSED.load(std::sync::atomic::Ordering::SeqCst),
        8 * 1024 * 1024
    );
}
