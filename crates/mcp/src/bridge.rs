use std::{future::Future, sync::Arc, time::Duration};

use async_trait::async_trait;
use bookie_core::sql_dialect::{
    IdentError, MAX_IDENT_BYTES, explain_statement, quote_ident, rows_page_sql, validate_ident,
};
use bookie_core::{
    ColumnInfo, Connection, DriverError, ForeignKeyInfo, IndexInfo, OperationControl, QueryResult, QueryResultBatch,
    TableInfo, Value, check_pre_dispatch, estimated_row_size,
};
use bookie_policy::Principal;
use bookie_storage::SavedConnection;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::auth::{McpScope, TokenPermissions, authorize_scopes};
use crate::errors::McpToolError;
use crate::preview_ledger::{PreviewBinding, PreviewLedger};
use crate::rate_limit::RateLimiter;
use crate::tokens::{McpToken, TokenStore};

/// Supplies policy-gated connections. Implementations must never return a
/// raw driver connection that bypasses [`bookie_policy::PolicyGuard`].
#[async_trait]
pub trait ConnectionProvider: Send + Sync {
    async fn list_saved_connections(&self) -> Result<Vec<SavedConnection>, String>;
    async fn connection(&self, connection_id: Uuid, principal: Principal) -> Result<Arc<dyn Connection>, String>;
    async fn connection_for_driver(
        &self,
        _connection_id: Uuid,
        _principal: Principal,
        _driver_id: &str,
    ) -> Result<Arc<dyn Connection>, String> {
        Err("MCP provider does not verify the authorized engine".into())
    }
    async fn session_epoch(&self, _connection_id: Uuid) -> Option<String> {
        None
    }
    fn effective_policy(&self, _connection: &SavedConnection) -> Option<serde_json::Value> {
        None
    }
}

const PREVIEW_CLEANUP_TIMEOUT: Duration = Duration::from_secs(2);

tokio::task_local! {
    static REQUEST_CANCELLATION: CancellationToken;
}

pub(crate) async fn scope_request_cancellation<F: Future>(cancellation: CancellationToken, future: F) -> F::Output {
    REQUEST_CANCELLATION.scope(cancellation, future).await
}

const MAX_BROWSE_OFFSET: u64 = 100_000;

pub struct McpBridge {
    provider: Arc<dyn ConnectionProvider>,
    tokens: Arc<TokenStore>,
    rate_limiter: RateLimiter,
    /// Bounds failed calls to `authenticate`. It is
    /// keyed on a single fixed key rather than the bearer string tried --
    /// a brute-force caller sends a different string on every attempt, so
    /// keying on the string would never throttle it -- so this bounds the
    /// aggregate rate of failed authentication attempts against the server.
    /// Without it, a failed authenticate never resolves to a token id to
    /// key `rate_limiter` on, so it was unbounded: unlimited guesses, each
    /// one taking the same cross-process token-store file lock issue and
    /// revoke need.
    auth_rate_limiter: RateLimiter,
    shutdown: CancellationToken,
    previews: PreviewLedger,
    in_flight: crate::in_flight::InFlight,
    default_token: Option<String>,
    pub max_rows: u64,
    pub max_response_bytes: usize,
    pub query_timeout_secs: u64,
}

const AUTH_ATTEMPT_KEY: &str = "authenticate";

#[derive(Debug, Clone, Copy)]
pub struct McpLimits {
    pub requests_per_minute: u32,
    pub max_rows: u64,
    pub max_response_bytes: usize,
    pub query_timeout_secs: u64,
}

impl Default for McpLimits {
    fn default() -> Self {
        Self {
            requests_per_minute: 120,
            max_rows: 500,
            max_response_bytes: 8 * 1024 * 1024,
            query_timeout_secs: 30,
        }
    }
}

impl McpBridge {
    pub fn new(provider: Arc<dyn ConnectionProvider>, tokens: Arc<TokenStore>) -> Self {
        Self::with_limits(provider, tokens, McpLimits::default())
    }

