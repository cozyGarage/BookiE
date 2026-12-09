use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bookie_app_services::command_bridge::{ChannelEventSink, Command, DispatchContext, Epoch, Event, dispatch};
use bookie_app_services::database_service::ConnectionOverview;
use bookie_app_services::driver_failure_message::driver_failure_message;
use bookie_app_services::er_diagram::read::SchemaRead;
use bookie_app_services::read_session::{ConnectionSummary, list_saved_connections};
use bookie_app_services::read_session_store::{
    OpenedSession, ReadSessionStore, SessionId, SubscriptionRequest, SubscriptionSample, SubscriptionSampler,
};
use bookie_app_services::value_search::{
    SearchLimits, SearchOptions, SearchReport, SearchRequest, SearchSource, TableTarget, run_search,
};
use bookie_core::{
    ColumnInfo, DriverError, ObjectWriteCapabilities, OperationControl, QueryResult, QueryResultBudget, QueryRows,
    TableInfo,
};
use tokio_util::sync::CancellationToken;

use crate::model::{Cell, ColumnMeta, Diff, FindResult, PAGE_ROWS, Predicate};
use crate::shell::table_label;
use crate::source::{ResultSource, ViewAccess, WriteOperation, filter_buffered_rows, find_buffered_rows};

#[path = "live_query_stream.rs"]
mod live_query_stream;
pub use live_query_stream::editor_stream_candidate;

pub fn saved_connections() -> Result<Vec<ConnectionSummary>, String> {
    bookie_app_services::service_runtime::block_on(list_saved_connections())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    Saved(String),
    File(std::path::PathBuf),
}

#[derive(Clone, Debug)]
pub struct QueryFailure {
    pub cancelled: bool,
    pub message: String,
    pub position: Option<usize>,
    pub hint: Option<String>,
}

impl From<&str> for QueryFailure {
    fn from(message: &str) -> Self {
        Self::from(message.to_owned())
    }
}

impl From<String> for QueryFailure {
    fn from(message: String) -> Self {
        Self {
            cancelled: false,
            message,
            position: None,
            hint: None,
        }
    }
}

impl From<bookie_app_services::driver_error_presentation::DriverFailurePresentation> for QueryFailure {
    fn from(failure: bookie_app_services::driver_error_presentation::DriverFailurePresentation) -> Self {
        let position = match &failure {
            bookie_app_services::driver_error_presentation::DriverFailurePresentation::Query { position, .. } => {
                *position
            }
            _ => None,
        };
        let hint = match &failure {
            bookie_app_services::driver_error_presentation::DriverFailurePresentation::Query { hint, .. } => {
                hint.clone()
            }
            _ => None,
        };
        Self {
            cancelled: matches!(
                failure,
                bookie_app_services::driver_error_presentation::DriverFailurePresentation::Cancelled
            ),
            message: driver_failure_message(&failure),
            position,
            hint,
        }
    }
}

pub const ROW_CAP: u64 = 100_000;

const PAGE_TIMEOUT: Duration = Duration::from_secs(30);

fn table_count_sql(driver_id: &str, table: &TableInfo) -> String {
    let quote = |identifier| bookie_core::sql_dialect::quote_ident(driver_id, identifier);
    let target = match table.schema.as_deref() {
        Some(schema) => format!("{}.{}", quote(schema), quote(&table.name)),
        None => quote(&table.name),
    };
    let count = bookie_core::sql_dialect::count_all_expression(driver_id);
    format!("SELECT {count} FROM {target}")
}

pub struct LiveSession {
    runtime: Arc<tokio::runtime::Runtime>,
    sessions: ReadSessionStore,
    session_id: SessionId,
    epoch: AtomicU64,
    metadata_epoch: AtomicU64,
    inventory_epoch: AtomicU64,
    pub driver_id: String,
    pub reopen_read_session_after_write: bool,
    pub supports_interactive_transactions: bool,
    pub label: String,
    tables: std::sync::Mutex<Arc<Vec<TableInfo>>>,
    catalog_truncated: std::sync::atomic::AtomicBool,
    pub saved: Option<(uuid::Uuid, String)>,
    pub writable: Option<uuid::Uuid>,
    pub stamp: Option<String>,
    supports_snapshot_cursor: bool,
    single_result_set: bool,
    column_cache: std::sync::Mutex<ColumnCache>,
}

type ColumnKey = (Option<String>, String);

#[derive(Default)]
struct ColumnCache {
    tables: std::collections::HashMap<ColumnKey, Vec<ColumnInfo>>,
    pending: std::collections::HashMap<ColumnKey, Arc<()>>,
    write_capabilities: std::collections::HashMap<ColumnKey, ObjectWriteCapabilities>,
    #[cfg(test)]
    reads: usize,
}

impl ColumnCache {
    fn get(&self, key: &ColumnKey) -> Option<&Vec<ColumnInfo>> {
        self.tables.get(key)
    }

    fn forget(&mut self) {
        self.tables.clear();
        self.pending.clear();
        self.write_capabilities.clear();
    }

    fn begin(&mut self, key: ColumnKey) -> Arc<()> {
        let request = Arc::new(());
        self.pending.insert(key, request.clone());
        request
    }

    fn finish(&mut self, key: ColumnKey, request: &Arc<()>, columns: Option<&[ColumnInfo]>) {
        if self
            .pending
            .get(&key)
            .is_some_and(|current| Arc::ptr_eq(current, request))
        {
            self.pending.remove(&key);
            if let Some(columns) = columns {
                self.tables.insert(key, columns.to_vec());
            }
        }
    }
}

fn live_database_service(
    prompter: Option<Arc<dyn bookie_app_services::ssh_prompt::Prompter>>,
) -> bookie_app_services::database_service::DatabaseService {
    let database = bookie_app_services::database_service::DatabaseService::new();
    database.enable_system_openssh_on_demand();
    if let Some(prompter) = prompter {
        database.enable_builtin_ssh_prompter(prompter);
    }
    database
}

impl LiveSession {
    pub fn review_saved_snapshot_recovery_controlled(
        connection_id: uuid::Uuid,
        cancellation: &CancellationToken,
        prompter: Option<Arc<dyn bookie_app_services::ssh_prompt::Prompter>>,
    ) -> Result<bookie_app_services::database_snapshots::DatabaseSnapshotRecoveryReport, String> {
        let runtime = bookie_app_services::service_runtime::runtime()?;
        let database = live_database_service(prompter);
        let sessions = ReadSessionStore::new(Arc::new(drivers_registry::default_registry()), Arc::new(database));
        Self::run_with_runtime(
            &runtime,
            sessions.review_saved_snapshot_recovery(connection_id, cancellation, Duration::from_secs(30)),
        )
        .map_err(|error| error.to_string())
    }

    pub fn cache_identity(&self) -> String {
        self.saved
            .as_ref()
            .map_or_else(|| format!("{:?}", self.session_id), |(id, _)| id.to_string())
    }

    pub fn database_service(&self) -> &Arc<bookie_app_services::database_service::DatabaseService> {
        self.sessions.database_service()
    }

    pub fn supports_database_snapshots(&self) -> bool {
        drivers_registry::default_registry()
            .get(&self.driver_id)
            .is_some_and(|driver| driver.snapshot_support() != bookie_core::DatabaseSnapshotSupport::Unsupported)
    }

    pub fn run_database_snapshot_job(
        &self,
        job: bookie_app_services::read_session_store::DatabaseSnapshotJob,
        cancellation: &CancellationToken,
    ) -> Result<bookie_app_services::read_session_store::DatabaseSnapshotJobResult, String> {
        let control = OperationControl::new(cancellation.clone(), None);
        self.run_session_work(self.sessions.run_database_snapshot_job(self.session_id, job, &control))
            .map_err(|error| match error {
                DriverError::Cancelled => "The database snapshot operation was canceled".into(),
                error => error.to_string(),
            })
    }

    pub fn query_timeout_secs(&self) -> Option<u32> {
        self.saved
            .as_ref()
            .and_then(|(id, _)| self.database_service().metadata(*id))
            .and_then(|metadata| metadata.query_timeout_secs)
    }

    pub fn supports_table_row_count(&self) -> bool {
        matches!(
            self.driver_id.as_str(),
            "cassandra" | "clickhouse" | "duckdb" | "mssql" | "mysql" | "oracle" | "postgres" | "sqlite"
        )
    }

    pub fn database_label(&self) -> &str {
        if self.driver_id == "sqlite" {
            "main"
        } else {
            &self.label
        }
    }

    pub fn open(origin: &Origin) -> Result<Arc<LiveSession>, String> {
        Self::open_controlled(origin, &CancellationToken::new())
    }

    pub fn open_controlled(origin: &Origin, cancellation: &CancellationToken) -> Result<Arc<LiveSession>, String> {
        Self::open_controlled_with_prompter(origin, cancellation, None)
    }

    pub fn open_controlled_with_prompter(
        origin: &Origin,
        cancellation: &CancellationToken,
        prompter: Option<Arc<dyn bookie_app_services::ssh_prompt::Prompter>>,
    ) -> Result<Arc<LiveSession>, String> {
        let runtime = bookie_app_services::service_runtime::runtime()?;
        let (sessions, opened, saved, writable, stamp) =
            runtime.block_on(open_session(origin, cancellation.clone(), prompter))?;
        let writable = saved.as_ref().filter(|_| writable).map(|(id, _)| *id);
        Ok(Arc::new(LiveSession {
            driver_id: opened.driver_id.clone(),
            reopen_read_session_after_write: opened.reopen_read_session_after_write,
            supports_interactive_transactions: opened.supports_interactive_transactions,
            runtime,
            sessions,
            session_id: opened.session_id,
            epoch: AtomicU64::new(0),
            metadata_epoch: AtomicU64::new(0),
            inventory_epoch: AtomicU64::new(0),
            column_cache: std::sync::Mutex::new(ColumnCache::default()),
            label: opened.label,
            tables: std::sync::Mutex::new(Arc::new(opened.tables)),
            catalog_truncated: std::sync::atomic::AtomicBool::new(opened.catalog_truncated),
            saved,
            writable,
            stamp,
            supports_snapshot_cursor: opened.supports_snapshot_cursor,
            single_result_set: opened.single_result_set,
        }))
    }

    #[doc(hidden)]
    pub fn from_store(
        runtime: tokio::runtime::Runtime,
        sessions: ReadSessionStore,
        opened: OpenedSession,
    ) -> Arc<LiveSession> {
        Arc::new(LiveSession {
            driver_id: opened.driver_id,
            reopen_read_session_after_write: opened.reopen_read_session_after_write,
            supports_interactive_transactions: opened.supports_interactive_transactions,
            runtime: Arc::new(runtime),
            sessions,
            session_id: opened.session_id,
            epoch: AtomicU64::new(0),
            metadata_epoch: AtomicU64::new(0),
            inventory_epoch: AtomicU64::new(0),
            column_cache: std::sync::Mutex::new(ColumnCache::default()),
            label: opened.label,
            tables: std::sync::Mutex::new(Arc::new(opened.tables)),
            catalog_truncated: std::sync::atomic::AtomicBool::new(opened.catalog_truncated),
            saved: None,
            writable: None,
            stamp: None,
            supports_snapshot_cursor: opened.supports_snapshot_cursor,
            single_result_set: opened.single_result_set,
        })
    }

