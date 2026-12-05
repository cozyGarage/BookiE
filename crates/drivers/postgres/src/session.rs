use async_trait::async_trait;
use bookie_core::{
    DriverError, MAX_QUERY_CURSOR_PAGE_ROWS, OperationControl, QueryCursorId, QueryCursorPage, QueryResult,
    QueryResultBatch, ServerMessages, Value, check_pre_dispatch, run_server_cancellable,
};
use sqlx::pool::PoolConnection;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Pool, Postgres};

use crate::{
    CONTROL_SETUP_TIMEOUT, MessagedResult, confirms_cancellation, controlled_execute, controlled_query_with_messages,
    map_sqlx_error, request_cancellation,
};

struct ActiveCursor {
    id: QueryCursorId,
    columns: Vec<bookie_core::ColumnInfo>,
    failed: bool,
    messages: ServerMessages,
    undecodable: crate::undecodable_counts::UndecodableCounts,
}

pub(crate) struct PgSession {
    connection: Option<PoolConnection<Postgres>>,
    pool_to_close: Option<Pool<Postgres>>,
    discard_connection_on_close: bool,
    open_transaction: bool,
    active_cursor: Option<ActiveCursor>,
}

pub(crate) async fn open(options: &PgConnectOptions) -> Result<Box<dyn bookie_core::Session>, DriverError> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(CONTROL_SETUP_TIMEOUT)
        .connect_lazy_with(options.clone());
    let mut connection = tokio::time::timeout(CONTROL_SETUP_TIMEOUT, pool.acquire())
        .await
        .map_err(|_| DriverError::TimedOut)?
        .map_err(map_sqlx_error)?;
    connection.close_on_drop();
    Ok(Box::new(PgSession {
        connection: Some(connection),
        pool_to_close: Some(pool),
        discard_connection_on_close: false,
        open_transaction: false,
        active_cursor: None,
    }))
}

pub(crate) async fn open_from_pool(
    pool: &Pool<Postgres>,
    control: &OperationControl,
) -> Result<Box<dyn bookie_core::Session>, DriverError> {
    let connection = crate::acquire_controlled(pool, control).await?;
    Ok(Box::new(PgSession {
        connection: Some(connection),
        pool_to_close: None,
        discard_connection_on_close: false,
        open_transaction: false,
        active_cursor: None,
    }))
}

