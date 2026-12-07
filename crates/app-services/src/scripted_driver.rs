use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use bookie_core::{
    ColumnInfo, ConnectOptions, Connection, DatabaseDriver, DriverError, ExecResult, QueryResult, TableInfo, Value,
};
use tokio::sync::Notify;

pub const DRIVER_ID: &str = "scripted";

#[derive(Clone)]
pub enum Reply {
    Rows {
        columns: Vec<String>,
        rows: Vec<Vec<Value>>,
    },
    AppliedThenUnknown(String),
    Fail(String),
    Hold,
    Notify(Arc<Notify>, Box<Reply>),
    AfterGate(Arc<Notify>, Box<Reply>),
    Signal(std::sync::mpsc::Sender<()>, Box<Reply>),
    SignalAfter(tokio::sync::watch::Sender<bool>, Box<Reply>),
}

#[derive(Default)]
pub struct Script {
    rules: Mutex<Vec<(String, Reply)>>,
    tables: Mutex<Vec<TableInfo>>,
    calls: Mutex<Vec<String>>,
    applied: Mutex<Vec<String>>,
    abandoned: AtomicUsize,
}

impl Script {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn on(&self, needle: &str, reply: Reply) {
        lock(&self.rules).push((needle.to_string(), reply));
    }

    pub fn set_tables(&self, tables: Vec<TableInfo>) {
        *lock(&self.tables) = tables;
    }

    pub fn calls(&self) -> Vec<String> {
        lock(&self.calls).clone()
    }

    pub fn applied(&self) -> Vec<String> {
        lock(&self.applied).clone()
    }

    pub fn abandoned(&self) -> usize {
        self.abandoned.load(Ordering::SeqCst)
    }

    fn reply_for(&self, sql: &str) -> Reply {
        lock(&self.rules)
            .iter()
            .find(|(needle, _)| sql.contains(needle.as_str()))
            .map_or(
                Reply::Rows {
                    columns: Vec::new(),
                    rows: Vec::new(),
                },
                |(_, reply)| reply.clone(),
            )
    }

    async fn run(&self, sql: &str) -> Result<QueryResult, DriverError> {
        lock(&self.calls).push(sql.to_string());
        let reply = self.reply_for(sql);
        if matches!(&reply, Reply::AppliedThenUnknown(_)) {
            lock(&self.applied).push(sql.to_string());
        }
        let mut abandon = Abandon(Some(&self.abandoned));
        let result = answer(reply).await;
        abandon.0 = None;
        result
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Abandon<'a>(Option<&'a AtomicUsize>);

impl Drop for Abandon<'_> {
    fn drop(&mut self) {
        if let Some(count) = self.0 {
            count.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[derive(Default)]
struct SignalOnDrop(Vec<tokio::sync::watch::Sender<bool>>);

impl Drop for SignalOnDrop {
    fn drop(&mut self) {
        for signal in self.0.drain(..) {
            let _ = signal.send(true);
        }
    }
}

async fn answer(mut reply: Reply) -> Result<QueryResult, DriverError> {
    let mut completed = SignalOnDrop::default();
    loop {
        reply = match reply {
            Reply::Notify(notify, next) => {
                notify.notify_one();
                *next
            }
            Reply::AfterGate(gate, next) => {
                gate.notified().await;
                *next
            }
            Reply::Signal(entered, next) => {
                let _ = entered.send(());
                *next
            }
            Reply::SignalAfter(signal, next) => {
                completed.0.push(signal);
                *next
            }
            Reply::Hold => std::future::pending().await,
            Reply::Fail(message) => {
                return Err(DriverError::Query {
                    message,
                    sqlstate: None,
                    position: None,
                    hint: None,
                });
            }
            Reply::AppliedThenUnknown(message) => {
                return Err(DriverError::OperationOutcomeUnknown {
                    source: Box::new(DriverError::query(message)),
                });
            }
            Reply::Rows { columns, rows } => {
                return Ok(QueryResult {
                    columns: columns.into_iter().map(text_column).collect(),
                    rows: rows.into(),
                    truncated: false,
                });
            }
        };
    }
}

fn text_column(name: String) -> ColumnInfo {
    ColumnInfo {
        name,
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
    }
}

pub fn saved_connection() -> bookie_storage::SavedConnection {
    bookie_storage::SavedConnection {
        auth_source: None,
        id: uuid::Uuid::new_v4(),
        name: "scripted".into(),
        driver_id: DRIVER_ID.into(),
        host: String::new(),
        port: 0,
        socket_dir: None,
        socket_path: None,
        database: "scripted".into(),
        username: String::new(),
        use_tls: false,
        tls_mode: Some(bookie_core::TlsMode::Disabled),
        tls_root_cert: None,
        tls_client_cert: None,
        tls_client_key: None,
        read_only: true,
        auth_mode: bookie_core::AuthMode::Password,
        environment: bookie_core::Environment::Local,
        ssh: None,
        last_opened_at: None,
        connect_timeout_secs: None,
        query_timeout_secs: None,
        attached_databases: Vec::new(),
        tls_strict_encryption: false,
    }
}

pub struct ScriptedDriver(pub Arc<Script>);

#[async_trait]
impl DatabaseDriver for ScriptedDriver {
    fn id(&self) -> &'static str {
        DRIVER_ID
    }

    fn display_name(&self) -> &'static str {
        "Scripted test driver"
    }

    fn default_port(&self) -> u16 {
        0
    }

    async fn connect(&self, _opts: ConnectOptions) -> Result<Box<dyn Connection>, DriverError> {
        Ok(Box::new(ScriptedConnection(self.0.clone())))
    }

    fn supports_integrated_auth(&self) -> bool {
        true
    }
}

struct ScriptedConnection(Arc<Script>);

#[async_trait]
impl Connection for ScriptedConnection {
    async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError> {
        Ok(lock(&self.0.tables).clone())
    }