    pub fn with_limits(provider: Arc<dyn ConnectionProvider>, tokens: Arc<TokenStore>, limits: McpLimits) -> Self {
        Self::with_limits_and_shutdown(provider, tokens, limits, CancellationToken::new())
    }

    pub fn with_shutdown_token(
        provider: Arc<dyn ConnectionProvider>,
        tokens: Arc<TokenStore>,
        shutdown: CancellationToken,
    ) -> Self {
        Self::with_limits_and_shutdown(provider, tokens, McpLimits::default(), shutdown)
    }

    fn with_limits_and_shutdown(
        provider: Arc<dyn ConnectionProvider>,
        tokens: Arc<TokenStore>,
        limits: McpLimits,
        shutdown: CancellationToken,
    ) -> Self {
        Self {
            provider,
            tokens,
            rate_limiter: RateLimiter::new(limits.requests_per_minute),
            auth_rate_limiter: RateLimiter::new(limits.requests_per_minute),
            shutdown,
            previews: PreviewLedger::default(),
            in_flight: crate::in_flight::InFlight::default(),
            default_token: None,
            max_rows: limits.max_rows,
            max_response_bytes: limits.max_response_bytes,
            query_timeout_secs: limits.query_timeout_secs,
        }
    }

    pub fn with_default_token(mut self, token: Option<String>) -> Self {
        self.default_token = token;
        self
    }

    pub(crate) fn default_token(&self) -> Option<&str> {
        self.default_token.as_deref()
    }

    pub fn shutdown(&self) {
        self.shutdown.cancel();
    }

    pub(crate) fn request_cancellation(&self) -> CancellationToken {
        self.shutdown.child_token()
    }

    fn operation_control(&self) -> OperationControl {
        let cancellation = REQUEST_CANCELLATION
            .try_with(Clone::clone)
            .unwrap_or_else(|_| self.shutdown.clone());
        operation_control(cancellation.child_token(), self.query_timeout_secs)
    }

    pub fn tokens(&self) -> &TokenStore {
        &self.tokens
    }

    pub fn authenticate(&self, bearer: &str) -> Result<McpToken, String> {
        let token = bearer.strip_prefix("Bearer ").unwrap_or(bearer).trim();
        let cached_candidate = self.tokens.has_live_candidate(token)?;
        if !cached_candidate {
            self.auth_rate_limiter.check(AUTH_ATTEMPT_KEY)?;
        }
        let authenticated = self.tokens.authenticate(token);
        if cached_candidate && authenticated.is_err() {
            self.auth_rate_limiter.check(AUTH_ATTEMPT_KEY)?;
        }
        authenticated
    }

    pub(crate) fn enter_call(&self, token: &McpToken) -> Result<crate::in_flight::InFlightSlot, String> {
        self.in_flight
            .enter(&token.id.to_string(), crate::in_flight::MAX_IN_FLIGHT_PER_TOKEN)
    }

    pub fn check_rate(&self, token: &McpToken) -> Result<(), String> {
        self.rate_limiter.check(&token.id.to_string())
    }

    pub fn ensure_tool_allowed(&self, token: &McpToken, tool: &str) -> Result<(), String> {
        if token.allows_tool(tool) {
            Ok(())
        } else {
            Err("token is not allowed to call this tool".into())
        }
    }

    pub fn ensure_connection_allowed(&self, token: &McpToken, connection_id: Uuid) -> Result<(), String> {
        if token.connection_allowlist.is_empty() {
            return Err("token has an empty connection allowlist".into());
        }
        if token.connection_allowlist.contains(&connection_id) {
            Ok(())
        } else {
            Err("token is not allowed to access this connection".into())
        }
    }

    pub fn effective_policy(&self, connection: &SavedConnection) -> Option<serde_json::Value> {
        self.provider.effective_policy(connection)
    }

    pub async fn list_connections(&self, token: &McpToken) -> Result<Vec<SavedConnection>, String> {
        let control = self.operation_control();
        authorize_scopes(token.permissions, McpScope::ToolsRead)?;
        if token.connection_allowlist.is_empty() {
            return Ok(Vec::new());
        }
        let mut list = bookie_core::run_cancellable_setup(self.provider.list_saved_connections(), &control)
            .await
            .map_err(|error| error.to_string())??;
        list.retain(|connection| token.connection_allowlist.contains(&connection.id));
        self.ensure_operation_active(&control)?;
        Ok(list)
    }