#[async_trait]
impl bookie_core::Session for PgSession {
    async fn list_temporary_tables_controlled(
        &mut self,
        control: &OperationControl,
    ) -> Result<Vec<bookie_core::TableInfo>, DriverError> {
        self.reject_active_cursor()?;
        let result = self
            .run_query_controlled(crate::relations::TEMPORARY_TABLES_SQL, &[], control)
            .await?;
        result
            .rows
            .iter()
            .map(|row| match row {
                [Value::Text(schema), Value::Text(name)] => Ok(bookie_core::TableInfo {
                    schema: Some(schema.clone()),
                    name: name.clone(),
                }),
                _ => Err(DriverError::Internal(
                    "PostgreSQL returned invalid temporary table metadata".into(),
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
        self.reject_active_cursor()?;
        self.run_query_controlled(sql, params, control).await
    }

    async fn query_result_sets_params_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        self.reject_active_cursor()?;
        let (rows, messages, rows_affected) = self.run_messaged_query_controlled(sql, params, control).await?;
        Ok(QueryResultBatch::single(rows)
            .with_messages(messages)
            .with_rows_affected(rows_affected))
    }

    async fn query_result_sets_bounded_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        max_rows: usize,
        max_bytes: usize,
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        self.reject_active_cursor()?;
        let (rows, messages, rows_affected) = self
            .run_bounded_messaged_query_controlled(sql, params, max_rows, max_bytes, control)
            .await?;
        Ok(QueryResultBatch::single(rows)
            .with_messages(messages)
            .with_rows_affected(rows_affected))
    }

    async fn lexical_settings_controlled(
        &mut self,
        _control: &OperationControl,
    ) -> Result<Option<bookie_core::sql_syntax::script::LexicalSettings>, DriverError> {
        let connection = self
            .connection
            .as_ref()
            .ok_or_else(|| DriverError::Internal("the session's connection was lost".into()))?;
        crate::reported_lexical_settings(connection).map(Some)
    }

    async fn fetch_completion_columns_controlled(
        &mut self,
        schema: Option<&str>,
        table: &str,
        control: &OperationControl,
    ) -> Result<Vec<String>, DriverError> {
        if self.active_cursor.is_some() {
            return Err(DriverError::Unsupported(
                "completion metadata while a forward-only cursor is active".into(),
            ));
        }
        let params = [
            schema.map_or(Value::Null, |schema| Value::Text(schema.to_string())),
            Value::Text(table.to_string()),
        ];
        let result = self
            .run_query_controlled(COMPLETION_COLUMNS_SQL, &params, control)
            .await?;
        result
            .rows
            .iter()
            .map(|row| match row.first() {
                Some(Value::Text(name)) => Ok(name.clone()),
                _ => Err(DriverError::Internal(
                    "PostgreSQL returned an invalid completion column name".into(),
                )),
            })
            .collect()
    }

    async fn open_query_cursor_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryCursorId, DriverError> {
        if self.active_cursor.is_some() {
            return Err(DriverError::Unsupported(
                "only one forward-only cursor is supported per session".into(),
            ));
        }
        check_pre_dispatch(control)?;
        let statement = format!("{CURSOR_PREFIX}{sql}");
        let mut connection = self
            .connection
            .take()
            .ok_or_else(|| DriverError::Internal("the session's connection was lost".into()))?;
        crate::notices::discard(&mut connection);
        let (connection, result) = controlled_execute(connection, &statement, params, false, control).await;
        self.connection = connection;
        if let Err(error) = result {
            if !matches!(error, DriverError::Query { .. }) {
                self.retire_cursor_session();
            }
            return Err(position_in_cursor_query(error));
        }
        let id = QueryCursorId::new();
        self.active_cursor = Some(ActiveCursor {
            id,
            columns: Vec::new(),
            undecodable: Default::default(),
            failed: false,
            messages: self
                .connection
                .as_mut()
                .map_or_else(ServerMessages::default, crate::notices::drain),
        });
        Ok(id)
    }

    async fn fetch_query_cursor_page_controlled(
        &mut self,
        cursor_id: QueryCursorId,
        control: &OperationControl,
    ) -> Result<QueryCursorPage, DriverError> {
        self.active_cursor
            .as_ref()
            .filter(|cursor| cursor.id == cursor_id)
            .ok_or_else(|| DriverError::Unsupported("forward-only cursor is not active in this session".into()))?;
        check_pre_dispatch(control)?;
        let statement = format!("FETCH FORWARD {MAX_QUERY_CURSOR_PAGE_ROWS} FROM bookie_cursor");
        let result = self.run_cursor_query_controlled(&statement, control).await;
        let (mut page, mut messages) = match result {
            Ok((page, messages, _)) => (page, messages),
            Err(error @ DriverError::Query { .. }) if self.connection.is_some() => {
                if let Some(cursor) = self.active_cursor.as_mut() {
                    cursor.failed = true;
                }
                return Err(error);
            }
            Err(error) => {
                self.retire_cursor_session();
                return Err(error);
            }
        };
        if let Some(cursor) = self.active_cursor.as_mut() {
            messages.extend(std::mem::take(&mut cursor.messages));
            cursor.undecodable.observe(&page.rows);
        }
        if page.truncated {
            self.retire_cursor_session();
            return Ok(QueryCursorPage {
                result: page,
                has_next_page: false,
                messages,
            });
        }
        let cursor = self
            .active_cursor
            .as_mut()
            .ok_or_else(|| DriverError::Internal("the active PostgreSQL cursor disappeared during fetch".into()))?;
        if page.rows.is_empty() && !cursor.columns.is_empty() {
            page.columns.clone_from(&cursor.columns);
        } else if !page.columns.is_empty() {
            cursor.columns.clone_from(&page.columns);
        }
        let has_next_page = page.rows.len() == MAX_QUERY_CURSOR_PAGE_ROWS;
        Ok(QueryCursorPage {
            result: QueryResult {
                columns: page.columns,
                rows: page.rows,
                truncated: false,
            },
            has_next_page,
            messages,
        })
    }

    async fn close_query_cursor_controlled(
        &mut self,
        cursor_id: QueryCursorId,
        control: &OperationControl,
    ) -> Result<(), DriverError> {
        let Some(cursor) = self.active_cursor.as_ref().filter(|cursor| cursor.id == cursor_id) else {
            return Err(DriverError::Unsupported(
                "forward-only cursor is not active in this session".into(),
            ));
        };
        if cursor.failed {
            self.active_cursor = None;
            return Ok(());
        }
        check_pre_dispatch(control)?;
        let connection = self
            .connection
            .take()
            .ok_or_else(|| DriverError::Internal("the session's connection was lost".into()))?;
        let (connection, result) = controlled_execute(connection, "CLOSE bookie_cursor", &[], false, control).await;
        self.connection = connection;
        if result.is_err() {
            self.retire_cursor_session();
        } else {
            self.active_cursor = None;
        }
        result.map(|_| ())
    }

    fn is_usable(&self) -> bool {
        self.connection.is_some()
    }

    async fn close(mut self: Box<Self>) -> Result<(), DriverError> {
        let close_private_pool = self.pool_to_close.is_some();
        if let Some(mut connection) = self.connection.take() {
            if close_private_pool {
                let _ = connection.close().await;
            } else if self.discard_connection_on_close || self.open_transaction {
                connection.close_on_drop();
            }
        }
        if let Some(pool) = self.pool_to_close.take() {
            pool.close().await;
        }
        Ok(())
    }
}

impl Drop for PgSession {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.as_mut()
            && (self.discard_connection_on_close || self.open_transaction)
        {
            connection.close_on_drop();
        }
    }
}

fn transaction_effect(sql: &str) -> Option<bool> {
    let mut words = sql
        .split(|character: char| !character.is_ascii_alphabetic())
        .filter(|word| !word.is_empty());
    let first = words.next()?.to_ascii_uppercase();
    let mut second = words.next();
    if matches!(first.as_str(), "COMMIT" | "END" | "ROLLBACK" | "ABORT")
        && second.is_some_and(|word| word.eq_ignore_ascii_case("WORK") || word.eq_ignore_ascii_case("TRANSACTION"))
    {
        second = words.next();
    }
    match first.as_str() {
        "BEGIN" | "START" => Some(true),
        "COMMIT" | "END" | "ABORT" if second.is_some_and(|word| word.eq_ignore_ascii_case("AND")) => {
            Some(match words.next() {
                Some(word) if word.eq_ignore_ascii_case("CHAIN") => true,
                Some(word) if word.eq_ignore_ascii_case("NO") => {
                    !words.next().is_some_and(|word| word.eq_ignore_ascii_case("CHAIN"))
                }
                _ => true,
            })
        }
        // shortcut: unknown suffixes retire pooled sessions; use a PostgreSQL parser if this becomes a pooling cost.
        "COMMIT" | "END" | "ABORT" => Some(second.is_some()),
        "ROLLBACK" if second.is_some_and(|word| word.eq_ignore_ascii_case("TO")) => None,
        "ROLLBACK" if second.is_some_and(|word| word.eq_ignore_ascii_case("AND")) => Some(match words.next() {
            Some(word) if word.eq_ignore_ascii_case("CHAIN") => true,
            Some(word) if word.eq_ignore_ascii_case("NO") => {
                !words.next().is_some_and(|word| word.eq_ignore_ascii_case("CHAIN"))
            }
            _ => true,
        }),
        "ROLLBACK" => Some(second.is_some()),
        "PREPARE" if second.is_some_and(|word| word.eq_ignore_ascii_case("TRANSACTION")) => Some(false),
        _ => None,
    }
}

impl PgSession {
    fn track_transaction(&mut self, sql: &str) {
        if let Some(open) = transaction_effect(sql) {
            self.open_transaction = open;
        }
    }