    pub fn record_history(
        self: &Arc<Self>,
        sql: &str,
        started_at: std::time::SystemTime,
        elapsed: Duration,
        rows: Option<i64>,
        error: Option<String>,
    ) {
        if sql.len() > bookie_app_services::statement_history::MAX_QUERY_BYTES {
            return;
        }
        let Some((connection_id, connection_name)) = self.saved.clone() else {
            return;
        };
        let statement = bookie_app_services::statement_history::Statement {
            query: sql.to_owned(),
            driver_id: self.driver_id.clone(),
            connection_id,
            connection_name,
            started_at,
            duration_ms: i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX),
            rows,
            error,
            cancelled: false,
            source: bookie_app_services::statement_history::Source::Editor,
        };
        self.runtime.spawn(async move {
            if let Err(error) = bookie_app_services::statement_history::record(statement).await {
                tracing::warn!(%error, "history record failed");
            }
        });
    }

    pub fn with_driver_id(self: &Arc<Self>, driver_id: &str) -> Arc<Self> {
        let registry = Arc::new(drivers_registry::default_registry());
        let driver = registry.get(driver_id);
        let single_result_set = driver
            .as_ref()
            .is_some_and(|driver| driver.returns_at_most_one_result_set());
        let reopen_read_session_after_write = driver
            .as_ref()
            .is_some_and(|driver| driver.capabilities().reopen_read_session_after_write);
        let supports_interactive_transactions = driver
            .as_ref()
            .is_some_and(|driver| driver.capabilities().supports_interactive_transactions);
        let sessions = ReadSessionStore::new(
            registry,
            Arc::new(bookie_app_services::database_service::DatabaseService::new()),
        );
        Arc::new(LiveSession {
            runtime: self.runtime.clone(),
            sessions,
            session_id: self.session_id,
            epoch: AtomicU64::new(0),
            metadata_epoch: AtomicU64::new(0),
            inventory_epoch: AtomicU64::new(0),
            column_cache: std::sync::Mutex::new(ColumnCache::default()),
            driver_id: driver_id.to_string(),
            reopen_read_session_after_write,
            supports_interactive_transactions,
            label: self.label.clone(),
            tables: std::sync::Mutex::new(self.tables()),
            catalog_truncated: std::sync::atomic::AtomicBool::new(self.catalog_truncated()),
            saved: self.saved.clone(),
            writable: self.writable,
            stamp: self.stamp.clone(),
            supports_snapshot_cursor: self.supports_snapshot_cursor,
            single_result_set,
        })
    }

    pub fn run_query(self: &Arc<Self>, sql: &str, max_rows: u64) -> Result<LiveTable, String> {
        self.run_query_controlled(sql, max_rows, &CancellationToken::new())
    }

    pub fn run_query_controlled(
        self: &Arc<Self>,
        sql: &str,
        max_rows: u64,
        cancellation: &CancellationToken,
    ) -> Result<LiveTable, String> {
        self.run_query_bound(sql, &[], max_rows, cancellation)
    }

    pub fn run_query_bound(
        self: &Arc<Self>,
        sql: &str,
        params: &[bookie_core::Value],
        max_rows: u64,
        cancellation: &CancellationToken,
    ) -> Result<LiveTable, String> {
        self.run_query_bound_detailed(sql, params, max_rows, cancellation)
            .map_err(|error| error.message)
    }

    fn name_the_read_path(&self, sql: &str, mut failure: QueryFailure) -> QueryFailure {
        if !failure.message.starts_with("Blocked by policy:") {
            return failure;
        }
        if failure.message.contains("could not be parsed")
            && let Some(parse) = bookie_app_services::parse_failure::parse_failure(sql, &self.driver_id)
        {
            failure.message = match parse.near {
                Some(near) => format!("Could not parse the statement near `{near}` (check it for a typo)"),
                None => "Could not parse the statement (check it for a typo)".into(),
            };
            failure.position = parse.position;
        } else if self.writable.is_some() && failure.message.contains("marked read-only") {
            failure.message =
                "Query tabs only read. To change data, press Begin transaction, run the statement, then Commit".into();
        }
        failure
    }

    pub fn run_query_bound_detailed(
        self: &Arc<Self>,
        sql: &str,
        params: &[bookie_core::Value],
        max_rows: u64,
        cancellation: &CancellationToken,
    ) -> Result<LiveTable, QueryFailure> {
        let epoch = self.next_epoch();
        self.query_at_epoch(sql, params, max_rows, cancellation, epoch)
    }

    pub fn run_side_query_bound(
        self: &Arc<Self>,
        sql: &str,
        params: &[bookie_core::Value],
        max_rows: u64,
        cancellation: &CancellationToken,
    ) -> Result<LiveTable, String> {
        let epoch = Epoch(self.epoch.load(Ordering::Relaxed));
        self.query_at_epoch(sql, params, max_rows, cancellation, epoch)
            .map_err(|error| error.message)
    }

    fn query_at_epoch(
        self: &Arc<Self>,
        sql: &str,
        params: &[bookie_core::Value],
        max_rows: u64,
        cancellation: &CancellationToken,
        epoch: Epoch,
    ) -> Result<LiveTable, QueryFailure> {
        if max_rows == 0 || max_rows > ROW_CAP {
            return Err(format!("Row limit must be between 1 and {ROW_CAP}").into());
        }
        let started = std::time::Instant::now();
        let (result, messages) = self
            .runtime
            .block_on(query_pages(
                &self.sessions,
                self.session_id,
                (sql, params),
                max_rows,
                cancellation,
                epoch,
                &self.epoch,
            ))
            .map_err(|failure| self.name_the_read_path(sql, failure))?;
        Ok(LiveTable {
            session: self.clone(),
            columns: result.columns.iter().map(column_meta).collect(),
            column_nullability: vec![None; result.columns.len()],
            estimated_retained_bytes: result.estimated_row_bytes(),
            result,
            snapshot_consistent: false,
            messages,
            executed_sql: Some(sql.to_owned()),
            load_elapsed: started.elapsed(),
            table: None,
            view_access: ViewAccess::Editable,
            write_capabilities: None,
        })
    }

    fn run_session_work<T>(&self, work: impl Future<Output = T>) -> T {
        Self::run_with_runtime(&self.runtime, work)
    }

    fn run_with_runtime<T>(runtime: &tokio::runtime::Runtime, work: impl Future<Output = T>) -> T {
        runtime.block_on(work)
    }

    pub fn open_editor_session(
        &self,
        control: &OperationControl,
    ) -> Result<bookie_app_services::interactive_session::SharedSession, QueryFailure> {
        self.run_session_work(async {
            let ceiling = tokio::time::Instant::now() + PAGE_TIMEOUT;
            let deadline = control.deadline().map_or(ceiling, |deadline| deadline.min(ceiling));
            tokio::select! {
                biased;
                _ = control.cancellation_token().cancelled() => Err(QueryFailure::from(bookie_app_services::driver_error_presentation::DriverFailurePresentation::Cancelled)),
                _ = tokio::time::sleep_until(deadline) => Err(QueryFailure::from("Opening the query session timed out".to_owned())),
                result = self.sessions.open_interactive(self.session_id) => result.map_err(QueryFailure::from),
            }
        })
    }

    pub fn close_editor_session(
        &self,
        shared: bookie_app_services::interactive_session::SharedSession,
    ) -> Result<(), QueryFailure> {
        self.runtime.block_on(async {
            tokio::time::timeout(
                PAGE_TIMEOUT,
                bookie_app_services::interactive_session::close_for_teardown(shared),
            )
            .await
            .map_err(|_| QueryFailure::from("Closing the query session timed out".to_owned()))?
            .map_err(|error| QueryFailure::from(bookie_app_services::driver_error_presentation::classify(&error)))
        })
    }

    pub fn run_editor_batch(
        self: &Arc<Self>,
        shared: Option<&bookie_app_services::interactive_session::SharedSession>,
        sql: &str,
        params: &[bookie_core::Value],
        control: &OperationControl,
        budget: &mut QueryResultBudget,
    ) -> Result<Vec<LiveTable>, QueryFailure> {
        let started = std::time::Instant::now();
        let mut batch = self
            .runtime
            .block_on(async {
                if let Some(shared) = shared {
                    let mut handle = bookie_app_services::interactive_session::lock_session(shared, control)
                        .await
                        .map_err(|error| {
                            QueryFailure::from(bookie_app_services::driver_error_presentation::classify(&error))
                        })?;
                    let session = handle
                        .as_mut()
                        .ok_or_else(|| QueryFailure::from("The query session closed".to_owned()))?;
                    session
                        .query_result_sets_with_audit(sql, params, control)
                        .await
                        .result
                        .map_err(|error| {
                            QueryFailure::from(bookie_app_services::driver_error_presentation::classify(&error))
                        })
                } else {
                    let epoch = Epoch(0);
                    bridge_query_detailed(
                        &self.sessions,
                        self.session_id,
                        (sql, params, query_batch_row_limit(self.single_result_set)),
                        control,
                        epoch,
                        &AtomicU64::new(0),
                    )
                    .await
                }
            })
            .map_err(|error| self.name_the_read_path(sql, error))?;
        let mut messages = std::mem::take(&mut batch.messages);
        if batch.result_sets.is_empty() {
            batch.result_sets.push(QueryResult {
                columns: Vec::new(),
                rows: QueryRows::new(),
                truncated: batch.truncated,
            });
        }
        let result = batch
            .result_sets
            .into_iter()
            .map(|mut result| {
                result.truncated = bound_query_result(&mut result, ROW_CAP as usize, budget) || batch.truncated;
                LiveTable {
                    session: self.clone(),
                    columns: result.columns.iter().map(column_meta).collect(),
                    column_nullability: vec![None; result.columns.len()],
                    estimated_retained_bytes: result.estimated_row_bytes(),
                    result,
                    snapshot_consistent: false,
                    messages: std::mem::take(&mut messages),
                    executed_sql: Some(sql.to_owned()),
                    load_elapsed: started.elapsed(),
                    table: None,
                    view_access: ViewAccess::Editable,
                    write_capabilities: None,
                }
            })
            .collect();
        Ok(result)
    }

    pub fn table_from_result(
        self: &Arc<Self>,
        result: QueryResult,
        sql: &str,
        cancellation: &CancellationToken,
    ) -> Result<LiveTable, String> {
        let started = std::time::Instant::now();
        let result = bounded_result(result, ROW_CAP, cancellation)?;
        Ok(LiveTable {
            session: self.clone(),
            columns: result.columns.iter().map(column_meta).collect(),
            column_nullability: vec![None; result.columns.len()],
            estimated_retained_bytes: result.estimated_row_bytes(),
            result,
            messages: Default::default(),
            snapshot_consistent: false,
            executed_sql: Some(sql.to_owned()),
            load_elapsed: started.elapsed(),
            table: None,
            view_access: ViewAccess::Editable,
            write_capabilities: None,
        })
    }

    pub fn data_dictionary_controlled(
        self: &Arc<Self>,
        capabilities: bookie_core::DriverCapabilities,
        cancellation: &CancellationToken,
    ) -> Result<LiveTable, String> {
        let epoch = Epoch(0);
        let current_epoch = AtomicU64::new(epoch.0);
        let started = std::time::Instant::now();
        let result = self.runtime.block_on(dictionary_pages(
            &self.sessions,
            self.session_id,
            capabilities,
            cancellation,
            epoch,
            &current_epoch,
        ))?;
        Ok(LiveTable {
            session: self.clone(),
            columns: result.columns.iter().map(column_meta).collect(),
            column_nullability: vec![None; result.columns.len()],
            estimated_retained_bytes: result.estimated_row_bytes(),
            result,
            snapshot_consistent: false,
            messages: Default::default(),
            executed_sql: None,
            load_elapsed: started.elapsed(),
            table: None,
            view_access: ViewAccess::Editable,
            write_capabilities: None,
        })
    }

    pub fn overview(&self) -> Result<Vec<ConnectionOverview>, String> {
        let epoch = Epoch(self.metadata_epoch.load(Ordering::Relaxed));
        let control = OperationControl::with_timeout(Duration::from_secs(5));
        let event = self.runtime.block_on(dispatch_read(
            DispatchContext::Sessions(&self.sessions),
            Command::ReadConnectionStatus {
                epoch,
                session_id: self.session_id,
            },
            &control,
            epoch,
            &self.metadata_epoch,
        ))?;
        let Event::ConnectionStatusRead { outcome, .. } = event else {
            return Err("The command bridge returned an unexpected event".into());
        };
        Ok(outcome)
    }

    pub fn count_table_rows(
        &self,
        table: &TableInfo,
        where_sql: &str,
        cancellation: &CancellationToken,
    ) -> Result<u64, String> {
        if !self.supports_table_row_count() {
            return Err("Exact row counts are not available for this database type".into());
        }
        let (sql, params) = if where_sql.trim().is_empty() {
            (table_count_sql(&self.driver_id, table), Vec::new())
        } else {
            let columns = self.read_columns(table, false, Duration::from_secs(10), cancellation)?;
            let filter = where_filter(where_sql);
            let query = browse_target(&self.driver_id, table, &columns, &filter)
                .count()
                .map_err(|error| error.to_string())?;
            (query.sql, query.params)
        };
        let epoch = Epoch(self.metadata_epoch.load(Ordering::Relaxed));
        let control = OperationControl::new(
            cancellation.clone(),
            Some(tokio::time::Instant::now() + Duration::from_secs(60)),
        );
        let result = self.runtime.block_on(bridge_query(
            &self.sessions,
            self.session_id,
            (&sql, &params),
            &control,
            epoch,
            &self.metadata_epoch,
        ))?;
        let Some(row) = result.rows.first().filter(|row| row.len() == 1) else {
            return Err("The database did not return one exact row count".into());
        };
        if result.truncated || result.rows.len() != 1 {
            return Err("The database did not return one exact row count".into());
        }
        match &row[0] {
            bookie_core::Value::Int(count) => u64::try_from(*count).map_err(|_| "The row count was negative".into()),
            bookie_core::Value::Decimal(count) if count.scale() == 0 => {
                u64::try_from(count.mantissa()).map_err(|_| "The row count is outside the supported range".into())
            }
            bookie_core::Value::Text(count) => count
                .parse::<u64>()
                .map_err(|_| "The database returned an invalid row count".into()),
            _ => Err("The database returned an unsupported row count value".into()),
        }
    }

    pub fn table_columns(&self, table: &TableInfo) -> Result<Vec<ColumnInfo>, String> {
        self.table_columns_controlled(table, &CancellationToken::new())
    }

    pub fn table_columns_controlled(
        &self,
        table: &TableInfo,
        cancellation: &CancellationToken,
    ) -> Result<Vec<ColumnInfo>, String> {
        self.read_columns(table, false, Duration::from_secs(10), cancellation)
    }

    pub fn edit_columns(&self, table: &TableInfo) -> Result<(Vec<ColumnInfo>, ViewAccess), String> {
        let editability = self.view_editability(table, &CancellationToken::new());
        Ok(view_plan(self.table_columns(table)?, editability))
    }

    fn view_editability(
        &self,
        table: &TableInfo,
        cancellation: &CancellationToken,
    ) -> Result<Option<bookie_core::ViewEditability>, String> {
        if self.writable.is_none() {
            return Ok(None);
        }
        let control = OperationControl::new(
            cancellation.clone(),
            Some(tokio::time::Instant::now() + Duration::from_secs(10)),
        );
        let fetch_capabilities = self.cached_write_capabilities(table).is_none();
        let (editability, capabilities) = self.runtime.block_on(async {
            let editability = self
                .sessions
                .read_view_editability(self.session_id, table, &control)
                .await;
            let capabilities = if fetch_capabilities {
                Some(
                    self.sessions
                        .read_table_write_capabilities(self.session_id, table, &control)
                        .await,
                )
            } else {
                None
            };
            (editability, capabilities)
        });
        if let Some(Ok(capabilities)) = capabilities
            && let Ok(mut cache) = self.column_cache.lock()
        {
            cache
                .write_capabilities
                .insert((table.schema.clone(), table.name.clone()), capabilities);
        }
        editability.map_err(|failure| driver_failure_message(&failure))
    }

    fn cached_write_capabilities(&self, table: &TableInfo) -> Option<ObjectWriteCapabilities> {
        let key = (table.schema.clone(), table.name.clone());
        self.column_cache
            .lock()
            .ok()
            .and_then(|cache| cache.write_capabilities.get(&key).cloned())
    }

    pub fn table_write_capabilities_controlled(
        &self,
        table: &TableInfo,
        cancellation: &CancellationToken,
    ) -> Result<ObjectWriteCapabilities, String> {
        if self.writable.is_none() {
            return Ok(ObjectWriteCapabilities::unknown());
        }
        if let Some(cached) = self.cached_write_capabilities(table) {
            return Ok(cached);
        }
        let editability = self.view_editability(table, cancellation);
        self.cached_write_capabilities(table).ok_or_else(|| {
            editability
                .err()
                .unwrap_or_else(|| "The table's write permissions could not be read".to_string())
        })
    }

    pub fn enum_labels(&self, type_name: &bookie_core::QualifiedTypeName) -> Result<Vec<String>, String> {
        let control = OperationControl::with_timeout(Duration::from_secs(10));
        self.runtime
            .block_on(self.sessions.read_enum_labels(self.session_id, type_name, &control))
            .map_err(|failure| driver_failure_message(&failure))
    }

    pub fn completion_columns(&self, table: &TableInfo) -> Result<Vec<ColumnInfo>, String> {
        if let Some(columns) = self.cached_columns(table) {
            return Ok(columns);
        }
        self.read_columns(table, true, Duration::from_secs(1), &CancellationToken::new())
    }

    pub fn tables(&self) -> Arc<Vec<TableInfo>> {
        self.tables
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn begin_inventory_refresh(&self) -> u64 {
        self.inventory_epoch.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn is_current_inventory_refresh(&self, epoch: u64) -> bool {
        self.inventory_epoch.load(Ordering::Relaxed) == epoch
    }

    pub fn catalog_truncated(&self) -> bool {
        self.catalog_truncated.load(Ordering::Relaxed)
    }

    pub fn read_table_inventory(
        &self,
        hidden_schemas: &[String],
    ) -> Result<bookie_core::CatalogListing<TableInfo>, String> {
        let control = OperationControl::with_timeout(Duration::from_secs(10));
        self.sessions
            .read_table_inventory_blocking(self.session_id, hidden_schemas, &control)
    }

    pub fn publish_table_inventory(&self, tables: Vec<TableInfo>, truncated: bool) {
        self.catalog_truncated.store(truncated, Ordering::Relaxed);
        let mut current = self.tables.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if **current != tables {
            *current = Arc::new(tables);
        }
    }

    pub fn cached_columns(&self, table: &TableInfo) -> Option<Vec<ColumnInfo>> {
        let cache = self.column_cache.lock().ok()?;
        cache.get(&(table.schema.clone(), table.name.clone())).cloned()
    }

    pub fn matching_cached_column(&self, table: &TableInfo, needle: &str) -> Option<String> {
        let cache = self.column_cache.lock().ok()?;
        cache
            .get(&(table.schema.clone(), table.name.clone()))?
            .iter()
            .find(|column| column.name.to_lowercase().contains(needle))
            .map(|column| column.name.clone())
    }

    pub fn forget_columns(&self) {
        self.metadata_epoch.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut cache) = self.column_cache.lock() {
            cache.forget();
        }
    }

    pub fn diagram_columns(&self, table: &TableInfo) -> Result<Vec<ColumnInfo>, String> {
        self.table_columns(table)
    }

    fn read_columns(
        &self,
        table: &TableInfo,
        drop_if_superseded: bool,
        timeout: Duration,
        cancellation: &CancellationToken,
    ) -> Result<Vec<ColumnInfo>, String> {
        if cancellation.is_cancelled() {
            return Err("Canceled the operation".into());
        }
        #[cfg(test)]
        if let Ok(mut cache) = self.column_cache.lock() {
            cache.reads += 1;
        }
        let control = OperationControl::new(cancellation.clone(), Some(tokio::time::Instant::now() + timeout));
        let key = (table.schema.clone(), table.name.clone());
        let request = self.column_cache.lock().ok().map(|mut cache| cache.begin(key.clone()));
        let epoch = Epoch(self.metadata_epoch.load(Ordering::Relaxed));
        let command = Command::ReadColumns {
            epoch,
            session_id: self.session_id,
            table: table.clone(),
        };
        let context = DispatchContext::Sessions(&self.sessions);
        let event = if drop_if_superseded {
            self.runtime
                .block_on(dispatch_read(context, command, &control, epoch, &self.metadata_epoch))
        } else {
            self.runtime.block_on(dispatch_once(context, command, &control))
        };
        let result = match event {
            Ok(Event::ColumnsRead { outcome, .. }) => outcome.map_err(|failure| driver_failure_message(&failure)),
            Ok(_) => Err("The command bridge returned an unexpected event".into()),
            Err(error) => Err(error),
        };
        if let (Some(request), Ok(mut cache)) = (request, self.column_cache.lock()) {
            cache.finish(key, &request, result.as_deref().ok());
        }
        result
    }

    #[cfg(test)]
    pub fn column_read_count(&self) -> usize {
        self.column_cache.lock().map_or(0, |cache| cache.reads)
    }

    pub fn table_structure(
        &self,
        table: &TableInfo,
    ) -> Result<bookie_app_services::read_session::TableStructure, String> {
        self.table_structure_controlled(table, &CancellationToken::new())
    }

    pub fn table_structure_controlled(
        &self,
        table: &TableInfo,
        cancellation: &CancellationToken,
    ) -> Result<bookie_app_services::read_session::TableStructure, String> {
        let capabilities = drivers_registry::default_registry()
            .get(&self.driver_id)
            .map(|driver| driver.capabilities())
            .unwrap_or_default();
        let epoch = Epoch(self.epoch.load(Ordering::Relaxed));
        let control = OperationControl::new(
            cancellation.clone(),
            Some(tokio::time::Instant::now() + Duration::from_secs(10)),
        );
        let event = self.runtime.block_on(dispatch_once(
            DispatchContext::Sessions(&self.sessions),
            Command::ReadStructure {
                epoch,
                session_id: self.session_id,
                table: table.clone(),
                capabilities,
            },
            &control,
        ))?;
        let Event::StructureRead { outcome, .. } = event else {
            return Err("The command bridge returned an unexpected event".into());
        };
        outcome.map_err(|failure| driver_failure_message(&failure))
    }

    pub fn catalog_kinds(&self) -> &'static [bookie_core::CatalogObjectKind] {
        drivers_registry::default_registry()
            .get(&self.driver_id)
            .map_or(&[][..], |driver| driver.capabilities().catalog_object_kinds)
    }

    pub fn view_definition(&self, table: &TableInfo) -> Result<Option<String>, String> {
        let control = OperationControl::with_timeout(PAGE_TIMEOUT);
        self.run_session_work(self.sessions.read_view_definition(self.session_id, table, &control))
            .map_err(|error| error.to_string())
    }

    pub fn object_definition(
        &self,
        object: &bookie_core::CatalogObject,
        cancellation: &CancellationToken,
    ) -> Result<String, String> {
        let Some((schema, table, name)) = bookie_app_services::catalog::trigger_target(object) else {
            return self.routine_definition(object, cancellation);
        };
        let control = OperationControl::new(cancellation.clone(), Some(tokio::time::Instant::now() + PAGE_TIMEOUT));
        let definition = self
            .run_session_work(self.sessions.read_trigger_definition(
                self.session_id,
                (schema.as_deref(), &table, &name),
                &control,
            ))
            .map_err(|error| match error {
                bookie_core::DriverError::Unsupported(_) => {
                    "This database does not provide trigger definitions".to_owned()
                }
                other => other.to_string(),
            })?;
        definition.ok_or_else(|| "The trigger no longer exists or is not visible".to_owned())
    }

    pub fn routine_definition(
        &self,
        object: &bookie_core::CatalogObject,
        cancellation: &CancellationToken,
    ) -> Result<String, String> {
        let routine = bookie_app_services::catalog::routine_ref(object)
            .ok_or("Definitions are available for schema-qualified functions and procedures")?;
        let control = OperationControl::new(cancellation.clone(), Some(tokio::time::Instant::now() + PAGE_TIMEOUT));
        let lookup = self
            .run_session_work(
                self.sessions
                    .read_routine_definition(self.session_id, &routine, &control),
            )
            .map_err(|error| match error {
                bookie_core::DriverError::Unsupported(_) => {
                    "This database does not provide routine definitions".to_owned()
                }
                other => other.to_string(),
            })?;
        bookie_app_services::catalog::routine_definition_text(lookup)
    }

    pub fn catalog_objects(
        &self,
        kind: bookie_core::CatalogObjectKind,
    ) -> Result<Vec<bookie_core::CatalogObject>, String> {
        let epoch = Epoch(self.epoch.load(Ordering::Relaxed));
        let control = OperationControl::with_timeout(Duration::from_secs(10));
        let event = self.runtime.block_on(dispatch_once(
            DispatchContext::Sessions(&self.sessions),
            Command::ReadCatalog {
                epoch,
                session_id: self.session_id,
                kind,
            },
            &control,
        ))?;
        let Event::CatalogRead { outcome, .. } = event else {
            return Err("The command bridge returned an unexpected event".into());
        };
        outcome.map_err(|failure| driver_failure_message(&failure))
    }

    pub fn follow_pubsub(
        &self,
        channel: &str,
        cancellation: &CancellationToken,
        on_message: Box<dyn FnMut(bookie_app_services::read_session_store::SubscriptionMessage) + Send>,
    ) -> Result<u64, String> {
        let control = OperationControl::new(cancellation.clone(), None);
        self.runtime
            .block_on(self.sessions.follow_subscription(
                self.session_id,
                vec![channel.to_string()],
                &control,
                on_message,
            ))
            .map_err(|failure| driver_failure_message(&failure))
    }

    pub fn sample_pubsub(
        &self,
        patterns: &[String],
        max_messages: usize,
        window: Duration,
        cancellation: &CancellationToken,
    ) -> Result<SubscriptionSample, String> {
        let epoch = Epoch(0);
        let current_epoch = AtomicU64::new(epoch.0);
        let deadline = tokio::time::Instant::now() + window + Duration::from_secs(15);
        let control = OperationControl::new(cancellation.clone(), Some(deadline));
        let event = self.runtime.block_on(dispatch_read(
            DispatchContext::Sessions(&self.sessions),
            Command::SampleSubscription {
                epoch,
                session_id: self.session_id,
                request: SubscriptionRequest {
                    patterns: patterns.to_vec(),
                    max_messages,
                    window,
                },
            },
            &control,
            epoch,
            &current_epoch,
        ))?;
        let Event::SubscriptionSampled { outcome, .. } = event else {
            return Err("The command bridge returned an unexpected event".into());
        };
        outcome.map_err(|failure| driver_failure_message(&failure))
    }

    pub fn load_table(self: &Arc<Self>, table: &TableInfo, max_rows: u64) -> Result<LiveTable, String> {
        self.load_table_controlled(table, max_rows, &CancellationToken::new())
    }

    pub fn load_table_controlled(
        self: &Arc<Self>,
        table: &TableInfo,
        max_rows: u64,
        cancellation: &CancellationToken,
    ) -> Result<LiveTable, String> {
        self.load_table_sorted_controlled(table, max_rows, None, cancellation)
    }

    pub fn load_table_sorted_controlled(
        self: &Arc<Self>,
        table: &TableInfo,
        max_rows: u64,
        sort: Option<&bookie_app_services::sort_keys::SortKeys>,
        cancellation: &CancellationToken,
    ) -> Result<LiveTable, String> {
        if max_rows == 0 || max_rows > ROW_CAP {
            return Err(format!("Row limit must be between 1 and {ROW_CAP}"));
        }
        if cancellation.is_cancelled() {
            return Err("Canceled the operation".into());
        }
        let sort = sort.filter(|sort| !sort.is_empty());
        let table = find_table(&self.tables(), table)?.clone();
        let editability = self.view_editability(&table, cancellation);
        let write_capabilities = if self.writable.is_none() {
            ObjectWriteCapabilities::unknown()
        } else {
            self.cached_write_capabilities(&table)
                .unwrap_or_else(ObjectWriteCapabilities::unknown)
        };
        let (table_columns, view_access) = match self.read_columns(&table, false, Duration::from_secs(10), cancellation)
        {
            Ok(columns) => view_plan(columns, editability),
            Err(_) => (Vec::new(), view_plan(Vec::new(), editability).1),
        };
        let key: Vec<String> = table_columns
            .iter()
            .filter(|column| column.primary_key)
            .map(|column| column.name.clone())
            .collect();
        if cancellation.is_cancelled() {
            return Err("Canceled the operation".into());
        }
        if sort.is_some() && !supports_server_table_sort(&self.driver_id) {
            return Err("Server-side table sorting is not available for this connection".into());
        }
        let planned = !self.supports_snapshot_cursor && PLANNED_PAGE_DRIVERS.contains(&self.driver_id.as_str());
        let page_sort = if planned {
            sort_order(&table_columns, sort)?
        } else {
            Vec::new()
        };
        let planned_columns = if planned && !(key.is_empty() && page_sort.is_empty()) {
            table_columns.as_slice()
        } else {
            &[]
        };
        let epoch = Epoch(0);
        let current_epoch = AtomicU64::new(epoch.0);
        let started = std::time::Instant::now();
        let reader = PageReader {
            sessions: &self.sessions,
            session_id: self.session_id,
            epoch,
            current_epoch: &current_epoch,
            driver_id: &self.driver_id,
            planned_columns,
            page_sort: &page_sort,
        };
        let result = self
            .runtime
            .block_on(read_pages(reader, &table, max_rows, sort, cancellation))?;
        let column_nullability = table_column_nullability(&result.columns, &table_columns);
        let mut columns: Vec<_> = result.columns.iter().map(column_meta).collect();
        for column in &mut columns {
            apply_table_grid_schema_type(column, &table_columns);
            column.primary_key = key.contains(&column.name);
        }
        Ok(LiveTable {
            session: self.clone(),
            columns,
            column_nullability,
            estimated_retained_bytes: result.estimated_row_bytes(),
            result,
            snapshot_consistent: self.supports_snapshot_cursor,
            messages: Default::default(),
            executed_sql: None,
            load_elapsed: started.elapsed(),
            table: Some(table.clone()),
            view_access,
            write_capabilities: Some(write_capabilities),
        })
    }

    pub fn load_table_where_controlled(
        self: &Arc<Self>,
        table: &TableInfo,
        max_rows: u64,
        sort: Option<&bookie_app_services::sort_keys::SortKeys>,
        where_sql: &str,
        cancellation: &CancellationToken,
    ) -> Result<LiveTable, String> {
        if where_sql.trim().is_empty() {
            return self.load_table_sorted_controlled(table, max_rows, sort, cancellation);
        }
        if matches!(self.driver_id.as_str(), "mongodb" | "redis") {
            return Err("WHERE filters need a SQL database".into());
        }
        if sort.is_some_and(|sort| !sort.is_empty()) && !supports_server_table_sort(&self.driver_id) {
            return Err("Server-side table sorting is not available for this connection".into());
        }
        let tables = self.tables();
        let table = find_table(&tables, table)?;
        let (columns, view_access) = self.edit_columns(&table)?;
        let order = sort_order(&columns, sort)?;
        let filter = where_filter(where_sql);
        let page = browse_target(&self.driver_id, &table, &columns, &filter)
            .page_ordered(0, max_rows.saturating_add(1), &order, None)
            .map_err(|error| error.to_string())?;
        let bookie_app_services::browse_query::PageQuery::Sql(query) = page else {
            return Err("The WHERE filter could not be sent to the database".into());
        };
        let mut loaded = self.run_query_bound(&query.sql, &query.params, max_rows, cancellation)?;
        for column in &mut loaded.columns {
            column.primary_key = columns.iter().any(|info| info.primary_key && info.name == column.name);
        }
        loaded.executed_sql = None;
        loaded.table = Some(table);
        loaded.view_access = view_access;
        Ok(loaded)
    }

    pub fn export_all_tables(
        &self,
        directory: std::path::PathBuf,
        max_rows_per_table: Option<usize>,
        cancellation: &CancellationToken,
    ) -> Result<Vec<bookie_app_services::export_tables::TableResult>, String> {
        let job = bookie_app_services::export_tables::TablesExportJob {
            directory,
            max_rows_per_table,
            timeout_secs: 600,
        };
        self.runtime
            .block_on(self.sessions.export_tables_to_folder(
                self.session_id,
                self.tables().as_ref().clone(),
                job,
                cancellation,
            ))
            .map_err(|error| error.to_string())
    }

    pub fn run_backup(
        &self,
        job: bookie_app_services::database_backup::BackupJob,
        cancellation: &CancellationToken,
    ) -> Result<(), String> {
        run_backup_on(&self.runtime, &self.sessions, self.session_id, job, cancellation)
    }

    pub fn diagram_layout_path(&self, scope: Option<&str>) -> Option<std::path::PathBuf> {
        let identity = self.cache_identity();
        let config = self
            .stamp
            .as_deref()
            .and_then(|stamp| serde_json::from_str::<serde_json::Value>(stamp).ok());
        let target = config.as_ref().map(|config| {
            [
                "driver_id",
                "host",
                "port",
                "database",
                "socket_dir",
                "socket_path",
                "ssh",
                "attached_databases",
            ]
            .map(|field| config.get(field))
        });
        let key = serde_json::to_vec(&(identity, target, scope)).ok()?;
        let id = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, &key);
        bookie_app_services::config_io::xdg_config_path(&format!("diagram-layouts/{id}.json"))
    }

    pub fn schema_diagram(&self, scope: Option<&str>, cancellation: &CancellationToken) -> Result<SchemaRead, String> {
        let control = bookie_app_services::operation_control::bounded_with(30, cancellation.clone());
        self.runtime
            .block_on(self.sessions.read_schema_diagram(self.session_id, scope, &control))
            .map_err(|error| driver_failure_message(&bookie_app_services::driver_error_presentation::classify(&error)))
    }

    pub fn compare_table_data(
        &self,
        source: &TableInfo,
        target: &TableInfo,
        cancellation: &CancellationToken,
    ) -> Result<bookie_app_services::data_compare::DataCompare, bookie_app_services::data_compare::DataCompareError>
    {
        let control = bookie_app_services::operation_control::bounded_with(30, cancellation.clone());
        self.runtime.block_on(
            self.sessions
                .compare_table_data(self.session_id, source, target, &control),
        )
    }

    pub fn search_values(
        &self,
        term: &str,
        options: SearchOptions,
        cancellation: &CancellationToken,
    ) -> Result<SearchReport, String> {
        let tables = self
            .tables()
            .iter()
            .map(|table| TableTarget {
                schema: table.schema.clone(),
                name: table.name.clone(),
            })
            .collect();
        let request = SearchRequest {
            driver_id: &self.driver_id,
            tables,
            term,
            options,
            limits: SearchLimits::default(),
        };
        self.runtime
            .block_on(run_search(&BridgeSource(self), request, cancellation, |_| {}))
            .map_err(|error| format!("{error:?}"))
    }

    pub fn server_info(&self) -> ServerInfo {
        let control = OperationControl::with_timeout(Duration::from_secs(5));
        let (version, round_trip) = match self
            .runtime
            .block_on(self.sessions.server_version(self.session_id, &control))
        {
            Ok((version, round_trip)) => (version, Some(round_trip)),
            Err(_) => (None, None),
        };
        let details = self.saved.as_ref().and_then(|(id, _)| {
            self.runtime
                .block_on(bookie_app_services::connection_details::load_connection_details(*id))
                .ok()
                .flatten()
        });
        ServerInfo {
            version,
            round_trip,
            details,
        }
    }

    pub fn table_sizes(&self) -> bookie_app_services::table_sizes::SizeIndex {
        let control = OperationControl::with_timeout(Duration::from_secs(10));
        self.runtime
            .block_on(self.sessions.table_sizes(self.session_id, &control))
            .unwrap_or_default()
    }

    fn next_epoch(&self) -> Epoch {
        Epoch(self.epoch.fetch_add(1, Ordering::Relaxed) + 1)
    }
}