    pub async fn with_connection<F, T>(&self, token: &McpToken, connection_id: Uuid, f: F) -> Result<T, String>
    where
        F: FnOnce(
                Arc<dyn Connection>,
                OperationControl,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, String>> + Send>>
            + Send,
        T: Send,
    {
        let control = self.start_connection_operation(token, connection_id)?;
        self.with_connection_controlled(token, connection_id, None, control, f)
            .await
    }

    pub(crate) fn ensure_operation_active(&self, control: &OperationControl) -> Result<(), String> {
        check_pre_dispatch(control).map_err(|error| error.to_string())
    }

    pub(crate) fn start_connection_operation(
        &self,
        token: &McpToken,
        connection_id: Uuid,
    ) -> Result<OperationControl, String> {
        let control = self.operation_control();
        authorize_scopes(token.permissions, McpScope::ToolsRead)?;
        self.ensure_connection_allowed(token, connection_id)?;
        Ok(control)
    }

    pub(crate) async fn with_connection_controlled<F, T>(
        &self,
        token: &McpToken,
        connection_id: Uuid,
        driver_id: Option<&str>,
        control: OperationControl,
        f: F,
    ) -> Result<T, String>
    where
        F: FnOnce(
                Arc<dyn Connection>,
                OperationControl,
            ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, String>> + Send>>
            + Send,
        T: Send,
    {
        let principal = Principal::Agent {
            token: token.id.to_string(),
            client: Some(token.name.clone()),
            model: None,
        };
        let open = async {
            match driver_id {
                Some(driver_id) => {
                    self.provider
                        .connection_for_driver(connection_id, principal, driver_id)
                        .await
                }
                None => self.provider.connection(connection_id, principal).await,
            }
        };
        let conn = bookie_core::run_cancellable_setup(open, &control)
            .await
            .map_err(|error| error.to_string())??;
        f(conn, control).await
    }

    async fn driver_id_for_controlled(
        &self,
        connection_id: Uuid,
        control: &OperationControl,
    ) -> Result<String, String> {
        bookie_core::run_cancellable_setup(self.provider.list_saved_connections(), control)
            .await
            .map_err(|error| error.to_string())??
            .into_iter()
            .find(|connection| connection.id == connection_id)
            .map(|connection| connection.driver_id)
            .ok_or_else(|| format!("connection {connection_id} not found"))
    }

    pub async fn list_tables(
        &self,
        token: &McpToken,
        connection_id: Uuid,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, String> {
        self.with_connection(token, connection_id, |conn, control| {
            Box::pin(async move {
                conn.list_tables_bounded_controlled(&control)
                    .await
                    .map_err(|error| error.to_string())
            })
        })
        .await
    }

    pub async fn list_objects(
        &self,
        token: &McpToken,
        connection_id: Uuid,
        kind: bookie_core::CatalogObjectKind,
        schema: Option<String>,
    ) -> Result<Vec<bookie_core::CatalogObject>, String> {
        let schema = match schema {
            Some(schema) => Some(validated_identifier(&schema)?),
            None => None,
        };
        self.with_connection(token, connection_id, move |conn, control| {
            Box::pin(async move {
                conn.list_objects_controlled(kind, schema.as_deref(), &control)
                    .await
                    .map_err(|error| error.to_string())
            })
        })
        .await
    }

    pub async fn describe_table(
        &self,
        token: &McpToken,
        connection_id: Uuid,
        schema: Option<String>,
        table: String,
    ) -> Result<Vec<ColumnInfo>, String> {
        let table = validated_identifier(&table)?;
        let schema = match schema {
            Some(schema) => Some(validated_identifier(&schema)?),
            None => None,
        };
        self.with_connection(token, connection_id, move |conn, control| {
            Box::pin(async move {
                conn.fetch_columns_controlled(schema.as_deref(), &table, &control)
                    .await
                    .map_err(|error| error.to_string())
            })
        })
        .await
    }

    pub async fn execute_query(
        &self,
        token: &McpToken,
        connection_id: Uuid,
        sql: &str,
    ) -> Result<QueryResultBatch, String> {
        let control = self.start_connection_operation(token, connection_id)?;
        self.execute_query_controlled(token, connection_id, sql, None, control)
            .await
    }

    pub(crate) async fn execute_query_controlled(
        &self,
        token: &McpToken,
        connection_id: Uuid,
        sql: &str,
        driver_id: Option<String>,
        control: OperationControl,
    ) -> Result<QueryResultBatch, String> {
        let driver_id = match driver_id {
            Some(driver_id) => driver_id,
            None => self.driver_id_for_controlled(connection_id, &control).await?,
        };
        authorize_data_query_scope(token.permissions, &driver_id)?;
        if sql_looks_like_write(sql, &driver_id) {
            authorize_scopes(token.permissions, McpScope::ToolsWrite)?;
            return Err(
                "execute_query only runs reads; call execute_write for a statement that writes, so the \
                 preview-by-default workflow applies"
                    .into(),
            );
        }
        let max_rows = usize::try_from(self.max_rows)
            .unwrap_or(usize::MAX)
            .min(bookie_core::MAX_QUERY_ROWS);
        let max_response_bytes = self.max_response_bytes;
        let sql = sql.to_string();
        let opened_driver = driver_id.clone();
        self.with_connection_controlled(
            token,
            connection_id,
            Some(&opened_driver),
            control,
            move |conn, control| {
                Box::pin(async move {
                    let mut result = if matches!(driver_id.as_str(), "postgres" | "mysql") {
                        let mut session = conn
                            .open_pooled_session_controlled(&control)
                            .await
                            .map_err(|error| error.to_string())?;
                        let begin_sql = if driver_id == "postgres" {
                            "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY"
                        } else {
                            "START TRANSACTION READ ONLY"
                        };
                        let begin = session.query_params_controlled(begin_sql, &[], &control).await;
                        let result = match begin {
                            Ok(_) => match session
                                .query_result_sets_bounded_controlled(&sql, &[], max_rows, max_response_bytes, &control)
                                .await
                            {
                                Ok(result) if session.is_usable() => session
                                    .query_params_controlled("ROLLBACK", &[], &control)
                                    .await
                                    .map(|_| result),
                                other => other,
                            },
                            Err(error) => Err(error),
                        };
                        let close = session.close().await;
                        match (result, close) {
                            (Err(error), _) | (Ok(_), Err(error)) => return Err(error.to_string()),
                            (Ok(result), Ok(())) => result,
                        }
                    } else {
                        conn.query_result_sets_bounded_controlled(&sql, &[], max_rows, max_response_bytes, &control)
                            .await
                            .map_err(|error| error.to_string())?
                    };
                    check_pre_dispatch(&control).map_err(|error| error.to_string())?;
                    let mut remaining = max_rows;
                    let mut bytes_left = max_response_bytes;
                    for result_set in &mut result.result_sets {
                        let rows = result_set.rows.len();
                        if rows > remaining {
                            result_set.rows.truncate(remaining);
                            result_set.truncated = true;
                            result.truncated = true;
                        }
                        if keep_rows_within_bytes(result_set, &mut bytes_left) {
                            result.truncated = true;
                        }
                        remaining = remaining.saturating_sub(result_set.rows.len());
                    }
                    check_pre_dispatch(&control).map_err(|error| error.to_string())?;
                    Ok(result)
                })
            },
        )
        .await
    }

    pub async fn explain_query(&self, token: &McpToken, connection_id: Uuid, sql: &str) -> Result<QueryResult, String> {
        let control = self.start_connection_operation(token, connection_id)?;
        let driver_id = self.driver_id_for_controlled(connection_id, &control).await?;
        let explain = explain_statement(&driver_id, sql)
            .ok_or_else(|| format!("explain is not supported for the {driver_id} driver"))?;
        self.execute_query_controlled(token, connection_id, &explain, Some(driver_id), control)
            .await
            .map(QueryResultBatch::into_first)
    }

    pub async fn table_schema(
        &self,
        token: &McpToken,
        connection_id: Uuid,
        schema: Option<String>,
        table: String,
    ) -> Result<TableSchema, String> {
        let table = validated_identifier(&table)?;
        let schema = match schema {
            Some(schema) => Some(validated_identifier(&schema)?),
            None => None,
        };
        self.with_connection(token, connection_id, move |conn, control| {
            Box::pin(async move {
                let columns = conn
                    .fetch_columns_controlled(schema.as_deref(), &table, &control)
                    .await
                    .map_err(|e| e.to_string())?;
                let indexes = conn
                    .fetch_indexes_controlled(schema.as_deref(), &table, &control)
                    .await
                    .map_err(|error| error.to_string())?;
                let foreign_keys = conn
                    .fetch_foreign_keys_controlled(schema.as_deref(), &table, &control)
                    .await
                    .map_err(|error| error.to_string())?;
                Ok(TableSchema {
                    columns,
                    indexes,
                    foreign_keys,
                })
            })
        })
        .await
    }

    pub async fn count_rows(
        &self,
        token: &McpToken,
        connection_id: Uuid,
        schema: Option<String>,
        table: String,
    ) -> Result<u64, String> {
        let control = self.start_connection_operation(token, connection_id)?;
        let driver_id = self.driver_id_for_controlled(connection_id, &control).await?;
        let sql = count_statement(&driver_id, schema.as_deref(), &table)?;
        let result = self
            .execute_query_controlled(token, connection_id, &sql, Some(driver_id), control.clone())
            .await?;
        self.ensure_operation_active(&control)?;
        let value = result
            .result_sets
            .first()
            .and_then(|set| set.rows.first())
            .and_then(|row| row.first())
            .ok_or("the engine returned no count row")?;
        let count = count_from_value(value)?;
        self.ensure_operation_active(&control)?;
        Ok(count)
    }

    pub async fn browse_table(
        &self,
        token: &McpToken,
        connection_id: Uuid,
        schema: Option<String>,
        table: String,
        offset: u64,
        limit: u64,
    ) -> Result<QueryResult, String> {
        let table = validated_identifier(&table)?;
        let schema = match schema {
            Some(schema) => Some(validated_identifier(&schema)?),
            None => None,
        };
        if offset > MAX_BROWSE_OFFSET {
            return Err(format!(
                "offset must not exceed {MAX_BROWSE_OFFSET}; narrow the query with SQL instead"
            ));
        }
        let capped = limit.clamp(1, self.max_rows);
        let max_response_bytes = self.max_response_bytes;
        let control = self.start_connection_operation(token, connection_id)?;
        let driver_id = self.driver_id_for_controlled(connection_id, &control).await?;
        authorize_data_query_scope(token.permissions, &driver_id)?;
        if matches!(driver_id.as_str(), "postgres" | "mysql") {
            let sql = rows_page_sql(&driver_id, schema.as_deref(), &table, offset, capped);
            let mut result = self
                .execute_query_controlled(token, connection_id, &sql, Some(driver_id), control)
                .await?
                .into_first();
            result.truncated |= limit > capped;
            return Ok(result);
        }
        self.with_connection_controlled(token, connection_id, Some(&driver_id), control, move |conn, control| {
            Box::pin(async move {
                let mut result = conn
                    .fetch_rows_controlled(schema.as_deref(), &table, offset, capped, &control)
                    .await
                    .map_err(|e| e.to_string())?;
                if result.rows.len() as u64 > capped {
                    result.rows.truncate(capped as usize);
                    result.truncated = true;
                }
                keep_rows_within_bytes(&mut result, &mut max_response_bytes.clone());
                if limit > capped {
                    result.truncated = true;
                }
                Ok(result)
            })
        })
        .await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn mint_preview_for_tests(&self, token: &McpToken, connection_id: Uuid, sql: &str) -> Uuid {
        let epoch = self.provider.session_epoch(connection_id).await;
        self.mint_preview_with_epoch_for_tests(token, connection_id, sql, epoch)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn mint_preview_with_epoch_for_tests(
        &self,
        token: &McpToken,
        connection_id: Uuid,
        sql: &str,
        epoch: Option<String>,
    ) -> Uuid {
        self.previews.issue(PreviewBinding::new(
            sql,
            connection_id,
            token.id,
            token.permissions,
            epoch,
        ))
    }

    pub async fn execute_write(
        &self,
        token: &McpToken,
        connection_id: Uuid,
        sql: &str,
        mode: WriteMode,
    ) -> Result<WriteOutcome, String> {
        self.execute_write_structured(token, connection_id, sql, mode)
            .await
            .map_err(|error| error.legacy_diagnostic())
    }

    pub async fn execute_write_structured(
        &self,
        token: &McpToken,
        connection_id: Uuid,
        sql: &str,
        mode: WriteMode,
    ) -> Result<WriteOutcome, McpToolError> {
        authorize_scopes(token.permissions, McpScope::ToolsWrite).map_err(McpToolError::from)?;
        let control = self
            .start_connection_operation(token, connection_id)
            .map_err(McpToolError::from)?;
        let principal = Principal::Agent {
            token: token.id.to_string(),
            client: Some(token.name.clone()),
            model: None,
        };
        if let WriteMode::Commit(preview_id) = mode
            && !self.previews.is_open(preview_id)
        {
            return Err(McpToolError::preview_binding_refused());
        }
        let preview_driver = match mode {
            WriteMode::Preview => Some(
                self.driver_id_for_controlled(connection_id, &control)
                    .await
                    .map_err(|_| McpToolError::preview_refused_before_start())?,
            ),
            WriteMode::Commit(_) => None,
        };
        let open = async {
            match preview_driver.as_deref() {
                Some(driver_id) => {
                    self.provider
                        .connection_for_driver(connection_id, principal, driver_id)
                        .await
                }
                None => self.provider.connection(connection_id, principal).await,
            }
        };
        let connection = bookie_core::run_cancellable_setup(open, &control)
            .await
            .map_err(|_| McpToolError::request_failed())?
            .map_err(McpToolError::from)?;
        let sql = sql.to_string();
        let epoch = self.provider.session_epoch(connection_id).await;
        let binding = PreviewBinding::new(&sql, connection_id, token.id, token.permissions, epoch);
        let committing = match (mode, preview_driver) {
            (WriteMode::Preview, Some(driver_id)) => {
                let preview_id = Uuid::new_v4();
                let control = control.with_correlation(preview_id);
                let rows_affected = self.preview_write(&connection, &driver_id, &sql, &control).await?;
                self.previews.register(preview_id, binding);
                return Ok(WriteOutcome::Preview {
                    rows_affected,
                    rolled_back: true,
                    preview_id,
                });
            }
            (WriteMode::Commit(preview_id), _) => preview_id,
            (WriteMode::Preview, None) => return Err(McpToolError::preview_refused_before_start()),
        };
        if !self.previews.consume(committing, &binding) {
            return Err(McpToolError::preview_binding_refused());
        }
        let control = control.with_correlation(committing);
        let result = connection
            .execute_controlled(&sql, &control)
            .await
            .map_err(|error| McpToolError::from_write_error(&error))?;
        Ok(WriteOutcome::Committed {
            rows_affected: result.rows_affected,
        })
    }

    async fn preview_write(
        &self,
        connection: &Arc<dyn Connection>,
        driver_id: &str,
        sql: &str,
        control: &OperationControl,
    ) -> Result<u64, McpToolError> {
        if preview_may_implicitly_commit(driver_id, sql) {
            return Err(McpToolError::preview_refused_before_start());
        }
        let mut transaction = connection.begin_controlled(control).await.map_err(|error| {
            let mut outcome = McpToolError::from_write_error(&error);
            if outcome.operation_outcome == crate::errors::OperationOutcome::Unknown {
                outcome.transaction_outcome = crate::errors::TransactionOutcome::Unknown;
            }
            outcome
        })?;
        let refused = touches_nontransactional_table(transaction.as_mut(), driver_id, sql, control).await;
        let result = if refused {
            Err(DriverError::ReadOnly)
        } else {
            transaction.execute_controlled(sql, control).await
        };
        let cleanup_control = match control.correlation() {
            Some(id) => operation_control_for(CancellationToken::new(), PREVIEW_CLEANUP_TIMEOUT).with_correlation(id),
            None => operation_control_for(CancellationToken::new(), PREVIEW_CLEANUP_TIMEOUT),
        };
        if let Err(error) = transaction.rollback_controlled(&cleanup_control).await {
            return Err(McpToolError::transaction_rollback_failed(&error));
        }
        if refused {
            return Err(McpToolError::preview_not_transactional());
        }
        let result = result.map_err(|error| {
            let mut outcome = McpToolError::from_write_error(&error);
            outcome.transaction_outcome = crate::errors::TransactionOutcome::RolledBack;
            outcome
        })?;
        Ok(result.rows_affected)
    }
}

#[derive(Debug, Clone)]
pub struct TableSchema {
    pub columns: Vec<ColumnInfo>,
    pub indexes: Vec<IndexInfo>,
    pub foreign_keys: Vec<ForeignKeyInfo>,
}

#[derive(Debug, Clone, Copy)]
pub enum WriteMode {
    Preview,
    Commit(Uuid),
}

impl WriteMode {
    pub fn from_request(preview: bool, preview_id: Option<Uuid>) -> Result<Self, McpToolError> {
        match (preview, preview_id) {
            (true, _) => Ok(Self::Preview),
            (false, Some(id)) => Ok(Self::Commit(id)),
            (false, None) => Err(McpToolError::preview_binding_refused()),
        }
    }
}

#[derive(Debug, Clone)]
pub enum WriteOutcome {
    Preview {
        rows_affected: u64,
        rolled_back: bool,
        preview_id: Uuid,
    },
    Committed {
        rows_affected: u64,
    },
}

pub(crate) fn preview_may_implicitly_commit(driver_id: &str, sql: &str) -> bool {
    driver_id == "mysql"
        && !matches!(
            bookie_policy::classify(sql, driver_id).class,
            bookie_policy::StatementClass::Select
                | bookie_policy::StatementClass::Insert
                | bookie_policy::StatementClass::Update
                | bookie_policy::StatementClass::Delete
        )
}

pub(crate) enum EngineCheck {
    NotApplicable,
    Refuse,
    Query(String),
}

const READ_ONLY_SYSTEM_SCHEMA: &str = "information_schema";

pub(crate) fn nontransactional_engine_check(driver_id: &str, sql: &str) -> EngineCheck {
    if driver_id != "mysql" {
        return EngineCheck::NotApplicable;
    }
    let tables = bookie_policy::classify(sql, driver_id).tables;
    if tables.is_empty() {
        return EngineCheck::NotApplicable;
    }
    let mut clauses = Vec::with_capacity(tables.len());
    for table in &tables {
        let parts = split_qualified_name(table);
        if parts.iter().any(|part| part.is_empty() || part.contains('\\')) {
            return EngineCheck::Refuse;
        }
        let Some(clause) = table_clause(&parts) else {
            return EngineCheck::Refuse;
        };
        clauses.push(clause);
    }
    EngineCheck::Query(format!(
        "SELECT COUNT(*) FROM information_schema.tables WHERE ({}) AND table_schema <> '{READ_ONLY_SYSTEM_SCHEMA}' \
         AND UPPER(COALESCE(engine, '')) NOT IN ('INNODB', 'NDB', 'NDBCLUSTER')",
        clauses.join(" OR ")
    ))
}

fn table_clause(parts: &[String]) -> Option<String> {
    let literal =
        |text: &String| bookie_core::sql_literal::render_sql_literal("mysql", &Value::Text(text.clone())).ok();
    match parts {
        [] => None,
        [table] => Some(format!(
            "(table_schema = DATABASE() AND table_name = {})",
            literal(table)?
        )),
        [.., schema, table] => Some(format!(
            "(table_schema = {} AND table_name = {})",
            literal(schema)?,
            literal(table)?
        )),
    }
}

fn split_qualified_name(name: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut characters = name.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '`' if quoted && characters.peek() == Some(&'`') => {
                current.push('`');
                characters.next();
            }
            '`' => quoted = !quoted,
            '.' if !quoted => parts.push(std::mem::take(&mut current)),
            other => current.push(other),
        }
    }
    parts.push(current);
    parts
}

async fn touches_nontransactional_table(
    transaction: &mut dyn bookie_core::Transaction,
    driver_id: &str,
    sql: &str,
    control: &OperationControl,
) -> bool {
    let query = match nontransactional_engine_check(driver_id, sql) {
        EngineCheck::NotApplicable => return false,
        EngineCheck::Refuse => return true,
        EngineCheck::Query(query) => query,
    };
    match transaction.query_controlled(&query, control).await {
        Ok(result) => !matches!(result.rows.first().and_then(|row| row.first()), Some(Value::Int(0))),
        Err(_) => true,
    }
}

pub(crate) fn validated_identifier(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    validate_ident(trimmed).map_err(|error| match error {
        IdentError::Empty => "identifier must not be empty".to_string(),
        IdentError::TooLong => format!("identifier exceeds {MAX_IDENT_BYTES} bytes"),
        IdentError::ControlCharacter => "identifier must not contain control characters".to_string(),
    })?;
    Ok(trimmed.to_string())
}

fn count_statement(driver_id: &str, schema: Option<&str>, table: &str) -> Result<String, String> {
    let table = quote_ident(driver_id, &validated_identifier(table)?);
    let target = match schema {
        Some(schema) => format!("{}.{}", quote_ident(driver_id, &validated_identifier(schema)?), table),
        None => table,
    };
    let count = bookie_core::sql_dialect::count_all_expression(driver_id);
    Ok(format!("SELECT {count} AS row_count FROM {target}"))
}

fn count_from_value(value: &Value) -> Result<u64, String> {
    match value {
        Value::Int(count) if *count >= 0 => Ok(*count as u64),
        Value::Decimal(count) => count
            .to_string()
            .parse::<u64>()
            .map_err(|_| "the engine returned a count this tool cannot read".to_string()),
        _ => Err("the engine returned a count this tool cannot read".into()),
    }
}

fn operation_control(cancellation: CancellationToken, timeout_secs: u64) -> OperationControl {
    operation_control_for(cancellation, Duration::from_secs(timeout_secs))
}

fn operation_control_for(cancellation: CancellationToken, timeout: Duration) -> OperationControl {
    OperationControl::new(cancellation, Some(Instant::now() + timeout))
}

fn authorize_data_query_scope(permissions: TokenPermissions, driver_id: &str) -> Result<(), String> {
    if permissions == TokenPermissions::ReadWrite || matches!(driver_id, "postgres" | "mysql" | "sqlite") {
        return Ok(());
    }
    let reason = match driver_id {
        "oracle" => "SELECT can invoke autonomous PL/SQL code",
        "clickhouse" => "SELECT can invoke side-effecting executable UDFs, including through views",
        _ => "BookiE cannot enforce a read-only execution boundary for this engine",
    };
    Err(format!(
        "{driver_id} data queries require a tools:write token because {reason}"
    ))
}

fn sql_looks_like_write(sql: &str, driver_id: &str) -> bool {
    let facts = bookie_policy::classify(sql, driver_id);
    facts.writes()
}

#[cfg(test)]
#[path = "bridge_tests.rs"]
mod tests;

fn keep_rows_within_bytes(result: &mut QueryResult, bytes_left: &mut usize) -> bool {
    let mut kept = 0;
    let mut used = 0usize;
    for row in result.rows.iter() {
        let size = estimated_row_size(row);
        if size > bytes_left.saturating_sub(used) {
            break;
        }
        used += size;
        kept += 1;
    }
    *bytes_left -= used;
    let cut = kept < result.rows.len();
    if cut {
        result.rows.truncate(kept);
        result.truncated = true;
    }
    cut
}