    fn reject_active_cursor(&mut self) -> Result<(), DriverError> {
        if self.active_cursor.as_ref().is_some_and(|cursor| cursor.failed) {
            self.active_cursor = None;
        }
        if self.active_cursor.is_some() {
            return Err(DriverError::Unsupported(
                "query while a forward-only cursor is active".into(),
            ));
        }
        Ok(())
    }

    async fn run_query_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        self.run_messaged_query_controlled(sql, params, control)
            .await
            .map(|(rows, _, _)| rows)
    }

    async fn run_copy_in(
        &mut self,
        parts: &bookie_core::sql_lex::CopyIn<'_>,
        control: &OperationControl,
    ) -> MessagedResult {
        let mut connection = self
            .connection
            .take()
            .ok_or_else(|| DriverError::Internal("the session's connection was lost".into()))?;
        let cancel_token = connection.cancel_token();
        let result = run_server_cancellable(
            crate::copy_in::run(&mut connection, parts),
            request_cancellation(cancel_token),
            confirms_cancellation,
            control,
        )
        .await;
        if !result.as_ref().err().is_some_and(DriverError::is_disconnect) {
            self.connection = Some(connection);
        }
        result.map(|copied| {
            (
                crate::copy_in::empty_result(),
                bookie_core::ServerMessages::default(),
                Some(copied),
            )
        })
    }