impl Drop for LiveSession {
    fn drop(&mut self) {
        let _inside = self.runtime.enter();
        self.sessions.close(self.session_id);
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerInfo {
    pub version: Option<String>,
    pub round_trip: Option<Duration>,
    pub details: Option<bookie_app_services::connection_details::ConnectionDetails>,
}

fn view_plan(
    columns: Vec<ColumnInfo>,
    editability: Result<Option<bookie_core::ViewEditability>, String>,
) -> (Vec<ColumnInfo>, ViewAccess) {
    use bookie_app_services::view_edit::{ViewEditRestriction, apply_view_editability};
    let editability = match editability {
        Ok(Some(editability)) => editability,
        Ok(None) => return (columns, ViewAccess::Editable),
        Err(_) => {
            return (
                columns,
                ViewAccess::ReadOnly("its editability could not be read".into()),
            );
        }
    };
    let plan = apply_view_editability(columns, &editability);
    let access = match plan.restriction {
        None => ViewAccess::Editable,
        Some(restriction @ ViewEditRestriction::InsertUnavailable) => ViewAccess::NoInsert(restriction.insert_reason()),
        Some(ViewEditRestriction::NotUpdatable) => ViewAccess::ReadOnly("it is not automatically updatable".into()),
        Some(ViewEditRestriction::KeyNotExposed) => {
            ViewAccess::ReadOnly("it does not expose every primary-key column of its table".into())
        }
    };
    (plan.columns, access)
}

pub struct LiveTable {
    session: Arc<LiveSession>,
    columns: Vec<ColumnMeta>,
    column_nullability: Vec<Option<bool>>,
    result: QueryResult,
    estimated_retained_bytes: usize,
    snapshot_consistent: bool,
    pub messages: bookie_core::ServerMessages,
    executed_sql: Option<String>,
    load_elapsed: Duration,
    table: Option<TableInfo>,
    view_access: ViewAccess,
    write_capabilities: Option<ObjectWriteCapabilities>,
}

impl LiveTable {
    pub fn executed_sql(&self) -> Option<&str> {
        self.executed_sql.as_deref()
    }

    pub fn session(&self) -> &Arc<LiveSession> {
        &self.session
    }

    pub fn table_info(&self) -> Option<&TableInfo> {
        self.table.as_ref()
    }

    pub fn load(origin: &Origin, table: &TableInfo, max_rows: u64) -> Result<Self, String> {
        LiveSession::open(origin)?.load_table(table, max_rows)
    }
}

fn file_identity(path: &std::path::Path) -> (uuid::Uuid, String) {
    let text = path.display().to_string();
    (
        uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_URL, format!("file://{text}").as_bytes()),
        text,
    )
}

type OpenedParts = (
    ReadSessionStore,
    OpenedSession,
    Option<(uuid::Uuid, String)>,
    bool,
    Option<String>,
);

async fn open_session(
    origin: &Origin,
    cancellation: CancellationToken,
    prompter: Option<Arc<dyn bookie_app_services::ssh_prompt::Prompter>>,
) -> Result<OpenedParts, String> {
    let registry = Arc::new(drivers_registry::default_registry());
    let database = live_database_service(prompter);
    let sessions = ReadSessionStore::new(registry, Arc::new(database))
        .with_subscription_sampler(Arc::new(RegistrySubscriptionSampler));
    let epoch = Epoch(1);
    let current_epoch = AtomicU64::new(epoch.0);
    let control = OperationControl::new(
        cancellation,
        Some(tokio::time::Instant::now() + Duration::from_secs(30)),
    );
    let (command, identity, writable, stamp) = match origin {
        Origin::Saved(connection) => {
            bookie_core::check_pre_dispatch(&control).map_err(|error| error.to_string())?;
            let saved = list_saved_connections().await?;
            let found = saved
                .iter()
                .find(|saved| saved.id.to_string() == *connection)
                .or_else(|| saved.iter().find(|saved| saved.name == *connection))
                .ok_or_else(|| format!("no saved connection named or numbered {connection}"))?;
            let command = Command::OpenSavedConnection {
                epoch,
                connection_id: found.id,
            };
            let stamp = ReadSessionStore::saved_connection_stamp(found.id).await.ok();
            (command, (found.id, found.name.clone()), !found.read_only, stamp)
        }
        Origin::File(path) => {
            let command = Command::OpenConnectionFile {
                epoch,
                path: path.clone(),
            };
            (command, file_identity(path), false, None)
        }
    };
    let event = dispatch_read(
        DispatchContext::Sessions(&sessions),
        command,
        &control,
        epoch,
        &current_epoch,
    )
    .await?;
    let Event::SessionOpened { outcome, .. } = event else {
        return Err("The command bridge returned an unexpected event".into());
    };
    Ok((sessions, outcome?, Some(identity), writable, stamp))
}

pub struct SaveFailure {
    pub message: String,
    pub outcome_unknown: bool,
}

#[derive(Debug)]
pub enum TransactionStatementError {
    BeforeDispatch(String),
    Session(String),
}

impl TransactionStatementError {
    pub fn message(self) -> String {
        match self {
            Self::BeforeDispatch(message) | Self::Session(message) => message,
        }
    }
}
fn save_outcome_is_unknown(
    failure: &bookie_app_services::driver_error_presentation::DriverFailurePresentation,
) -> bool {
    use bookie_app_services::driver_error_presentation::DriverFailurePresentation as Failure;
    match failure {
        Failure::OperationOutcomeUnknown(_) => true,
        Failure::Save(bookie_app_services::driver_error_presentation::SaveFailure::PartiallyApplied {
            source, ..
        }) => save_outcome_is_unknown(source),
        _ => false,
    }
}

pub struct WriteSession {
    runtime: Arc<tokio::runtime::Runtime>,
    sessions: Arc<ReadSessionStore>,
    session_id: SessionId,
    profile: Option<(uuid::Uuid, String)>,
}

fn refuse_edited_connection(opened_with: Option<&str>, now: &str) -> Result<(), String> {
    match opened_with {
        Some(expected) if expected != now => {
            Err("The connection was edited after this table was opened; reopen the table before saving".into())
        }
        _ => Ok(()),
    }
}

impl WriteSession {
    pub fn open_saved(
        connection_id: uuid::Uuid,
        approvals: tokio::sync::mpsc::UnboundedSender<bookie_app_services::approval_prompt::PendingApproval>,
        opened_with: Option<&str>,
        prompter: Option<Arc<dyn bookie_app_services::ssh_prompt::Prompter>>,
    ) -> Result<WriteSession, String> {
        Self::open_saved_controlled(
            connection_id,
            approvals,
            opened_with,
            prompter,
            &CancellationToken::new(),
        )
    }

