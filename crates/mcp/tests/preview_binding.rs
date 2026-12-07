#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bookie_core::{
    ColumnInfo, Connection, DriverError, ExecResult, ForeignKeyInfo, IndexInfo, QueryResult, TableInfo, Transaction,
    Value,
};
use bookie_mcp::{
    ConnectionProvider, McpBridge, McpToken, TokenPermissions, TokenStore, WriteMode, WriteOutcome, dispatch,
};
use bookie_policy::Principal;
use bookie_storage::SavedConnection;
use serde_json::json;
use uuid::Uuid;

struct PreviewTransaction;

#[async_trait]
impl Transaction for PreviewTransaction {
    async fn query(&mut self, _: &str) -> Result<QueryResult, DriverError> {
        Ok(QueryResult {
            columns: Vec::new(),
            rows: vec![vec![Value::Int(0)]].into(),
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
        Ok(())
    }
}

struct CountingConnection {
    committed: Arc<AtomicUsize>,
}

#[async_trait]
impl Connection for CountingConnection {
    async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError> {
        Ok(Vec::new())
    }

    async fn fetch_columns(&self, _: Option<&str>, _: &str) -> Result<Vec<ColumnInfo>, DriverError> {
        Ok(Vec::new())
    }

    async fn fetch_rows(&self, _: Option<&str>, _: &str, _: u64, _: u64) -> Result<QueryResult, DriverError> {
        Err(DriverError::Unsupported("unused".into()))
    }

    async fn query(&self, _: &str) -> Result<QueryResult, DriverError> {
        Err(DriverError::Unsupported("unused".into()))
    }

    async fn execute(&self, _: &str) -> Result<ExecResult, DriverError> {
        self.committed.fetch_add(1, Ordering::SeqCst);
        Ok(ExecResult { rows_affected: 1 })
    }

    async fn execute_params(&self, _: &str, _: &[Value]) -> Result<ExecResult, DriverError> {
        Err(DriverError::Unsupported("unused".into()))
    }

    async fn execute_in_transaction(&self, _: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError> {
        Err(DriverError::Unsupported("unused".into()))
    }

    async fn fetch_indexes(&self, _: Option<&str>, _: &str) -> Result<Vec<IndexInfo>, DriverError> {
        Ok(Vec::new())
    }

    async fn fetch_foreign_keys(&self, _: Option<&str>, _: &str) -> Result<Vec<ForeignKeyInfo>, DriverError> {
        Ok(Vec::new())
    }

    async fn begin(&self) -> Result<Box<dyn Transaction>, DriverError> {
        Ok(Box::new(PreviewTransaction))
    }

    async fn ping(&self) -> Result<(), DriverError> {
        Ok(())
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

struct Provider {
    connection_id: Uuid,
    connection: Arc<dyn Connection>,
    epoch: Mutex<Option<String>>,
    opened: AtomicUsize,
}

fn saved(id: Uuid) -> SavedConnection {
    SavedConnection {
        auth_source: None,
        id,
        name: "stub".into(),
        driver_id: "postgres".into(),
        host: "localhost".into(),
        port: 5432,
        socket_dir: None,
        socket_path: None,
        database: "stub".into(),
        username: "stub".into(),
        use_tls: false,
        tls_mode: None,
        tls_root_cert: None,
        tls_client_cert: None,
        tls_client_key: None,
        read_only: false,
        auth_mode: Default::default(),
        environment: Default::default(),
        ssh: None,
        last_opened_at: None,
        connect_timeout_secs: None,
        query_timeout_secs: None,
        attached_databases: Vec::new(),
        tls_strict_encryption: false,
    }
}

#[async_trait]
impl ConnectionProvider for Provider {
    async fn list_saved_connections(&self) -> Result<Vec<SavedConnection>, String> {
        Ok(vec![saved(self.connection_id)])
    }

    async fn connection(&self, _: Uuid, _: Principal) -> Result<Arc<dyn Connection>, String> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        Ok(self.connection.clone())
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

    async fn session_epoch(&self, _: Uuid) -> Option<String> {
        self.epoch.lock().unwrap().clone()
    }
}

struct Harness {
    bridge: McpBridge,
    provider: Arc<Provider>,
    token: McpToken,
    other_token: McpToken,
    read_only_token: McpToken,
    connection_id: Uuid,
    committed: Arc<AtomicUsize>,
    _directory: tempfile::TempDir,
}

fn harness() -> Harness {
    let committed = Arc::new(AtomicUsize::new(0));
    let connection_id = Uuid::new_v4();
    let directory = tempfile::tempdir().unwrap();
    let tokens = Arc::new(TokenStore::open(directory.path().join("tokens.json")).unwrap());
    let (_, first) = tokens
        .issue("first".into(), TokenPermissions::ReadWrite, vec![connection_id], None)
        .unwrap();
    let (_, second) = tokens
        .issue("second".into(), TokenPermissions::ReadWrite, vec![connection_id], None)
        .unwrap();
    let (_, read_only) = tokens
        .issue("reader".into(), TokenPermissions::ReadOnly, vec![connection_id], None)
        .unwrap();
    let provider = Arc::new(Provider {
        connection_id,
        connection: Arc::new(CountingConnection {
            committed: committed.clone(),
        }),
        epoch: Mutex::new(Some("session-1".into())),
        opened: AtomicUsize::new(0),
    });
    let bridge = McpBridge::new(provider.clone(), tokens);
    let token = bridge.authenticate(&first).unwrap();
    let other_token = bridge.authenticate(&second).unwrap();
    let read_only_token = bridge.authenticate(&read_only).unwrap();
    Harness {
        bridge,
        provider,
        token,
        other_token,
        read_only_token,
        connection_id,
        committed,
        _directory: directory,
    }
}

async fn preview(h: &Harness, sql: &str) -> Uuid {
    match h
        .bridge
        .execute_write_structured(&h.token, h.connection_id, sql, WriteMode::Preview)
        .await
        .unwrap()
    {
        WriteOutcome::Preview { preview_id, .. } => preview_id,
        other => panic!("expected a preview: {other:?}"),
    }
}

async fn commit(h: &Harness, token: &McpToken, sql: &str, id: Uuid) -> Result<WriteOutcome, bookie_mcp::McpToolError> {
    h.bridge
        .execute_write_structured(token, h.connection_id, sql, WriteMode::Commit(id))
        .await
}

const SQL: &str = "UPDATE accounts SET balance = 0 WHERE id = 7";

#[tokio::test]
async fn a_preview_id_commits_exactly_that_statement_once() {
    let h = harness();
    let id = preview(&h, SQL).await;
    assert_eq!(h.committed.load(Ordering::SeqCst), 0, "a preview changes nothing");

    let committed = commit(&h, &h.token, SQL, id).await.unwrap();
    assert!(matches!(committed, WriteOutcome::Committed { rows_affected: 1 }));
    assert_eq!(h.committed.load(Ordering::SeqCst), 1);

    let reused = commit(&h, &h.token, SQL, id).await.unwrap_err();
    assert_eq!(reused.code, "preview_binding_refused");
    assert_eq!(h.committed.load(Ordering::SeqCst), 1, "a preview id is single use");
}

#[tokio::test]
async fn a_commit_without_a_preview_id_is_refused_before_anything_runs() {
    let h = harness();
    let refused = WriteMode::from_request(false, None).unwrap_err();
    assert_eq!(refused.code, "preview_binding_refused");
    let unknown = commit(&h, &h.token, SQL, Uuid::new_v4()).await.unwrap_err();
    assert_eq!(unknown.code, "preview_binding_refused");
    assert_eq!(h.committed.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_changed_statement_is_refused_and_spends_the_id() {
    let h = harness();
    let id = preview(&h, SQL).await;
    let widened = "UPDATE accounts SET balance = 0";
    let refused = commit(&h, &h.token, widened, id).await.unwrap_err();
    assert_eq!(refused.code, "preview_binding_refused");
    assert_eq!(h.committed.load(Ordering::SeqCst), 0);
    let retried = commit(&h, &h.token, SQL, id).await.unwrap_err();
    assert_eq!(
        retried.code, "preview_binding_refused",
        "the failed attempt used the id up"
    );
    assert_eq!(h.committed.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn another_token_cannot_use_a_preview_it_did_not_make() {
    let h = harness();
    let id = preview(&h, SQL).await;
    let refused = commit(&h, &h.other_token, SQL, id).await.unwrap_err();
    assert_eq!(refused.code, "preview_binding_refused");
    assert_eq!(h.committed.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_preview_is_void_once_the_connection_or_policy_changes() {
    let h = harness();
    let id = preview(&h, SQL).await;
    *h.provider.epoch.lock().unwrap() = Some("session-2".into());
    let refused = commit(&h, &h.token, SQL, id).await.unwrap_err();
    assert_eq!(refused.code, "preview_binding_refused");
    assert_eq!(h.committed.load(Ordering::SeqCst), 0);

    let fresh = preview(&h, SQL).await;
    assert!(
        commit(&h, &h.token, SQL, fresh).await.is_ok(),
        "a new preview works on the new session"
    );
}

#[tokio::test]
async fn the_tool_returns_a_preview_id_and_a_commit_needs_it() {
    let h = harness();
    let call = |args: serde_json::Value| dispatch(&h.bridge, &h.token, "execute_write", args);
    let id_text = {
        let previewed = call(json!({"connection_id": h.connection_id, "sql": SQL}))
            .await
            .unwrap();
        assert_eq!(previewed["preview"], true);
        previewed["preview_id"]
            .as_str()
            .expect("the preview names its id")
            .to_string()
    };

    let without = call(json!({"connection_id": h.connection_id, "sql": SQL, "preview": false}))
        .await
        .unwrap_err();
    assert!(without.contains("preview_id"), "{without}");
    let malformed = call(json!({"connection_id": h.connection_id, "sql": SQL, "preview": false, "preview_id": "nope"}))
        .await
        .unwrap_err();
    assert!(malformed.contains("preview_id"), "{malformed}");
    assert_eq!(h.committed.load(Ordering::SeqCst), 0);

    let committed =
        call(json!({"connection_id": h.connection_id, "sql": SQL, "preview": false, "preview_id": id_text}))
            .await
            .unwrap();
    assert_eq!(committed["committed"], true);
    assert_eq!(h.committed.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_read_only_token_gets_the_permission_error_not_a_binding_error() {
    let h = harness();
    let error = dispatch(
        &h.bridge,
        &h.read_only_token,
        "execute_write",
        json!({"connection_id": h.connection_id, "sql": SQL, "preview": false}),
    )
    .await
    .unwrap_err();
    assert!(error.contains("scope"), "{error}");
}

#[tokio::test]
async fn a_preview_ignores_a_malformed_preview_id() {
    let h = harness();
    let previewed = dispatch(
        &h.bridge,
        &h.token,
        "execute_write",
        json!({"connection_id": h.connection_id, "sql": SQL, "preview_id": "not-a-uuid"}),
    )
    .await
    .unwrap();
    assert_eq!(previewed["preview"], true);
}

#[tokio::test]
async fn an_unknown_preview_id_is_refused_before_any_connection_is_opened() {
    let h = harness();
    let refused = commit(&h, &h.token, SQL, Uuid::new_v4()).await.unwrap_err();
    assert_eq!(refused.code, "preview_binding_refused");
    assert_eq!(
        h.provider.opened.load(Ordering::SeqCst),
        0,
        "a bogus id costs no session"
    );
}
