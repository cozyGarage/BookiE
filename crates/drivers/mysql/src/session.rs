use async_trait::async_trait;
use bookie_core::sql_syntax::script::LexicalSettings;
use bookie_core::{
    DriverError, MAX_QUERY_ROWS, OperationControl, QueryResult, QueryResultBatch, Value, check_pre_dispatch,
    run_controlled_setup, run_server_cancellable,
};
use sqlx::mysql::{MySql, MySqlConnectOptions, MySqlPoolOptions};
use sqlx::pool::PoolConnection;
use sqlx::{Connection as SqlxConnection, Pool};

use crate::{
    confirms_cancellation, connection_id, map_sqlx_error, params_into_result, params_into_result_bounded,
    prepare_session, refuse_non_utc_timestamps, report_read_only_setup, request_cancellation, session_lexical_settings,
    timezone_is_utc,
};

const SESSION_SETUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

const TEMPORARY_TABLES_SQL: &str = "SELECT CAST(TABLE_SCHEMA AS CHAR), CAST(TABLE_NAME AS CHAR)
    FROM information_schema.TABLES
    WHERE TABLE_TYPE = 'TEMPORARY'
    ORDER BY TABLE_SCHEMA, TABLE_NAME";

pub(crate) struct MysqlSession {
    connection: Option<PoolConnection<MySql>>,
    /// The session's own one-connection pool, closed with the session.
    /// `None` when the connection was borrowed from the connection's shared
    /// pool, which resets it on release.
    pool: Option<Pool<MySql>>,
    cancellation_pool: Pool<MySql>,
    connection_id: u64,
}

pub(crate) async fn open(
    options: &MySqlConnectOptions,
    cancellation_pool: Pool<MySql>,
    read_only: bool,
) -> Result<Box<dyn bookie_core::Session>, DriverError> {
    let pool = MySqlPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(SESSION_SETUP_TIMEOUT)
        .connect_lazy_with(options.clone());
    let mut connection = tokio::time::timeout(SESSION_SETUP_TIMEOUT, pool.acquire())
        .await
        .map_err(|_| DriverError::TimedOut)?
        .map_err(map_sqlx_error)?;
    connection.close_on_drop();
    let server_read_only = tokio::time::timeout(SESSION_SETUP_TIMEOUT, prepare_session(&mut connection, read_only))
        .await
        .map_err(|_| DriverError::TimedOut)?
        .map_err(map_sqlx_error)?;
    report_read_only_setup(read_only, server_read_only);
    let connection_id = tokio::time::timeout(SESSION_SETUP_TIMEOUT, connection_id(&mut connection))
        .await
        .map_err(|_| DriverError::TimedOut)??;
    Ok(Box::new(MysqlSession {
        connection: Some(connection),
        pool: Some(pool),
        cancellation_pool,
        connection_id,
    }))
}

pub(crate) async fn open_from_pool(
    pool: &Pool<MySql>,
    cancellation_pool: Pool<MySql>,
    control: &OperationControl,
) -> Result<Box<dyn bookie_core::Session>, DriverError> {
    let mut connection = crate::acquire_controlled(pool, control).await?;
    let connection_id = crate::connection_id_controlled(&mut connection, control).await;
    if connection_id.is_err() {
        connection.close_on_drop();
    }
    Ok(Box::new(MysqlSession {
        connection: Some(connection),
        pool: None,
        cancellation_pool,
        connection_id: connection_id?,
    }))
}

pub(crate) async fn query_with_text_fallback(
    connection: &mut PoolConnection<MySql>,
    cancellation_pool: &Pool<MySql>,
    connection_id: u64,
    sql: &str,
    params: &[Value],
    control: &OperationControl,
) -> Result<QueryResultBatch, DriverError> {
    crate::warnings::discard(connection);
    let batch = run_statement(connection, cancellation_pool, connection_id, sql, params, control).await?;
    let warnings = crate::warnings::collect(connection).await;
    let mut messages = bookie_core::ServerMessages::default();
    if crate::is_call_statement(sql) {
        messages.push(bookie_core::ServerMessage::new(
            bookie_core::MessageSeverity::Info,
            None,
            "BookiE: stored procedure warning details may be incomplete; earlier statements may have produced additional warnings.",
        ));
    }
    messages.extend(warnings);
    Ok(batch.with_messages(messages))
}