    pub fn open_saved_controlled(
        connection_id: uuid::Uuid,
        approvals: tokio::sync::mpsc::UnboundedSender<bookie_app_services::approval_prompt::PendingApproval>,
        opened_with: Option<&str>,
        prompter: Option<Arc<dyn bookie_app_services::ssh_prompt::Prompter>>,
        cancellation: &CancellationToken,
    ) -> Result<WriteSession, String> {
        if cancellation.is_cancelled() {
            return Err("Canceled the operation".into());
        }
        let database = live_database_service(prompter);
        let sessions = ReadSessionStore::new(Arc::new(drivers_registry::default_registry()), Arc::new(database));
        Self::open_saved_with_sessions(connection_id, approvals, opened_with, sessions, cancellation)
    }

    #[cfg(test)]
    #[doc(hidden)]
    pub fn open_saved_for_tests(
        connection_id: uuid::Uuid,
        approvals: tokio::sync::mpsc::UnboundedSender<bookie_app_services::approval_prompt::PendingApproval>,
        opened_with: Option<&str>,
        sessions: ReadSessionStore,
    ) -> Result<WriteSession, String> {
        Self::open_saved_with_sessions(
            connection_id,
            approvals,
            opened_with,
            sessions,
            &CancellationToken::new(),
        )
    }