    async fn run_messaged_query_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> MessagedResult {
        check_pre_dispatch(control)?;
        if let Some(parts) = crate::copy_in::parse(sql)? {
            return self.run_copy_in(&parts, control).await;
        }
        let connection = self
            .connection
            .take()
            .ok_or_else(|| DriverError::Internal("the session's connection was lost".into()))?;
        let (connection, result) = controlled_query_with_messages(connection, sql, params, true, true, control).await;
        self.connection = connection;
        if self.pool_to_close.is_none() && result.is_err() {
            self.discard_connection_on_close = true;
        }
        if result.is_ok() {
            self.track_transaction(sql);
        }
        if result.as_ref().err().is_some_and(DriverError::is_disconnect) {
            // A lost backend also loses session-local state. Do not let the
            // single-slot pool silently replace it and masquerade as the same
            // session on the next statement.
            self.connection = None;
        }
        result
    }

    async fn run_bounded_messaged_query_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        max_rows: usize,
        max_bytes: usize,
        control: &OperationControl,
    ) -> MessagedResult {
        check_pre_dispatch(control)?;
        if crate::copy_in::parse(sql)?.is_some() {
            return Err(DriverError::Unsupported("bounded COPY".into()));
        }
        let mut connection = self
            .connection
            .take()
            .ok_or_else(|| DriverError::Internal("the session's connection was lost".into()))?;
        let cancel_token = connection.cancel_token();
        let stop = Some(crate::query::QueryStop {
            cancel_token: cancel_token.clone(),
        });
        crate::notices::discard(&mut connection);
        let result = run_server_cancellable(
            async {
                let (rows, rows_affected) =
                    crate::query::query_connection_bounded(&mut connection, sql, params, stop, max_rows, max_bytes)
                        .await?;
                Ok((rows, crate::notices::drain(&mut connection), rows_affected))
            },
            request_cancellation(cancel_token),
            confirms_cancellation,
            control,
        )
        .await;
        let (connection, result) = crate::finish_connection(connection, result).await;
        self.connection = connection;
        if self.pool_to_close.is_none() && (result.is_err() || result.as_ref().is_ok_and(|(rows, _, _)| rows.truncated))
        {
            self.discard_connection_on_close = true;
        }
        if result.is_ok() {
            self.track_transaction(sql);
        }
        result
    }

    async fn run_cursor_query_controlled(&mut self, sql: &str, control: &OperationControl) -> MessagedResult {
        let connection = self
            .connection
            .take()
            .ok_or_else(|| DriverError::Internal("the session's connection was lost".into()))?;
        let (connection, result) = controlled_query_with_messages(connection, sql, &[], false, false, control).await;
        self.connection = connection;
        if self.pool_to_close.is_none() && result.is_err() {
            self.discard_connection_on_close = true;
        }
        result
    }

    fn retire_cursor_session(&mut self) {
        self.connection = None;
        self.active_cursor = None;
    }
}