async fn run_statement(
    connection: &mut PoolConnection<MySql>,
    cancellation_pool: &Pool<MySql>,
    connection_id: u64,
    sql: &str,
    params: &[Value],
    control: &OperationControl,
) -> Result<QueryResultBatch, DriverError> {
    if params.is_empty() && crate::is_call_statement(sql) {
        return run_server_cancellable(
            crate::text_protocol(connection, sql),
            request_cancellation(cancellation_pool, connection_id),
            confirms_cancellation,
            control,
        )
        .await;
    }
    let mut result = run_server_cancellable(
        params_into_result(connection, sql, params, MAX_QUERY_ROWS),
        request_cancellation(cancellation_pool, connection_id),
        confirms_cancellation,
        control,
    )
    .await;
    if params.is_empty() && result.as_ref().is_err_and(needs_text_protocol) {
        result = run_server_cancellable(
            crate::text_protocol(connection, sql),
            request_cancellation(cancellation_pool, connection_id),
            confirms_cancellation,
            control,
        )
        .await;
    }
    result
}

#[async_trait]
impl bookie_core::Session for MysqlSession {
    async fn list_temporary_tables_controlled(
        &mut self,
        control: &OperationControl,
    ) -> Result<Vec<bookie_core::TableInfo>, DriverError> {
        let result = self.run(TEMPORARY_TABLES_SQL, &[], control).await?.into_first();
        result
            .rows
            .iter()
            .map(|row| match row {
                [Value::Text(schema), Value::Text(name)] => Ok(bookie_core::TableInfo {
                    schema: Some(schema.clone()),
                    name: name.clone(),
                }),
                _ => Err(DriverError::Internal(
                    "the server returned invalid temporary table metadata".into(),
                )),
            })
            .collect()
    }