    #[doc(hidden)]
    pub fn from_scripted_store_for_tests(
        runtime: tokio::runtime::Runtime,
        sessions: ReadSessionStore,
        session_id: SessionId,
    ) -> WriteSession {
        WriteSession {
            runtime: Arc::new(runtime),
            sessions: Arc::new(sessions),
            session_id,
            profile: None,
        }
    }

    fn open_saved_with_sessions(
        connection_id: uuid::Uuid,
        approvals: tokio::sync::mpsc::UnboundedSender<bookie_app_services::approval_prompt::PendingApproval>,
        opened_with: Option<&str>,
        sessions: ReadSessionStore,
        cancellation: &CancellationToken,
    ) -> Result<WriteSession, String> {
        let runtime = bookie_app_services::service_runtime::runtime()?;
        sessions
            .database_service()
            .set_approval_sink(bookie_app_services::approval_prompt::reviewable_prompt_sink(approvals));
        let control = OperationControl::new(
            cancellation.clone(),
            Some(tokio::time::Instant::now() + Duration::from_secs(30)),
        );
        let stamp = runtime
            .block_on(ReadSessionStore::saved_connection_stamp(connection_id))
            .map_err(|error| error.to_string())?;
        refuse_edited_connection(opened_with, &stamp)?;
        let opened = runtime
            .block_on(sessions.open_saved_writable(connection_id, &control))
            .map_err(|error| error.to_string())?;
        Ok(WriteSession {
            runtime,
            sessions: Arc::new(sessions),
            session_id: opened.session_id,
            profile: Some((connection_id, stamp)),
        })
    }

    pub fn begin_transaction(&self) -> Result<bookie_app_services::interactive_session::SharedSession, String> {
        self.begin_transaction_controlled(&CancellationToken::new())
    }