    async fn fetch_columns(&self, _schema: Option<&str>, table: &str) -> Result<Vec<ColumnInfo>, DriverError> {
        Ok(self.0.run(&format!("COLUMNS {table}")).await?.columns)
    }

    async fn fetch_rows(
        &self,
        _schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
    ) -> Result<QueryResult, DriverError> {
        self.0.run(&format!("ROWS {table} {offset} {limit}")).await
    }

    async fn query(&self, sql: &str) -> Result<QueryResult, DriverError> {
        self.0.run(sql).await
    }

    async fn execute(&self, sql: &str) -> Result<ExecResult, DriverError> {
        let result = self.0.run(sql).await?;
        Ok(ExecResult {
            rows_affected: result.rows.len() as u64,
        })
    }

    async fn execute_params(&self, sql: &str, _params: &[Value]) -> Result<ExecResult, DriverError> {
        self.execute(sql).await
    }

    async fn execute_in_transaction(&self, statements: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError> {
        let mut counts = Vec::with_capacity(statements.len());
        for (sql, _) in statements {
            counts.push(self.execute(sql).await?.rows_affected);
        }
        Ok(counts)
    }

    async fn execute_in_transaction_checked(
        &self,
        statements: &[(String, Vec<Value>)],
        expect_one: &[usize],
    ) -> Result<Vec<u64>, DriverError> {
        let counts = self.execute_in_transaction(statements).await?;
        if expect_one
            .iter()
            .any(|&index| counts.get(index).is_none_or(|&count| count != 1))
        {
            return Err(DriverError::ConcurrentModification);
        }
        Ok(counts)
    }

    async fn ping(&self) -> Result<(), DriverError> {
        Ok(())
    }

    async fn open_session(&self) -> Result<Box<dyn bookie_core::Session>, DriverError> {
        Ok(Box::new(ScriptedSession(self.0.clone())))
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

struct ScriptedSession(Arc<Script>);

#[async_trait]
impl bookie_core::Session for ScriptedSession {
    async fn query_params_controlled(
        &mut self,
        sql: &str,
        _params: &[Value],
        control: &bookie_core::OperationControl,
    ) -> Result<QueryResult, DriverError> {
        bookie_core::run_controlled(self.0.run(sql), control).await
    }

    async fn commit_controlled(
        &mut self,
        _control: &bookie_core::OperationControl,
    ) -> Result<bookie_core::SessionCommitOutcome, DriverError> {
        Ok(bookie_core::SessionCommitOutcome::Committed)
    }

    fn is_usable(&self) -> bool {
        true
    }

    fn transaction_open(&self) -> bool {
        true
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bookie_core::OperationControl;
    use std::time::Duration;

    async fn connection(script: &Arc<Script>) -> Box<dyn Connection> {
        ScriptedDriver(script.clone())
            .connect(ConnectOptions::default())
            .await
            .expect("scripted connect")
    }

    #[tokio::test]
    async fn the_first_matching_rule_answers_and_every_call_is_recorded() {
        let script = Script::new();
        script.on(
            "FROM orders",
            Reply::Rows {
                columns: vec!["id".into()],
                rows: vec![vec![Value::Int(7)]],
            },
        );
        script.on("FROM", Reply::Fail("no such table".into()));
        let connection = connection(&script).await;

        let rows = connection.query("SELECT id FROM orders").await.expect("rows");
        let failure = connection.query("SELECT 1 FROM missing").await.expect_err("failure");

        assert_eq!(rows.columns[0].name, "id");
        assert_eq!(rows.rows.len(), 1);
        assert!(failure.to_string().contains("no such table"), "{failure}");
        assert_eq!(script.calls(), ["SELECT id FROM orders", "SELECT 1 FROM missing"]);
        assert_eq!(script.abandoned(), 0);
    }

    #[tokio::test]
    async fn a_held_read_ends_only_when_the_caller_cancels_and_is_counted_as_abandoned() {
        let script = Script::new();
        script.on("SLOW", Reply::Hold);
        let connection = connection(&script).await;
        let control = OperationControl::with_timeout(Duration::from_secs(30));
        let cancel = control.cancellation_token().clone();

        let read = connection.query_controlled("SELECT SLOW", &control);
        let (result, ()) = tokio::join!(read, async { cancel.cancel() });

        assert!(
            matches!(&result, Err(DriverError::OperationOutcomeUnknown { source }) if matches!(**source, DriverError::Cancelled)),
            "{result:?}"
        );
        assert_eq!(script.calls(), ["SELECT SLOW"]);
        assert_eq!(script.abandoned(), 1);
    }

    #[tokio::test]
    async fn a_gated_read_waits_for_the_test_to_open_the_gate() {
        let script = Script::new();
        let gate = Arc::new(Notify::new());
        script.on(
            "GATED",
            Reply::AfterGate(
                gate.clone(),
                Box::new(Reply::Rows {
                    columns: vec!["n".into()],
                    rows: vec![vec![Value::Int(1)]],
                }),
            ),
        );
        let connection = connection(&script).await;
        let mut read = Box::pin(connection.query("SELECT GATED"));

        assert!(
            futures_poll_once(&mut read).await.is_none(),
            "the read waits at the gate"
        );
        gate.notify_one();
        let rows = read.await.expect("rows after the gate opens");

        assert_eq!(rows.rows.len(), 1);
        assert_eq!(script.abandoned(), 0);
    }

    async fn futures_poll_once<F: std::future::Future + Unpin>(future: &mut F) -> Option<F::Output> {
        tokio::select! {
            biased;
            output = future => Some(output),
            () = tokio::task::yield_now() => None,
        }
    }
}