    async fn query_params_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        self.run(sql, params, control).await.map(QueryResultBatch::into_first)
    }

    async fn query_result_sets_params_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        self.run(sql, params, control).await
    }

    async fn query_result_sets_bounded_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        max_rows: usize,
        max_bytes: usize,
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        let (mut connection, timestamp_is_utc) = self.take_prepared(control).await?;
        crate::warnings::discard(&mut connection);
        let call = params.is_empty() && crate::is_call_statement(sql);
        let mut result = if call {
            run_server_cancellable(
                crate::text_protocol::bounded_text_protocol(&mut connection, sql, max_rows, max_bytes),
                request_cancellation(&self.cancellation_pool, self.connection_id),
                confirms_cancellation,
                control,
            )
            .await
        } else {
            run_server_cancellable(
                params_into_result_bounded(&mut connection, sql, params, max_rows, max_bytes, true),
                request_cancellation(&self.cancellation_pool, self.connection_id),
                confirms_cancellation,
                control,
            )
            .await
        };
        if !call && params.is_empty() && result.as_ref().is_err_and(needs_text_protocol) {
            result = run_server_cancellable(
                crate::text_protocol::bounded_text_protocol(&mut connection, sql, max_rows, max_bytes),
                request_cancellation(&self.cancellation_pool, self.connection_id),
                confirms_cancellation,
                control,
            )
            .await;
        }
        if let Ok(batch) = &mut result {
            if !timestamp_is_utc {
                for set in &mut batch.result_sets {
                    refuse_non_utc_timestamps(set);
                }
            }
            if batch.truncated {
                // The server may still be producing rows nobody will read.
                let _ = tokio::time::timeout(
                    bookie_core::CANCELLATION_DISPATCH_TIMEOUT,
                    request_cancellation(&self.cancellation_pool, self.connection_id),
                )
                .await;
                batch.messages.push(bookie_core::ServerMessage::new(
                    bookie_core::MessageSeverity::Info,
                    None,
                    "Server warnings may be incomplete because the result was truncated.",
                ));
            } else {
                batch.messages.extend(crate::warnings::collect(&mut connection).await);
            }
        }
        if result.as_ref().is_ok_and(|batch| batch.truncated)
            || result.as_ref().err().is_some_and(DriverError::is_disconnect)
            || matches!(result, Err(DriverError::OperationOutcomeUnknown { .. }))
        {
            let _ = connection.detach().close_hard().await;
        } else {
            self.connection = Some(connection);
        }
        result
    }

    async fn lexical_settings_controlled(
        &mut self,
        control: &OperationControl,
    ) -> Result<Option<LexicalSettings>, DriverError> {
        let connection = self
            .connection
            .as_mut()
            .ok_or_else(|| DriverError::Internal("the session's connection was lost".into()))?;
        let result = run_controlled_setup(session_lexical_settings(&mut **connection), control)
            .await
            .and_then(|settings| settings);
        if result.as_ref().err().is_some_and(DriverError::is_disconnect)
            && let Some(connection) = self.connection.take()
        {
            let _ = connection.close().await;
        }
        result.map(Some)
    }

    fn is_usable(&self) -> bool {
        self.connection.is_some()
    }

    async fn close(mut self: Box<Self>) -> Result<(), DriverError> {
        // A borrowed connection goes back to the shared pool, which resets
        // its session state on release.
        if let Some(connection) = self.connection.take()
            && self.pool.is_some()
        {
            let _ = connection.close().await;
        }
        if let Some(pool) = self.pool {
            pool.close().await;
        }
        Ok(())
    }
}

impl MysqlSession {
    /// Takes the session's connection and reads whether its time zone is
    /// UTC. A failed check keeps the connection in the session unless the
    /// server dropped it.
    async fn take_prepared(
        &mut self,
        control: &OperationControl,
    ) -> Result<(PoolConnection<MySql>, bool), DriverError> {
        check_pre_dispatch(control)?;
        let mut connection = self
            .connection
            .take()
            .ok_or_else(|| DriverError::Internal("the session's connection was lost".into()))?;
        match run_controlled_setup(timezone_is_utc(&mut *connection), control).await {
            Ok(Ok(timestamp_is_utc)) => Ok((connection, timestamp_is_utc)),
            Ok(Err(error)) | Err(error) => {
                if error.is_disconnect() {
                    let _ = connection.close().await;
                } else {
                    self.connection = Some(connection);
                }
                Err(error)
            }
        }
    }

    async fn run(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        let (mut connection, timestamp_is_utc) = self.take_prepared(control).await?;
        let mut result = query_with_text_fallback(
            &mut connection,
            &self.cancellation_pool,
            self.connection_id,
            sql,
            params,
            control,
        )
        .await;
        if !timestamp_is_utc && let Ok(result) = &mut result {
            for result_set in &mut result.result_sets {
                refuse_non_utc_timestamps(result_set);
            }
        }
        if matches!(result, Err(DriverError::OperationOutcomeUnknown { .. })) {
            let _ = connection.detach().close_hard().await;
        } else if result.as_ref().err().is_some_and(DriverError::is_disconnect) {
            // Do not let the one-slot pool reconnect behind this session
            // handle after its server-side state has disappeared.
            let _ = connection.close().await;
        } else {
            self.connection = Some(connection);
        }
        result
    }
}

// MySQL refuses some statements, START TRANSACTION among them, over the
// prepared-statement protocol (ER_UNSUPPORTED_PS, 1295). Only those are
// re-sent as plain text; everything else keeps typed result decoding.
pub(crate) fn needs_text_protocol(error: &DriverError) -> bool {
    matches!(error, DriverError::Query { message, .. } if message.contains("prepared statement protocol"))
}