    pub fn begin_transaction_controlled(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<bookie_app_services::interactive_session::SharedSession, String> {
        let shared = self
            .runtime
            .block_on(async {
                tokio::select! {
                    biased;
                    _ = cancellation.cancelled() => Err(bookie_app_services::driver_error_presentation::DriverFailurePresentation::Cancelled),
                    session = self.sessions.open_interactive(self.session_id) => session,
                }
            })
            .map_err(|failure| driver_failure_message(&failure))?;
        if let Err(error) = self.run_in_transaction(&shared, "BEGIN", cancellation) {
            let _ = self
                .runtime
                .block_on(bookie_app_services::interactive_session::close_for_teardown(shared));
            return Err(error.message());
        }
        Ok(shared)
    }

    pub fn run_in_transaction(
        &self,
        shared: &bookie_app_services::interactive_session::SharedSession,
        sql: &str,
        cancellation: &CancellationToken,
    ) -> Result<QueryResult, TransactionStatementError> {
        use bookie_core::Session as _;
        let control = OperationControl::new(cancellation.clone(), Some(tokio::time::Instant::now() + PAGE_TIMEOUT));
        self.run_on_runtime(async {
            let mut guard = bookie_app_services::interactive_session::lock_session(shared, &control)
                .await
                .map_err(|error| TransactionStatementError::BeforeDispatch(error.to_string()))?;
            let session = guard
                .as_mut()
                .ok_or_else(|| TransactionStatementError::Session("The transaction session is closed".into()))?;
            session
                .query_params_controlled(sql, &[], &control)
                .await
                .map_err(|error| TransactionStatementError::Session(error.to_string()))
        })
    }

    pub fn cancel_server_process(
        &self,
        process_id: i64,
        cancellation: &CancellationToken,
    ) -> Result<bookie_core::QueryResult, String> {
        let control = OperationControl::new(cancellation.clone(), Some(tokio::time::Instant::now() + PAGE_TIMEOUT));
        self.run_on_runtime(
            self.sessions
                .cancel_server_process(self.session_id, process_id, &control),
        )
        .map_err(|failure| driver_failure_message(&failure))
    }

    fn run_on_runtime<T>(&self, future: impl Future<Output = T>) -> T {
        self.runtime.block_on(future)
    }

    pub fn commit_transaction(
        &self,
        shared: &bookie_app_services::interactive_session::SharedSession,
    ) -> Result<
        (bookie_core::SessionCommitOutcome, Option<String>),
        bookie_app_services::interactive_session::CommitSessionError,
    > {
        self.runtime.block_on(async {
            let outcome = bookie_app_services::interactive_session::commit_session_detailed(shared).await?;
            let close_error = bookie_app_services::interactive_session::close_for_teardown(shared.clone())
                .await
                .err()
                .map(|error| error.to_string());
            Ok((outcome, close_error))
        })
    }

    pub fn transaction_is_open(&self, shared: &bookie_app_services::interactive_session::SharedSession) -> bool {
        use bookie_core::Session as _;
        self.runtime.block_on(async {
            shared
                .lock()
                .await
                .as_ref()
                .is_some_and(|session| session.is_usable() && session.transaction_open())
        })
    }

    pub fn close_transaction(
        &self,
        shared: &bookie_app_services::interactive_session::SharedSession,
    ) -> Option<String> {
        self.runtime
            .block_on(bookie_app_services::interactive_session::close_for_teardown(
                shared.clone(),
            ))
            .err()
            .map(|error| error.to_string())
    }

    pub fn rollback_transaction(
        &self,
        shared: &bookie_app_services::interactive_session::SharedSession,
    ) -> Result<(), String> {
        self.runtime
            .block_on(bookie_app_services::interactive_session::rollback_and_close(shared))
            .map_err(|error| error.to_string())
    }

    pub fn matches_opened_profile(&self, stamp: Option<&str>) -> bool {
        self.profile.as_ref().map(|(_, stamp)| stamp.as_str()) == stamp
    }

    pub fn is_current(&self) -> Result<bool, String> {
        let Some((connection_id, stamp)) = &self.profile else {
            return Ok(true);
        };
        let now = self
            .runtime
            .block_on(ReadSessionStore::saved_connection_stamp(*connection_id))
            .map_err(|error| error.to_string())?;
        Ok(now == *stamp)
    }

    #[doc(hidden)]
    pub fn from_parts(
        runtime: tokio::runtime::Runtime,
        sessions: ReadSessionStore,
        session_id: SessionId,
    ) -> WriteSession {
        WriteSession {
            runtime: Arc::new(runtime),
            sessions: Arc::new(sessions),
            session_id,
            profile: None,
        }
    }

    pub fn run_backup(
        &self,
        job: bookie_app_services::database_backup::BackupJob,
        cancellation: &CancellationToken,
    ) -> Result<(), String> {
        run_backup_on(&self.runtime, &self.sessions, self.session_id, job, cancellation)
    }

    pub fn verify_saved_cells(
        &self,
        table: &TableInfo,
        checks: &[crate::save_check::CellCheck],
    ) -> crate::save_check::SaveCheck {
        self.sessions
            .verify_saved_cells_in_background(self.session_id, table, checks, PAGE_TIMEOUT)
    }

    pub fn apply(
        &self,
        table: &TableInfo,
        intent: &bookie_app_services::write_capabilities::TableWriteIntent,
        statements: &[(String, Vec<bookie_core::Value>)],
        expect_one: &[usize],
        cancellation: &CancellationToken,
    ) -> Result<bookie_core::TransactionExecResult, SaveFailure> {
        let control = OperationControl::new(
            cancellation.clone(),
            Some(tokio::time::Instant::now() + Duration::from_secs(60)),
        );
        self.runtime
            .block_on(self.sessions.apply_table_changes_with_messages(
                self.session_id,
                table,
                intent,
                statements,
                expect_one,
                &control,
            ))
            .map_err(|failure| SaveFailure {
                message: driver_failure_message(&failure),
                outcome_unknown: save_outcome_is_unknown(&failure),
            })
    }

    pub async fn import_documents(
        &self,
        database: String,
        collection: String,
        rows: Vec<Vec<(String, Option<String>)>>,
        cancellation: CancellationToken,
    ) -> Result<u64, SaveFailure> {
        let sessions = Arc::clone(&self.sessions);
        let session_id = self.session_id;
        let control = OperationControl::new(cancellation, Some(tokio::time::Instant::now() + PAGE_TIMEOUT));
        self.runtime
            .spawn(async move {
                let documents = rows
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|(name, value)| bookie_core::import::DocumentField {
                                name,
                                value: value.as_deref(),
                            })
                            .collect()
                    })
                    .collect::<Vec<Vec<_>>>();
                sessions
                    .import_documents(session_id, &database, &collection, &documents, &control)
                    .await
            })
            .await
            .map_err(|_| SaveFailure {
                message: "The import task ended unexpectedly; its write outcome is unknown".into(),
                outcome_unknown: true,
            })?
            .map_err(|failure| SaveFailure {
                message: driver_failure_message(&failure),
                outcome_unknown: save_outcome_is_unknown(&failure),
            })
    }

    pub async fn import_key_values(
        &self,
        database: String,
        items: Vec<(Vec<u8>, Vec<u8>)>,
        cancellation: CancellationToken,
    ) -> Result<u64, SaveFailure> {
        let sessions = Arc::clone(&self.sessions);
        let session_id = self.session_id;
        let control = OperationControl::new(cancellation, Some(tokio::time::Instant::now() + PAGE_TIMEOUT));
        self.runtime
            .spawn(async move {
                let items = items
                    .iter()
                    .map(|(key, value)| bookie_core::import::KeyValueItem { key, value })
                    .collect::<Vec<_>>();
                sessions
                    .import_key_values(session_id, &database, &items, &control)
                    .await
            })
            .await
            .map_err(|_| SaveFailure {
                message: "The import task ended unexpectedly; its write outcome is unknown".into(),
                outcome_unknown: true,
            })?
            .map_err(|failure| SaveFailure {
                message: driver_failure_message(&failure),
                outcome_unknown: save_outcome_is_unknown(&failure),
            })
    }
}

struct RegistrySubscriptionSampler;

impl SubscriptionSampler for RegistrySubscriptionSampler {
    fn validate(&self, driver_id: &str, request: &SubscriptionRequest) -> Result<(), bookie_core::DriverError> {
        match driver_id {
            "redis" => {
                drivers_registry::validate_pubsub_request(&request.patterns, request.max_messages, request.window)
            }
            "postgres" => {
                drivers_registry::check_notification_request(&request.patterns, request.max_messages, request.window)
            }
            other => Err(bookie_core::DriverError::Unsupported(format!(
                "{other} has no live messages to listen to"
            ))),
        }
    }

    fn follow(
        &self,
        driver_id: &str,
        options: bookie_core::ConnectOptions,
        channels: Vec<String>,
        cancel: CancellationToken,
        mut on_message: Box<dyn FnMut(bookie_app_services::read_session_store::SubscriptionMessage) + Send>,
    ) -> Pin<Box<dyn Future<Output = Result<u64, bookie_core::DriverError>> + Send + '_>> {
        let driver_id = driver_id.to_string();
        Box::pin(async move {
            match driver_id.as_str() {
                "postgres" => {
                    drivers_registry::follow_notifications(options, &channels, &cancel, move |message| {
                        on_message(crate::pubsub_view::subscription_message(
                            message.channel,
                            None,
                            message.payload,
                            message.payload_bytes,
                        ));
                    })
                    .await
                }
                "redis" => {
                    drivers_registry::follow_pubsub(options, &channels, &cancel, move |message| {
                        on_message(crate::pubsub_view::subscription_message(
                            message.channel,
                            message.pattern,
                            message.payload,
                            message.payload_bytes,
                        ));
                    })
                    .await
                }
                other => Err(bookie_core::DriverError::Unsupported(format!(
                    "{other} has no live messages to follow"
                ))),
            }
        })
    }

    fn sample(
        &self,
        driver_id: &str,
        options: bookie_core::ConnectOptions,
        request: SubscriptionRequest,
    ) -> Pin<Box<dyn Future<Output = Result<SubscriptionSample, bookie_core::DriverError>> + Send + '_>> {
        let postgres = driver_id == "postgres";
        Box::pin(async move {
            if postgres {
                let sample = drivers_registry::sample_notifications(
                    options,
                    &request.patterns,
                    request.max_messages,
                    request.window,
                )
                .await?;
                return Ok(SubscriptionSample {
                    messages: sample
                        .messages
                        .into_iter()
                        .map(|message| {
                            crate::pubsub_view::subscription_message(
                                message.channel,
                                None,
                                message.payload,
                                message.payload_bytes,
                            )
                        })
                        .collect(),
                    reached_limit: sample.reached_limit,
                });
            }
            let sample =
                drivers_registry::sample_pubsub(options, &request.patterns, request.max_messages, request.window)
                    .await?;
            Ok(SubscriptionSample {
                messages: sample
                    .messages
                    .into_iter()
                    .map(|message| {
                        crate::pubsub_view::subscription_message(
                            message.channel,
                            message.pattern,
                            message.payload,
                            message.payload_bytes,
                        )
                    })
                    .collect(),
                reached_limit: sample.reached_limit,
            })
        })
    }
}

fn sort_order(
    columns: &[ColumnInfo],
    sort: Option<&bookie_app_services::sort_keys::SortKeys>,
) -> Result<Vec<(usize, bool)>, &'static str> {
    sort.map_or(&[][..], |sort| sort.keys())
        .iter()
        .map(|key| {
            columns
                .iter()
                .position(|column| column.name == key.column)
                .map(|index| (index, key.ascending))
                .ok_or("The requested sort column no longer exists")
        })
        .collect()
}

const PLANNED_PAGE_DRIVERS: [&str; 5] = ["mysql", "duckdb", "mssql", "clickhouse", "oracle"];

pub fn supports_server_table_sort(driver_id: &str) -> bool {
    driver_id == "postgres" || PLANNED_PAGE_DRIVERS.contains(&driver_id)
}

#[derive(Clone, Copy)]
struct PageReader<'a> {
    sessions: &'a ReadSessionStore,
    session_id: SessionId,
    epoch: Epoch,
    current_epoch: &'a AtomicU64,
    driver_id: &'a str,
    planned_columns: &'a [ColumnInfo],
    page_sort: &'a [(usize, bool)],
}

async fn read_pages(
    reader: PageReader<'_>,
    table: &TableInfo,
    max_rows: u64,
    sort: Option<&bookie_app_services::sort_keys::SortKeys>,
    cancellation: &CancellationToken,
) -> Result<QueryResult, String> {
    let open_control = OperationControl::new(cancellation.clone(), Some(tokio::time::Instant::now() + PAGE_TIMEOUT));
    let mut cursor = reader
        .sessions
        .open_table_cursor_sorted(
            reader.session_id,
            table,
            sort.filter(|_| reader.planned_columns.is_empty()),
            &open_control,
        )
        .await
        .map_err(|failure| driver_failure_message(&failure))?;
    let result = collect_pages(reader, table, max_rows, cancellation, &mut cursor).await;
    let close_result = if let Some(cursor) = cursor {
        cursor.close().await.map_err(|failure| driver_failure_message(&failure))
    } else {
        Ok(())
    };
    match result {
        Ok(pages) => {
            close_result?;
            Ok(pages)
        }
        Err(error) => {
            let _ = close_result;
            Err(error)
        }
    }
}