const CURSOR_PREFIX: &str = "DECLARE bookie_cursor NO SCROLL CURSOR FOR ";
const COMPLETION_COLUMNS_SQL: &str = "SELECT a.attname::text \
    FROM pg_catalog.pg_attribute AS a \
    WHERE a.attrelid = pg_catalog.to_regclass(CASE WHEN $1::text IS NULL \
        THEN pg_catalog.quote_ident($2::text) \
        ELSE pg_catalog.format('%I.%I', $1::text, $2::text) END) \
      AND a.attnum > 0 \
      AND NOT a.attisdropped \
    ORDER BY a.attnum";

fn position_in_cursor_query(error: DriverError) -> DriverError {
    let DriverError::Query {
        message,
        sqlstate,
        position,
        hint,
    } = error
    else {
        return error;
    };
    let prefix = CURSOR_PREFIX.chars().count();
    DriverError::Query {
        message,
        sqlstate,
        hint,
        position: position
            .and_then(|position| position.checked_sub(prefix))
            .filter(|position| *position > 0),
    }
}

#[cfg(test)]
mod tests {
    use bookie_core::DriverError;

    use super::{CURSOR_PREFIX, position_in_cursor_query, transaction_effect};

    #[test]
    fn transaction_control_statements_open_and_close_the_tracked_transaction() {
        for sql in [
            "BEGIN",
            "begin read only",
            "START TRANSACTION ISOLATION LEVEL SERIALIZABLE",
        ] {
            assert_eq!(transaction_effect(sql), Some(true), "{sql}");
        }
        for sql in [
            "COMMIT",
            "COMMIT AND NO CHAIN",
            "rollback",
            "END",
            "ABORT",
            "PREPARE TRANSACTION 'x'",
            "ROLLBACK AND NO CHAIN",
        ] {
            assert_eq!(transaction_effect(sql), Some(false), "{sql}");
        }
        for sql in ["ROLLBACK TO SAVEPOINT a", "SELECT 1", "PREPARE q AS SELECT 1", ""] {
            assert_eq!(transaction_effect(sql), None, "{sql}");
        }
        for sql in [
            "COMMIT AND CHAIN",
            "END TRANSACTION AND CHAIN",
            "ROLLBACK WORK AND CHAIN",
            "ABORT AND CHAIN",
            "COMMIT /* comment */ AND CHAIN",
            "COMMIT AND missing-token",
        ] {
            assert_eq!(transaction_effect(sql), Some(true), "{sql}");
        }
    }

    fn query_error(position: Option<usize>) -> DriverError {
        DriverError::Query {
            message: "column \"nope\" does not exist".into(),
            sqlstate: Some("42703".into()),
            position,
            hint: Some("try another column".into()),
        }
    }

    #[test]
    fn an_error_position_points_into_the_users_statement() {
        let prefix = CURSOR_PREFIX.chars().count();
        let shifted = position_in_cursor_query(query_error(Some(prefix + 8)));
        assert!(
            matches!(shifted, DriverError::Query { position: Some(8), .. }),
            "{shifted:?}"
        );
    }

    #[test]
    fn cursor_position_rewrite_preserves_query_message_and_sqlstate() {
        let shifted = position_in_cursor_query(query_error(Some(CURSOR_PREFIX.chars().count() + 8)));
        assert!(
            matches!(shifted, DriverError::Query { ref message, ref sqlstate, position: Some(8), ref hint }
            if message == "column \"nope\" does not exist" && sqlstate.as_deref() == Some("42703") && hint.as_deref() == Some("try another column"))
        );
    }

    #[test]
    fn a_position_inside_the_cursor_prefix_is_dropped() {
        let dropped = position_in_cursor_query(query_error(Some(3)));
        assert!(
            matches!(dropped, DriverError::Query { position: None, .. }),
            "{dropped:?}"
        );
        let other = position_in_cursor_query(DriverError::Disconnected);
        assert!(matches!(other, DriverError::Disconnected));
    }
}