async fn collect_pages(
    reader: PageReader<'_>,
    table: &TableInfo,
    max_rows: u64,
    cancellation: &CancellationToken,
    cursor: &mut Option<bookie_app_services::read_session::PostgresTableCursor>,
) -> Result<QueryResult, String> {
    let mut infos: Option<Vec<ColumnInfo>> = None;
    let mut rows = QueryRows::new();
    let mut truncated = false;
    let mut budget = QueryResultBudget::default();
    while (rows.len() as u64) < max_rows {
        let limit = PAGE_ROWS.min(max_rows - rows.len() as u64);
        let (mut page, has_next_page) =
            next_result_page(reader, table, rows.len() as u64, limit, cancellation, cursor).await?;
        accept_page_schema(&mut infos, &page)?;
        cap_page_rows(&mut page, limit);
        if cancellation.is_cancelled() {
            return Err("Canceled the operation".into());
        }
        let incomplete = bound_page(&mut page, &mut budget);
        let count = page.rows.len() as u64;
        rows.append(&mut page.rows);
        if cancellation.is_cancelled() {
            return Err("Canceled the operation".into());
        }
        if incomplete {
            truncated = true;
            break;
        }
        if count == 0 || (cursor.is_some() && !has_next_page) || (cursor.is_none() && count < limit) {
            break;
        }
        truncated = (rows.len() as u64) >= max_rows;
    }
    Ok(QueryResult {
        columns: infos.unwrap_or_default(),
        rows,
        truncated,
    })
}

fn accept_page_schema(columns: &mut Option<Vec<ColumnInfo>>, page: &QueryResult) -> Result<(), String> {
    bookie_results::stream_page_validation::validate_page(0, 0, columns.as_deref(), page)
        .map_err(|_| "The database returned a result page with an inconsistent schema".to_owned())?;
    if columns.is_none() {
        *columns = Some(page.columns.clone());
    }
    Ok(())
}

async fn next_result_page(
    reader: PageReader<'_>,
    table: &TableInfo,
    offset: u64,
    limit: u64,
    cancellation: &CancellationToken,
    cursor: &mut Option<bookie_app_services::read_session::PostgresTableCursor>,
) -> Result<(QueryResult, bool), String> {
    let control = OperationControl::new(cancellation.clone(), Some(tokio::time::Instant::now() + PAGE_TIMEOUT));
    match cursor {
        Some(cursor) => {
            let page = cursor
                .next_page(&control)
                .await
                .map_err(|failure| driver_failure_message(&failure))?;
            Ok((page.result, page.has_next_page))
        }
        None if reader.planned_columns.is_empty() => {
            Ok((bridge_read_page(reader, table, offset, limit, &control).await?, false))
        }
        None => Ok((planned_page(reader, table, offset, limit, &control).await?, false)),
    }
}

async fn query_pages(
    sessions: &ReadSessionStore,
    session_id: SessionId,
    (sql, params): (&str, &[bookie_core::Value]),
    max_rows: u64,
    cancellation: &CancellationToken,
    epoch: Epoch,
    current_epoch: &AtomicU64,
) -> Result<(QueryResult, bookie_core::ServerMessages), QueryFailure> {
    let control = OperationControl::new(cancellation.clone(), Some(tokio::time::Instant::now() + PAGE_TIMEOUT));
    let limit = usize::try_from(max_rows).unwrap_or(usize::MAX);
    let mut batch = bridge_query_detailed(
        sessions,
        session_id,
        (sql, params, limit),
        &control,
        epoch,
        current_epoch,
    )
    .await?;
    let messages = std::mem::take(&mut batch.messages);
    Ok((bounded_result(batch.into_first(), max_rows, cancellation)?, messages))
}

async fn dictionary_pages(
    sessions: &ReadSessionStore,
    session_id: SessionId,
    capabilities: bookie_core::DriverCapabilities,
    cancellation: &CancellationToken,
    epoch: Epoch,
    current_epoch: &AtomicU64,
) -> Result<QueryResult, String> {
    let control = OperationControl::new(cancellation.clone(), Some(tokio::time::Instant::now() + PAGE_TIMEOUT));
    let event = dispatch_read(
        DispatchContext::Sessions(sessions),
        Command::ReadDataDictionary {
            epoch,
            session_id,
            capabilities,
        },
        &control,
        epoch,
        current_epoch,
    )
    .await?;
    let Event::DataDictionaryRead { outcome, .. } = event else {
        return Err("The command bridge returned an unexpected event".into());
    };
    let result = outcome.map_err(|failure| driver_failure_message(&failure))?;
    bounded_result(result, ROW_CAP, cancellation)
}

fn bounded_result(
    mut result: QueryResult,
    max_rows: u64,
    cancellation: &CancellationToken,
) -> Result<QueryResult, String> {
    if cancellation.is_cancelled() {
        return Err("Canceled the operation".into());
    }
    let cap = usize::try_from(max_rows).unwrap_or(usize::MAX);
    result.truncated = bound_query_result(&mut result, cap, &mut QueryResultBudget::default());
    if cancellation.is_cancelled() {
        return Err("Canceled the operation".into());
    }
    Ok(result)
}

async fn bridge_query(
    sessions: &ReadSessionStore,
    session_id: SessionId,
    (sql, params): (&str, &[bookie_core::Value]),
    control: &OperationControl,
    epoch: Epoch,
    current_epoch: &AtomicU64,
) -> Result<QueryResult, String> {
    bridge_query_detailed(
        sessions,
        session_id,
        (sql, params, ROW_CAP as usize),
        control,
        epoch,
        current_epoch,
    )
    .await
    .map(|batch| batch.into_first())
    .map_err(|error| error.message)
}

async fn bridge_query_detailed(
    sessions: &ReadSessionStore,
    session_id: SessionId,
    (sql, params, max_rows): (&str, &[bookie_core::Value], usize),
    control: &OperationControl,
    epoch: Epoch,
    current_epoch: &AtomicU64,
) -> Result<bookie_core::QueryResultBatch, QueryFailure> {
    let event = dispatch_read(
        DispatchContext::Sessions(sessions),
        Command::RunQuery {
            epoch,
            session_id,
            sql: sql.to_owned(),
            params: params.to_vec(),
            max_rows,
        },
        control,
        epoch,
        current_epoch,
    )
    .await?;
    let Event::QueryCompleted { outcome, .. } = event else {
        return Err("The command bridge returned an unexpected event".into());
    };
    outcome.map_err(Into::into)
}

async fn planned_page(
    reader: PageReader<'_>,
    table: &TableInfo,
    offset: u64,
    limit: u64,
    control: &OperationControl,
) -> Result<QueryResult, String> {
    let filter = bookie_core::FilterSet::default();
    let page = browse_target(reader.driver_id, table, reader.planned_columns, &filter)
        .page_ordered(offset, limit, reader.page_sort, None)
        .map_err(|error| error.to_string())?;
    let bookie_app_services::browse_query::PageQuery::Sql(query) = page else {
        return bridge_read_page(reader, table, offset, limit, control).await;
    };
    bridge_query(
        reader.sessions,
        reader.session_id,
        (&query.sql, &query.params),
        control,
        reader.epoch,
        reader.current_epoch,
    )
    .await
}

async fn bridge_read_page(
    reader: PageReader<'_>,
    table: &TableInfo,
    offset: u64,
    limit: u64,
    control: &OperationControl,
) -> Result<QueryResult, String> {
    let event = dispatch_read(
        DispatchContext::Sessions(reader.sessions),
        Command::ReadPage {
            epoch: reader.epoch,
            session_id: reader.session_id,
            table: table.clone(),
            offset,
            limit,
        },
        control,
        reader.epoch,
        reader.current_epoch,
    )
    .await?;
    let Event::PageRead { outcome, .. } = event else {
        return Err("The command bridge returned an unexpected event".into());
    };
    outcome.map_err(|failure| driver_failure_message(&failure))
}

async fn dispatch_read(
    context: DispatchContext<'_>,
    command: Command,
    control: &OperationControl,
    epoch: Epoch,
    current_epoch: &AtomicU64,
) -> Result<Event, String> {
    if current_epoch.load(Ordering::Relaxed) != epoch.0 {
        return Err("The request was superseded".into());
    }
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let sink = ChannelEventSink::new(sender);
    dispatch(context, command, control, &sink)
        .await
        .map_err(|error| format!("{error:?}"))?;
    let event = receiver.try_recv().map_err(|error| format!("{error:?}"))?;
    keep_current_event(context, event, Epoch(current_epoch.load(Ordering::Relaxed)))
}

async fn dispatch_once(
    context: DispatchContext<'_>,
    command: Command,
    control: &OperationControl,
) -> Result<Event, String> {
    let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
    let sink = ChannelEventSink::new(sender);
    dispatch(context, command, control, &sink)
        .await
        .map_err(|error| format!("{error:?}"))?;
    receiver.try_recv().map_err(|error| format!("{error:?}"))
}

fn keep_current_event(context: DispatchContext<'_>, event: Event, current: Epoch) -> Result<Event, String> {
    if event.epoch() == current {
        return Ok(event);
    }
    if let (
        DispatchContext::Sessions(sessions),
        Event::SessionOpened {
            outcome: Ok(opened), ..
        },
    ) = (context, event)
    {
        sessions.close(opened.session_id);
    }
    Err("The request was superseded".into())
}

fn bound_query_result(result: &mut QueryResult, cap: usize, budget: &mut QueryResultBudget) -> bool {
    let mut truncated = result.truncated || result.rows.len() > cap;
    result.rows.truncate(cap);
    let admitted = result.rows.iter().take_while(|row| budget.admit(row)).count();
    if admitted < result.rows.len() {
        result.rows.truncate(admitted);
        truncated = true;
    }
    truncated
}

fn query_batch_row_limit(single_result_set: bool) -> usize {
    if single_result_set {
        ROW_CAP as usize
    } else {
        bookie_core::MAX_QUERY_ROWS
    }
}

fn cap_page_rows(page: &mut QueryResult, cap: u64) -> bool {
    if page.rows.len() as u64 <= cap {
        return false;
    }
    page.rows.truncate(usize::try_from(cap).unwrap_or(usize::MAX));
    page.truncated = true;
    true
}

fn bound_page(page: &mut QueryResult, budget: &mut QueryResultBudget) -> bool {
    let admitted = page.rows.iter().take_while(|row| budget.admit(row)).count();
    let incomplete = page.truncated || admitted < page.rows.len();
    page.rows.truncate(admitted);
    page.truncated = incomplete;
    incomplete
}

fn where_filter(where_sql: &str) -> bookie_core::FilterSet {
    bookie_core::FilterSet {
        extra_sql: Some(where_sql.to_owned()),
        ..bookie_core::FilterSet::default()
    }
}

fn browse_target<'a>(
    driver_id: &'a str,
    table: &'a TableInfo,
    columns: &'a [ColumnInfo],
    filter: &'a bookie_core::FilterSet,
) -> bookie_app_services::browse_query::BrowseTarget<'a> {
    bookie_app_services::browse_query::BrowseTarget {
        driver_id,
        schema: table.schema.as_deref(),
        table: &table.name,
        columns,
        filter,
        hidden_columns: None,
        long_text_preview: false,
        supports_reverse_keyset: false,
    }
}

fn find_table(tables: &[TableInfo], wanted: &TableInfo) -> Result<TableInfo, String> {
    tables
        .iter()
        .find(|table| *table == wanted)
        .cloned()
        .ok_or_else(|| format!("no table named {}", table_label(wanted)))
}

const MIN_COLUMN_WIDTH: f32 = 80.0;
const MAX_COLUMN_WIDTH: f32 = 360.0;
const TEXT_COLUMN_WIDTH: f32 = 160.0;

pub(crate) fn column_meta(info: &ColumnInfo) -> ColumnMeta {
    ColumnMeta {
        name: info.name.clone(),
        width: column_width(&info.name, &info.data_type),
        numeric: numeric_type(&info.data_type),
        data_type: info.data_type.clone(),
        primary_key: info.primary_key,
    }
}

fn apply_table_grid_schema_type(column: &mut ColumnMeta, table_columns: &[ColumnInfo]) {
    if let Some(table_column) = table_columns
        .iter()
        .find(|table_column| table_column.name == column.name)
    {
        column.data_type.clone_from(&table_column.data_type);
    }
}

fn table_column_nullability(result_columns: &[ColumnInfo], table_columns: &[ColumnInfo]) -> Vec<Option<bool>> {
    let nullable_by_name: HashMap<&str, bool> = table_columns
        .iter()
        .map(|column| (column.name.as_str(), column.nullable))
        .collect();
    result_columns
        .iter()
        .map(|column| nullable_by_name.get(column.name.as_str()).copied())
        .collect()
}

fn column_width(name: &str, data_type: &str) -> f32 {
    let header = name.chars().count() as f32 * 9.0 + 48.0;
    let lower = data_type.to_ascii_lowercase();
    let value = if lower.contains("timestamp") {
        272.0
    } else if lower.contains("uuid") {
        300.0
    } else if lower.starts_with("numeric")
        || lower.starts_with("decimal")
        || lower.starts_with("number")
        || lower.contains("money")
    {
        200.0
    } else if lower.contains("bool") {
        88.0
    } else if lower.contains("json") {
        200.0
    } else if lower == "date" {
        120.0
    } else if lower.starts_with("time") {
        130.0
    } else if lower.contains("bigint") || lower.contains("int8") || lower.contains("bigserial") {
        200.0
    } else if lower.contains("smallint") || lower.contains("int2") || lower.contains("smallserial") {
        96.0
    } else if matches!(lower.as_str(), "int" | "integer" | "int4") || lower.contains("serial") {
        120.0
    } else {
        TEXT_COLUMN_WIDTH
    };
    header.max(value).clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH)
}

#[cfg(test)]
mod column_meta_tests {
    use super::*;

    #[test]
    fn numeric_columns_have_room_for_exact_integer_values() {
        let column = column_meta(&ColumnInfo {
            name: "value".into(),
            data_type: "BIGINT".into(),
            nullable: false,
            primary_key: false,
            is_auto_increment: false,
            default_value: None,
            is_generated: false,
            comment: None,
            collation: None,
            ddl_data_type: None,
            enum_type: None,
            domain_type: None,
        });

        assert!(column.width >= 200.0, "{}", column.width);
    }

    #[test]
    fn numeric_decimal_and_money_columns_keep_the_wide_default() {
        for data_type in ["numeric(20,6)", "decimal(20,6)", "money"] {
            assert!(column_width("amount", data_type) >= 200.0, "{data_type}");
        }
    }

    #[test]
    fn a_column_is_as_wide_as_its_type_needs_not_its_name() {
        assert_eq!(column_width("id", "integer"), 120.0);
        assert!(column_width("id", "smallint") < column_width("id", "integer"));
        assert!(column_width("id", "boolean") <= 100.0);
        assert!(column_width("created_at", "timestamp with time zone") >= 272.0);
        assert!(column_width("created_at", "timestamp without time zone") >= 272.0);
        assert!(column_width("ref", "uuid") >= 300.0);
        assert_eq!(column_width("name", "text"), TEXT_COLUMN_WIDTH);
        assert_eq!(column_width("name", ""), TEXT_COLUMN_WIDTH);
    }

    #[test]
    fn a_long_column_name_is_capped() {
        assert_eq!(column_width(&"x".repeat(80), "text"), MAX_COLUMN_WIDTH);
    }

    #[test]
    fn column_meta_carries_the_type_and_the_primary_key_flag() {
        let column = column_meta(&ColumnInfo {
            name: "id".into(),
            data_type: "integer".into(),
            nullable: false,
            primary_key: true,
            is_auto_increment: false,
            default_value: None,
            is_generated: false,
            comment: None,
            collation: None,
            ddl_data_type: None,
            enum_type: None,
            domain_type: None,
        });
        assert_eq!((column.data_type.as_str(), column.primary_key), ("integer", true));
    }

    #[test]
    fn table_grid_uses_canonical_schema_type_for_draft_validation() {
        let column = |name: &str, data_type: &str| ColumnInfo {
            name: name.into(),
            data_type: data_type.into(),
            nullable: false,
            primary_key: false,
            is_auto_increment: false,
            default_value: None,
            is_generated: false,
            comment: None,
            collation: None,
            ddl_data_type: None,
            enum_type: None,
            domain_type: None,
        };
        let result_column = column_meta(&column("id", "int4"));
        let table_columns = [column("id", "integer")];

        let mut grid_column = result_column;
        apply_table_grid_schema_type(&mut grid_column, &table_columns);
        assert_eq!(grid_column.data_type, "integer");

        let mut alias_column = column_meta(&column("alias", "int4"));
        apply_table_grid_schema_type(&mut alias_column, &table_columns);
        assert_eq!(alias_column.data_type, "int4");
    }

    #[test]
    fn table_nullability_is_matched_by_source_column_name() {
        let column = |name: &str, nullable| ColumnInfo {
            name: name.into(),
            data_type: "TEXT".into(),
            nullable,
            primary_key: false,
            is_auto_increment: false,
            default_value: None,
            is_generated: false,
            comment: None,
            collation: None,
            ddl_data_type: None,
            enum_type: None,
            domain_type: None,
        };
        let result_columns = [column("nullable_value", false), column("required_value", true)];
        let table_columns = [column("required_value", false), column("nullable_value", true)];

        assert_eq!(
            table_column_nullability(&result_columns, &table_columns),
            [Some(true), Some(false)]
        );
        assert_eq!(table_column_nullability(&result_columns, &[]), [None, None]);
    }
}

fn numeric_type(data_type: &str) -> bool {
    let lower = data_type.to_ascii_lowercase();
    [
        "int", "serial", "numeric", "decimal", "number", "float", "double", "real", "money",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

impl ResultSource for LiveTable {
    fn estimated_retained_bytes(&self) -> usize {
        self.estimated_retained_bytes
    }

    fn load_elapsed(&self) -> Option<Duration> {
        Some(self.load_elapsed)
    }

    fn executed_sql(&self) -> Option<&str> {
        self.executed_sql.as_deref()
    }

    fn columns(&self) -> &[ColumnMeta] {
        &self.columns
    }

    fn column_nullable(&self, index: usize) -> Option<bool> {
        self.column_nullability.get(index).copied().flatten()
    }

    fn editable(&self) -> bool {
        self.table.is_some()
            && self.session.writable.is_some()
            && self.view_access.edit_refusal().is_none()
            && self.write_capabilities.as_ref().is_none_or(|capabilities| {
                bookie_app_services::write_capabilities::operation_not_denied(capabilities, WriteOperation::Update)
            })
    }

    fn write_capabilities(&self) -> Option<&ObjectWriteCapabilities> {
        self.write_capabilities.as_ref()
    }

    fn table_mutable(&self) -> bool {
        self.table.is_some() && self.session.writable.is_some() && self.view_access.edit_refusal().is_none()
    }

    fn view_access(&self) -> Option<&ViewAccess> {
        Some(&self.view_access)
    }

    fn is_partial(&self) -> bool {
        self.result.truncated
    }

    fn snapshot_consistent(&self) -> bool {
        self.snapshot_consistent
    }

    fn origin(&self) -> String {
        let cap = if self.result.truncated {
            format!(
                " · {} loaded; result may be incomplete",
                crate::counts::count_noun(self.result.rows.len() as u64, "row", "rows")
            )
        } else {
            String::new()
        };
        let table = self
            .table
            .as_ref()
            .map(table_label)
            .unwrap_or_else(|| "query result".into());
        let consistency = self.table.as_ref().map_or("", |_| {
            if self.snapshot_consistent {
                " · snapshot for this load"
            } else {
                " · page order may change; rows may be skipped or repeated"
            }
        });
        let access = if self.session.writable.is_none() {
            "read-only connection".to_owned()
        } else if let Some(reason) = self.view_access.edit_refusal() {
            format!("read-only view: {reason}")
        } else if let Some(capabilities) = &self.write_capabilities {
            let granted =
                |capability: &bookie_core::WriteCapability| matches!(capability, bookie_core::WriteCapability::Granted);
            if self.view_access.insert_refusal().is_none()
                && granted(&capabilities.insert)
                && granted(&capabilities.update)
                && granted(&capabilities.delete)
            {
                "editable".to_owned()
            } else {
                format!(
                    "server write access: INSERT {}, UPDATE {}, DELETE {}",
                    self.view_access.insert_refusal().map_or_else(
                        || bookie_app_services::write_capabilities::capability_label(&capabilities.insert),
                        |_| "unavailable for this view"
                    ),
                    bookie_app_services::write_capabilities::capability_label(&capabilities.update),
                    bookie_app_services::write_capabilities::capability_label(&capabilities.delete),
                )
            }
        } else {
            "read-only query result".to_owned()
        };
        format!("{} · {} · {access}{consistency}{cap}", self.session.driver_id, table)
    }

    fn total(&self) -> u64 {
        self.result.rows.len() as u64
    }

    fn row(&self, index: u64) -> Vec<Cell> {
        usize::try_from(index)
            .ok()
            .and_then(|index| self.result.rows.get(index))
            .map(<[Cell]>::to_vec)
            .unwrap_or_default()
    }

    fn row_ref(&self, index: u64) -> Option<&[Cell]> {
        usize::try_from(index)
            .ok()
            .and_then(|index| self.result.rows.get(index))
    }

    fn find(&self, query: &str, cap: usize, cancel: &CancellationToken) -> Result<FindResult, &'static str> {
        find_buffered_rows(&self.result.rows, self.columns.len(), query, cap, cancel)
    }

    fn filter(&self, predicate: &Predicate, cancel: &CancellationToken) -> Result<Vec<u32>, &'static str> {
        filter_buffered_rows(&self.result, predicate, cancel)
    }

    fn compare(&self, _keyed: bool, _cancel: &CancellationToken) -> Result<Diff, &'static str> {
        Err("compare is not available for a live table")
    }
}

#[cfg(test)]
#[path = "live_tests.rs"]
mod tests;

struct BridgeSource<'a>(&'a LiveSession);

impl SearchSource for BridgeSource<'_> {
    async fn columns(&self, table: &TableTarget, control: &OperationControl) -> Result<Vec<ColumnInfo>, DriverError> {
        let session = self.0;
        let epoch = Epoch(0);
        let current_epoch = AtomicU64::new(epoch.0);
        let table = TableInfo {
            schema: table.schema.clone(),
            name: table.name.clone(),
        };
        let event = dispatch_read(
            DispatchContext::Sessions(&session.sessions),
            Command::ReadColumns {
                epoch,
                session_id: session.session_id,
                table,
            },
            control,
            epoch,
            &current_epoch,
        )
        .await
        .map_err(search_error)?;
        let Event::ColumnsRead { outcome, .. } = event else {
            return Err(search_error("The command bridge returned an unexpected event".into()));
        };
        outcome.map_err(|failure| search_error(driver_failure_message(&failure)))
    }

    async fn query(
        &self,
        sql: &str,
        params: &[bookie_core::Value],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        let session = self.0;
        let epoch = Epoch(0);
        let current_epoch = AtomicU64::new(epoch.0);
        bridge_query(
            &session.sessions,
            session.session_id,
            (sql, params),
            control,
            epoch,
            &current_epoch,
        )
        .await
        .map_err(search_error)
    }
}

fn search_error(message: String) -> DriverError {
    DriverError::Query {
        message,
        sqlstate: None,
        position: None,
        hint: None,
    }
}

fn backup_failure_text(error: &DriverError) -> String {
    match error {
        DriverError::Cancelled => "Canceled; nothing was changed".into(),
        error => bookie_app_services::database_backup::backup_error_text(error),
    }
}

fn run_backup_on(
    runtime: &tokio::runtime::Runtime,
    sessions: &ReadSessionStore,
    session_id: SessionId,
    job: bookie_app_services::database_backup::BackupJob,
    cancellation: &CancellationToken,
) -> Result<(), String> {
    let runtime_dir =
        bookie_app_services::runtime_dir().map_err(|_| "The private runtime directory is not available")?;
    let control = OperationControl::new(cancellation.clone(), None);
    runtime
        .block_on(sessions.run_backup_job(session_id, job, &runtime_dir, &control))
        .map_err(|error| backup_failure_text(&error))
}
