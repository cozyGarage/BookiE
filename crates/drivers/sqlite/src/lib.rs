use std::collections::HashMap;
use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use sqlparser::ast::{Query, SetExpr, TableFactor, TableWithJoins};
use sqlparser::dialect::SQLiteDialect;
use sqlparser::parser::Parser;
use sqlx::pool::PoolConnection;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions, SqliteRow};
use sqlx::{
    Column, Executor as SqlxExecutor, Pool, Row, SqlSafeStr, Sqlite, SqliteConnection as SqlxSqliteConnection,
    Statement as SqlxStatement, TypeInfo, ValueRef,
};

use futures::stream::StreamExt;

use bookie_core::{
    CatalogObject, CatalogObjectKind, ColumnInfo, ConnectOptions, Connection, DatabaseDriver, DriverError,
    DriverValueInputCapabilities, ExecResult, ForeignKeyInfo, InboundForeignKeyInfo, IndexInfo, MAX_QUERY_ROWS,
    OperationControl, QueryResult, QueryResultBudget, QueryRows, TableInfo, Value, check_pre_dispatch,
    run_controlled_setup, run_server_cancellable,
};

mod browse;
mod drop_guard;
mod interrupt;
mod session;
mod transaction;
mod values;

use interrupt::InterruptHandle;
use values::*;

pub struct SqliteDriver;

#[async_trait]
impl DatabaseDriver for SqliteDriver {
    fn catalog_object_kinds(&self) -> &'static [CatalogObjectKind] {
        &[CatalogObjectKind::Trigger]
    }

    fn returns_at_most_one_result_set(&self) -> bool {
        true
    }

    fn value_input_capabilities(&self) -> DriverValueInputCapabilities {
        DriverValueInputCapabilities {
            numeric_affinity_input: true,
            heterogeneous_cell_values: true,
            preserve_temporal_text: true,
            ..DriverValueInputCapabilities::default()
        }
    }

    fn id(&self) -> &'static str {
        "sqlite"
    }

    fn supports_value_search(&self) -> bool {
        true
    }
    fn supports_reverse_keyset(&self) -> bool {
        true
    }

    fn import_upsert(&self) -> bookie_core::ImportUpsertStyle {
        bookie_core::ImportUpsertStyle::OnConflict
    }

    fn display_name(&self) -> &'static str {
        "SQLite"
    }

    fn default_port(&self) -> u16 {
        0
    }

    fn default_database(&self) -> &'static str {
        ""
    }

    fn default_username(&self) -> &'static str {
        ""
    }

    fn is_file_based(&self) -> bool {
        true
    }

    fn ddl_is_transactional(&self) -> bool {
        true
    }

    fn supports_interactive_transactions(&self) -> bool {
        true
    }

    fn supports_interactive_transactions_for_database(&self, database: &str) -> bool {
        !database.is_empty() && database != ":memory:"
    }

    fn supports_index_metadata(&self) -> bool {
        true
    }

    fn supports_foreign_key_metadata(&self) -> bool {
        true
    }

    fn supports_explicit_auto_increment_values(&self) -> bool {
        true
    }

    async fn connect(&self, opts: ConnectOptions) -> Result<Box<dyn Connection>, DriverError> {
        opts.tls.reject_unsupported_fingerprint()?;
        let in_memory = opts.database.is_empty() || opts.database == ":memory:";
        let base = if in_memory {
            SqliteConnectOptions::from_str("sqlite::memory:").map_err(map_sqlx_error)?
        } else {
            let path = std::path::Path::new(&opts.database);
            if !path.exists() {
                return Err(DriverError::DatabaseFileNotFound(opts.database.clone()));
            }
            SqliteConnectOptions::new().filename(&opts.database)
        };
        let connect_opts = base
            .create_if_missing(false)
            .read_only(opts.read_only && !in_memory)
            .statement_cache_capacity(0);
        let session_options = (!in_memory).then(|| connect_opts.clone());
        let attached_databases = opts.attached_databases.clone();
        let attached_for_pool = attached_databases.clone();
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .acquire_timeout(Duration::from_secs(5))
            .before_acquire(|conn, _| {
                Box::pin(async move {
                    let _ = sqlx::query("SELECT count(*) FROM sqlite_master")
                        .execute(&mut *conn)
                        .await;
                    Ok(true)
                })
            })
            .after_connect(move |conn, _| {
                let attached = attached_for_pool.clone();
                Box::pin(async move {
                    attach_databases_to_connection(conn, &attached).await?;
                    Ok(())
                })
            })
            .connect_with(connect_opts)
            .await
            .map_err(map_sqlx_error)?;
        Ok(Box::new(SqliteConnection {
            pool,
            session_options,
            attached_databases,
        }))
    }
}

pub(crate) async fn attach_databases_to_connection(
    conn: &mut SqlxSqliteConnection,
    attached: &[bookie_core::AttachedDatabase],
) -> Result<(), sqlx::Error> {
    for db in attached {
        let expanded = expand_tilde(&db.path);
        if std::path::Path::new(&expanded).exists() {
            let sql = format!(
                "ATTACH DATABASE '{}' AS {}",
                expanded.replace('\'', "''"),
                quote_ident(&db.name)
            );
            sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&mut *conn).await?;
        }
    }
    Ok(())
}

fn expand_tilde(path: &str) -> String {
    if path == "~" {
        return std::env::var("HOME").unwrap_or_else(|_| "~".into());
    }
    if let Some(rest) = path.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
    {
        return format!("{home}/{rest}");
    }
    path.to_string()
}

struct SqliteConnection {
    pool: Pool<Sqlite>,
    session_options: Option<SqliteConnectOptions>,
    attached_databases: Vec<bookie_core::AttachedDatabase>,
}

// `foreign_key_list.to` is NULL when a key references the parent's primary key implicitly.
impl SqliteConnection {
    async fn primary_key_columns(
        connection: &mut SqlxSqliteConnection,
        schema: &str,
        table: &str,
    ) -> Result<Vec<String>, DriverError> {
        refresh_schema(connection, schema).await?;
        let sql = format!("PRAGMA {}.table_info({})", quote_ident(schema), quote_ident(table));
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_all(&mut *connection)
            .await
            .map_err(map_sqlx_error)?;
        let mut columns = rows
            .into_iter()
            .filter_map(|row| {
                let ordinal = row.try_get::<i64, _>(5).ok()?;
                if ordinal == 0 {
                    return None;
                }
                Some((ordinal, row.try_get::<String, _>(1).ok()?))
            })
            .collect::<Vec<_>>();
        columns.sort_unstable_by_key(|(ordinal, _)| *ordinal);
        Ok(columns.into_iter().map(|(_, name)| name).collect())
    }

    async fn collect_schema_objects(
        &self,
        connection: &mut SqlxSqliteConnection,
        obj_type: &str,
    ) -> Result<Vec<TableInfo>, DriverError> {
        let mut objects = query_schema_objects(connection, None, "main", obj_type).await?;
        let attached: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_database_list WHERE name NOT IN ('main', 'temp') ORDER BY seq")
                .fetch_all(&mut *connection)
                .await
                .map_err(map_sqlx_error)?;
        for schema in attached {
            let mut more = query_schema_objects(connection, Some(&schema), &schema, obj_type).await?;
            objects.append(&mut more);
        }
        Ok(objects)
    }

    async fn collect_schema_objects_bounded(
        &self,
        connection: &mut SqlxSqliteConnection,
        obj_type: &str,
        excluded_schemas: &[String],
        included_schema: Option<&str>,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        let attached: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_database_list WHERE name NOT IN ('main', 'temp') ORDER BY seq")
                .fetch_all(&mut *connection)
                .await
                .map_err(map_sqlx_error)?;
        let schemas = std::iter::once(("main".to_string(), None))
            .chain(attached.into_iter().map(|schema| (schema.clone(), Some(schema))));
        let mut objects = Vec::new();
        for (schema, label) in schemas {
            if excluded_schemas.contains(&schema) || included_schema.is_some_and(|wanted| wanted != schema.as_str()) {
                continue;
            }
            let remaining = bookie_core::CATALOG_OBJECT_LIMIT + 1 - objects.len();
            objects.extend(
                query_schema_objects_bounded(connection, label.as_deref(), &schema, obj_type, remaining).await?,
            );
            if objects.len() > bookie_core::CATALOG_OBJECT_LIMIT {
                break;
            }
        }
        Ok(bookie_core::CatalogListing::from_lookahead(
            objects,
            bookie_core::CATALOG_OBJECT_LIMIT,
        ))
    }
}

async fn query_schema_objects(
    connection: &mut SqlxSqliteConnection,
    schema_label: Option<&str>,
    schema_name: &str,
    obj_type: &str,
) -> Result<Vec<TableInfo>, DriverError> {
    let sql = format!(
        "SELECT name FROM {}.sqlite_master WHERE type = '{}' AND substr(name, 1, 7) <> 'sqlite_' ORDER BY name",
        quote_ident(schema_name),
        obj_type
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .fetch_all(connection)
        .await
        .map_err(map_sqlx_error)?;
    Ok(rows
        .into_iter()
        .map(|r| TableInfo {
            schema: schema_label.map(ToString::to_string),
            name: r.get::<String, _>(0),
        })
        .collect())
}

async fn query_schema_objects_bounded(
    connection: &mut SqlxSqliteConnection,
    schema_label: Option<&str>,
    schema_name: &str,
    obj_type: &str,
    limit: usize,
) -> Result<Vec<TableInfo>, DriverError> {
    let sql = format!(
        "SELECT name FROM {}.sqlite_master WHERE type = '{}' AND substr(name, 1, 7) <> 'sqlite_' ORDER BY name LIMIT {}",
        quote_ident(schema_name),
        obj_type,
        limit
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .fetch_all(connection)
        .await
        .map_err(map_sqlx_error)?;
    Ok(rows
        .into_iter()
        .map(|row| TableInfo {
            schema: schema_label.map(ToString::to_string),
            name: row.get::<String, _>(0),
        })
        .collect())
}

#[async_trait]
impl Connection for SqliteConnection {
    async fn list_databases(&self) -> Result<Vec<String>, DriverError> {
        let mut connection = self.pool.acquire().await.map_err(map_sqlx_error)?;
        let rows: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_database_list WHERE name <> 'temp' ORDER BY seq")
                .fetch_all(&mut *connection)
                .await
                .map_err(map_sqlx_error)?;
        Ok(rows)
    }

    async fn list_databases_bounded_controlled(
        &self,
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<String>, DriverError> {
        bookie_core::run_controlled(
            async {
                let mut connection = self.pool.acquire().await.map_err(map_sqlx_error)?;
                let rows: Vec<String> = sqlx::query_scalar(
                    "SELECT name FROM pragma_database_list WHERE name <> 'temp' ORDER BY seq LIMIT ?",
                )
                .bind((bookie_core::CATALOG_OBJECT_LIMIT + 1) as i64)
                .fetch_all(&mut *connection)
                .await
                .map_err(map_sqlx_error)?;
                Ok(bookie_core::CatalogListing::from_lookahead(
                    rows,
                    bookie_core::CATALOG_OBJECT_LIMIT,
                ))
            },
            control,
        )
        .await
    }

    async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError> {
        let mut connection = self.pool.acquire().await.map_err(map_sqlx_error)?;
        self.collect_schema_objects(&mut connection, "table").await
    }

    async fn list_tables_bounded_controlled(
        &self,
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        self.list_tables_excluding_bounded_controlled(&[], control).await
    }

    async fn list_tables_for_schema_bounded_controlled(
        &self,
        schema: &str,
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        let schema = schema.to_string();
        bookie_core::run_controlled(
            async {
                let mut connection = self.pool.acquire().await.map_err(map_sqlx_error)?;
                self.collect_schema_objects_bounded(&mut connection, "table", &[], Some(&schema))
                    .await
            },
            control,
        )
        .await
    }

    async fn list_tables_excluding_bounded_controlled(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        let schemas = schemas.to_vec();
        bookie_core::run_controlled(
            async {
                let mut connection = self.pool.acquire().await.map_err(map_sqlx_error)?;
                self.collect_schema_objects_bounded(&mut connection, "table", &schemas, None)
                    .await
            },
            control,
        )
        .await
    }

    async fn list_views(&self) -> Result<Vec<TableInfo>, DriverError> {
        let mut connection = self.pool.acquire().await.map_err(map_sqlx_error)?;
        self.collect_schema_objects(&mut connection, "view").await
    }

    async fn list_views_excluding_bounded_controlled(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        let schemas = schemas.to_vec();
        bookie_core::run_controlled(
            async {
                let mut connection = self.pool.acquire().await.map_err(map_sqlx_error)?;
                self.collect_schema_objects_bounded(&mut connection, "view", &schemas, None)
                    .await
            },
            control,
        )
        .await
    }

    async fn list_objects(
        &self,
        kind: CatalogObjectKind,
        schema: Option<&str>,
    ) -> Result<Vec<CatalogObject>, DriverError> {
        if kind != CatalogObjectKind::Trigger {
            return Err(DriverError::Unsupported(format!("listing {} objects", kind.as_str())));
        }
        let schema = schema.unwrap_or("main");
        let catalog = bookie_core::sql_dialect::quote_ident("sqlite", schema);
        let limit = i64::try_from(bookie_core::CATALOG_OBJECT_LIMIT).unwrap_or(i64::MAX);
        let mut connection = self.pool.acquire().await.map_err(map_sqlx_error)?;
        let rows: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT name, 'on ' || tbl_name FROM {catalog}.sqlite_master WHERE type = 'trigger' ORDER BY name LIMIT ?"
        )))
        .bind(limit)
        .fetch_all(&mut *connection)
        .await
        .map_err(map_sqlx_error)?;
        Ok(rows
            .into_iter()
            .map(|(name, detail)| CatalogObject {
                kind,
                schema: Some(schema.to_owned()),
                name,
                detail: Some(detail),
            })
            .collect())
    }

    async fn trigger_definition(
        &self,
        schema: Option<&str>,
        table: &str,
        name: &str,
    ) -> Result<Option<String>, DriverError> {
        let catalog = bookie_core::sql_dialect::quote_ident("sqlite", schema.unwrap_or("main"));
        let mut connection = self.pool.acquire().await.map_err(map_sqlx_error)?;
        let definition: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT sql FROM {catalog}.sqlite_master WHERE type = 'trigger' AND tbl_name = ? AND name = ?"
        )))
        .bind(table)
        .bind(name)
        .fetch_optional(&mut *connection)
        .await
        .map_err(map_sqlx_error)?;
        Ok(definition.map(|text| bookie_core::cap_definition_marked(&text)))
    }

    async fn view_definition(&self, schema: Option<&str>, name: &str) -> Result<Option<String>, DriverError> {
        let catalog = bookie_core::sql_dialect::quote_ident("sqlite", schema.unwrap_or("main"));
        let mut connection = self.pool.acquire().await.map_err(map_sqlx_error)?;
        let definition: Option<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT sql FROM {catalog}.sqlite_master WHERE type = 'view' AND name = ?"
        )))
        .bind(name)
        .fetch_optional(&mut *connection)
        .await
        .map_err(map_sqlx_error)?;
        Ok(definition.map(|text| bookie_core::cap_definition_marked(&text)))
    }

    async fn fetch_columns(&self, schema: Option<&str>, table: &str) -> Result<Vec<ColumnInfo>, DriverError> {
        // PRAGMA table_xinfo includes the `hidden` column which we use
        // to detect virtual / generated columns. Falls back to
        // table_info on older SQLite (< 3.37) — both have the same
        // first 6 columns: cid, name, type, notnull, dflt_value, pk.
        let target_schema = schema.unwrap_or("main");
        let mut connection = self.pool.acquire().await.map_err(map_sqlx_error)?;
        refresh_schema(&mut connection, target_schema).await?;
        let sql = format!(
            "PRAGMA {}.table_xinfo({})",
            quote_ident(target_schema),
            quote_ident(table)
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_all(&mut *connection)
            .await
            .map_err(map_sqlx_error)?;

        // AUTOINCREMENT detection: `sqlite_sequence` is the canonical
        // signal. SQLite creates a row in that table for every table
        // declared with AUTOINCREMENT and updates it on each insert.
        // The query may fail (table doesn't exist when no AUTOINCREMENT
        // table has ever existed in the database); we treat any error
        // as "not autoincrement" rather than propagating.
        //
        // The previous implementation substring-matched the CREATE
        // TABLE DDL for "AUTOINCREMENT", which mis-flagged columns
        // whose names contained that token, comments mentioning the
        // keyword, or unrelated parts of the schema.
        let seq_sql = format!(
            "SELECT name FROM {}.sqlite_sequence WHERE name = ?",
            quote_ident(target_schema)
        );
        let table_has_autoincrement = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(seq_sql))
            .bind(table)
            .fetch_optional(&mut *connection)
            .await
            .ok()
            .flatten()
            .is_some();

        // Single-column PK detection: only a single-column INTEGER PK
        // is a rowid alias and auto-fills. Composite PKs (each member
        // reports `pk > 0`) never auto-increment, even if a member is
        // INTEGER.
        let pk_count = rows.iter().filter(|r| r.get::<i64, _>(5) > 0).count();
        let single_col_pk = pk_count == 1;

        Ok(rows
            .into_iter()
            .map(|r| {
                let name: String = r.get(1);
                let data_type: String = r.get(2);
                let primary_key = r.get::<i64, _>(5) > 0;
                let dflt: Option<String> = r.try_get::<Option<String>, _>(4).unwrap_or(None);
                let hidden: i64 = r.try_get::<i64, _>(6).unwrap_or(0);
                // hidden=2 → STORED generated; hidden=3 → VIRTUAL generated.
                let is_generated = hidden == 2 || hidden == 3;
                let is_int_type = data_type.eq_ignore_ascii_case("INTEGER");
                // INTEGER PRIMARY KEY (with or without AUTOINCREMENT)
                // is a rowid alias that auto-fills on insert when no
                // explicit default is set. The strict AUTOINCREMENT
                // form additionally guarantees monotonic ids via
                // sqlite_sequence; both behave the same to the inline-
                // insert UI.
                let is_auto_increment =
                    primary_key && is_int_type && single_col_pk && (table_has_autoincrement || dflt.is_none());
                ColumnInfo {
                    name,
                    data_type,
                    nullable: r.get::<i64, _>(3) == 0,
                    primary_key,
                    is_auto_increment,
                    default_value: dflt,
                    is_generated,
                    comment: None,
                    collation: None,
                    ddl_data_type: None,
                    enum_type: None,
                    domain_type: None,
                }
            })
            .collect())
    }

    async fn fetch_rows(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
    ) -> Result<QueryResult, DriverError> {
        let mut connection = self.pool.acquire().await.map_err(map_sqlx_error)?;
        browse::fetch_offset_page(&mut connection, schema, table, offset, limit, limit as usize).await
    }

    async fn fetch_rows_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        let mut connection = acquire_controlled(&self.pool, control).await?;
        let handle = InterruptHandle::of(&mut connection).await?;
        let result = run_server_cancellable(
            browse::fetch_offset_page(&mut connection, schema, table, offset, limit, MAX_QUERY_ROWS),
            request_interrupt(&handle),
            confirms_cancellation,
            control,
        )
        .await;
        release_connection(connection, &result).await;
        result
    }

    async fn query(&self, sql: &str) -> Result<QueryResult, DriverError> {
        let mut connection = self.pool.acquire().await.map_err(map_sqlx_error)?;
        stream_into_result(&mut connection, sql, MAX_QUERY_ROWS).await
    }

    async fn query_params(&self, sql: &str, params: &[Value]) -> Result<QueryResult, DriverError> {
        let mut connection = self.pool.acquire().await.map_err(map_sqlx_error)?;
        params_into_result(&mut connection, sql, params, MAX_QUERY_ROWS).await
    }

    async fn query_controlled(&self, sql: &str, control: &OperationControl) -> Result<QueryResult, DriverError> {
        self.query_params_controlled(sql, &[], control).await
    }

    async fn open_session(&self) -> Result<Box<dyn bookie_core::Session>, DriverError> {
        match &self.session_options {
            Some(options) => session::open(options, &self.attached_databases).await,
            None => Err(DriverError::Unsupported(
                "dedicated sessions on an in-memory database, which each connection sees separately".into(),
            )),
        }
    }

    async fn query_params_controlled(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        let mut connection = acquire_controlled(&self.pool, control).await?;
        let handle = InterruptHandle::of(&mut connection).await?;
        let result = run_server_cancellable(
            params_into_result(&mut connection, sql, params, MAX_QUERY_ROWS),
            request_interrupt(&handle),
            confirms_cancellation,
            control,
        )
        .await;
        release_connection(connection, &result).await;
        result
    }

    async fn query_result_sets_controlled(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<bookie_core::QueryResultBatch, DriverError> {
        if !params.is_empty() {
            let result = self.query_params_controlled(sql, params, control).await?;
            return Ok(bookie_core::QueryResultBatch::single(result));
        }
        let mut connection = acquire_controlled(&self.pool, control).await?;
        let handle = InterruptHandle::of(&mut connection).await?;
        let counted = run_server_cancellable(
            stream_counted(&mut connection, sql, MAX_QUERY_ROWS),
            request_interrupt(&handle),
            confirms_cancellation,
            control,
        )
        .await;
        release_connection(connection, &counted).await;
        let (result, changed) = counted?;
        Ok(bookie_core::QueryResultBatch::single(result).with_rows_affected(changed))
    }

    async fn query_result_sets_bounded_controlled(
        &self,
        sql: &str,
        params: &[Value],
        max_rows: usize,
        max_bytes: usize,
        control: &OperationControl,
    ) -> Result<bookie_core::QueryResultBatch, DriverError> {
        let mut connection = acquire_controlled(&self.pool, control).await?;
        let handle = InterruptHandle::of(&mut connection).await?;
        let result = run_server_cancellable(
            params_into_result_bounded(&mut connection, sql, params, max_rows, max_bytes),
            request_interrupt(&handle),
            confirms_cancellation,
            control,
        )
        .await;
        release_connection(connection, &result).await;
        result.map(bookie_core::QueryResultBatch::single)
    }

    async fn execute(&self, sql: &str) -> Result<ExecResult, DriverError> {
        self.execute_params(sql, &[]).await
    }

    async fn execute_params(&self, sql: &str, params: &[Value]) -> Result<ExecResult, DriverError> {
        let mut connection = self.pool.acquire().await.map_err(map_sqlx_error)?;
        execute_on(&mut connection, sql, params).await
    }

    async fn execute_controlled(&self, sql: &str, control: &OperationControl) -> Result<ExecResult, DriverError> {
        self.execute_params_controlled(sql, &[], control).await
    }

    async fn execute_params_controlled(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<ExecResult, DriverError> {
        let mut connection = acquire_controlled(&self.pool, control).await?;
        let handle = InterruptHandle::of(&mut connection).await?;
        let result = run_server_cancellable(
            execute_on(&mut connection, sql, params),
            request_interrupt(&handle),
            confirms_cancellation,
            control,
        )
        .await;
        release_connection(connection, &result).await;
        result
    }

    fn supports_server_cancellation(&self) -> bool {
        true
    }

    async fn execute_in_transaction(&self, statements: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError> {
        self.execute_in_transaction_checked(statements, &[]).await
    }

    async fn execute_in_transaction_checked(
        &self,
        statements: &[(String, Vec<Value>)],
        expect_one: &[usize],
    ) -> Result<Vec<u64>, DriverError> {
        transaction::execute_in_transaction_checked(&self.pool, statements, expect_one).await
    }

    async fn execute_in_transaction_controlled(
        &self,
        statements: &[(String, Vec<Value>)],
        control: &OperationControl,
    ) -> Result<Vec<u64>, DriverError> {
        self.execute_in_transaction_checked_controlled(statements, &[], control)
            .await
    }

    async fn execute_in_transaction_checked_controlled(
        &self,
        statements: &[(String, Vec<Value>)],
        expect_one: &[usize],
        control: &OperationControl,
    ) -> Result<Vec<u64>, DriverError> {
        let mut connection = acquire_controlled(&self.pool, control).await?;
        let handle = InterruptHandle::of(&mut connection).await?;
        let result = run_server_cancellable(
            transaction::execute_in_transaction_on(&mut connection, statements, expect_one, &|| {
                control.cancellation_token().is_cancelled()
            }),
            request_interrupt(&handle),
            confirms_cancellation,
            control,
        )
        .await;
        drop(handle);
        let result = settle_stopped_transaction(&mut connection, result).await;
        release_connection(connection, &result).await;
        result
    }

    async fn fetch_indexes(&self, schema: Option<&str>, table: &str) -> Result<Vec<IndexInfo>, DriverError> {
        // SQLite catalog access is via PRAGMAs — they're scoped to the
        // current database file (no schema parameter needed). For each
        // entry from index_list we issue an index_info to get column
        // ordering. PK index doesn't always show up in index_list (a
        // bare INTEGER PRIMARY KEY uses the rowid alias, no real
        // index), so we synthesise one from table_info if missing.
        let target_schema = schema.unwrap_or("main");
        let mut connection = self.pool.acquire().await.map_err(map_sqlx_error)?;
        refresh_schema(&mut connection, target_schema).await?;
        let sql = format!(
            "PRAGMA {}.index_list({})",
            quote_ident(target_schema),
            quote_ident(table)
        );
        let list = sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_all(&mut *connection)
            .await
            .map_err(map_sqlx_error)?;
        let mut out: Vec<IndexInfo> = Vec::with_capacity(list.len());
        let mut saw_primary = false;
        for r in list {
            let name: String = r.try_get(1).map_err(map_sqlx_error)?;
            let unique: i64 = r.try_get(2).unwrap_or(0);
            let origin: String = r.try_get(3).unwrap_or_default();
            let primary = origin == "pk";
            saw_primary |= primary;
            let keys = index_keys(&mut connection, target_schema, &name).await?;
            out.push(IndexInfo {
                constraint: None,
                name,
                has_expression_key: keys.iter().any(Option::is_none),
                using_clause: None,
                columns: keys
                    .into_iter()
                    .map(|key| key.unwrap_or_else(|| "(expression)".into()))
                    .collect(),
                unique: unique == 1,
                primary,
                predicate: None,
            });
        }
        if !saw_primary {
            // Synthesise the implicit PK index from PRAGMA table_info
            // so the UI can render PK columns even when SQLite chose
            // the rowid-alias path.
            let pk_cols = Self::primary_key_columns(&mut connection, target_schema, table).await?;
            if !pk_cols.is_empty() {
                out.push(IndexInfo {
                    constraint: None,
                    name: "PRIMARY".into(),
                    columns: pk_cols,
                    unique: true,
                    primary: true,
                    predicate: None,
                    has_expression_key: false,
                    using_clause: None,
                });
            }
        }
        Ok(out)
    }

    async fn fetch_foreign_keys(&self, schema: Option<&str>, table: &str) -> Result<Vec<ForeignKeyInfo>, DriverError> {
        // PRAGMA foreign_key_list returns one row per (constraint, ordinal)
        // grouped by the synthetic `id` field. Constraint names aren't
        // stored by SQLite, so we synthesise "fk_{table}_{id}" — stable
        // across re-runs of the same schema. Group by id and build
        // ForeignKeyInfo.
        let target_schema = schema.unwrap_or("main");
        let mut connection = self.pool.acquire().await.map_err(map_sqlx_error)?;
        refresh_schema(&mut connection, target_schema).await?;
        let sql = format!(
            "PRAGMA {}.foreign_key_list({})",
            quote_ident(target_schema),
            quote_ident(table)
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_all(&mut *connection)
            .await
            .map_err(map_sqlx_error)?;
        let mut by_id: std::collections::BTreeMap<i64, ForeignKeyInfo> = std::collections::BTreeMap::new();
        for r in rows {
            let id: i64 = r.try_get(0).unwrap_or(0);
            let ref_table: String = r.try_get(2).unwrap_or_default();
            let from_col: String = r.try_get(3).unwrap_or_default();
            let to_col: String = r.try_get::<Option<String>, _>(4).ok().flatten().unwrap_or_default();
            let on_update: String = r.try_get(5).unwrap_or_default();
            let on_delete: String = r.try_get(6).unwrap_or_default();
            let entry = by_id.entry(id).or_insert_with(|| ForeignKeyInfo {
                name: format!("fk_{table}_{id}"),
                columns: Vec::new(),
                ref_schema: schema.map(ToString::to_string),
                ref_table,
                ref_columns: Vec::new(),
                on_delete: Some(on_delete.clone()).filter(|s| !s.is_empty() && s != "NO ACTION"),
                on_update: Some(on_update.clone()).filter(|s| !s.is_empty() && s != "NO ACTION"),
            });
            entry.columns.push(from_col);
            entry.ref_columns.push(to_col);
        }
        let mut keys: Vec<ForeignKeyInfo> = by_id.into_values().collect();
        for key in &mut keys {
            if key.ref_columns.iter().all(String::is_empty) {
                key.ref_columns = Self::primary_key_columns(&mut connection, target_schema, &key.ref_table).await?;
            }
        }
        Ok(keys)
    }

    async fn fetch_inbound_foreign_keys(
        &self,
        schema: Option<&str>,
        table: &str,
    ) -> Result<Vec<InboundForeignKeyInfo>, DriverError> {
        let target_schema = schema.unwrap_or("main");
        let tables = self.list_tables().await?;
        let mut inbound = Vec::new();
        for t in tables {
            let source_schema = t.schema.as_deref().unwrap_or("main");
            if !source_schema.eq_ignore_ascii_case(target_schema) {
                continue;
            }
            let fks = self.fetch_foreign_keys(Some(source_schema), &t.name).await?;
            for fk in fks {
                if fk.ref_table.eq_ignore_ascii_case(table) {
                    inbound.push(InboundForeignKeyInfo {
                        name: fk.name,
                        source_schema: t.schema.clone(),
                        source_table: t.name.clone(),
                        source_columns: fk.columns,
                        target_columns: fk.ref_columns,
                    });
                }
            }
        }
        Ok(inbound)
    }

    async fn ping(&self) -> Result<(), DriverError> {
        sqlx::query("SELECT 1")
            .execute(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        Ok(())
    }

    async fn begin(&self) -> Result<Box<dyn bookie_core::Transaction>, DriverError> {
        let tx = self.pool.begin().await.map_err(map_sqlx_error)?;
        Ok(Box::new(SqliteTransaction { tx: Some(tx) }))
    }

    async fn server_version(&self) -> Result<Option<String>, DriverError> {
        let row = sqlx::query("SELECT sqlite_version()")
            .fetch_one(&self.pool)
            .await
            .map_err(map_sqlx_error)?;
        let v: String = row.try_get(0).unwrap_or_default();
        Ok(Some(format!("SQLite {v}")))
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        self.pool.close().await;
        Ok(())
    }
}

struct SqliteTransaction {
    tx: Option<sqlx::Transaction<'static, Sqlite>>,
}

impl Drop for SqliteTransaction {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(transaction::rollback_transaction(tx));
        }
    }
}

impl SqliteTransaction {
    fn open(&mut self) -> Result<&mut sqlx::Transaction<'static, Sqlite>, DriverError> {
        self.tx
            .as_mut()
            .ok_or_else(|| DriverError::Internal("transaction closed".into()))
    }

    async fn settle_stop<T>(&mut self, result: &Result<T, DriverError>) {
        let stopped = matches!(
            result,
            Err(DriverError::Cancelled | DriverError::TimedOut | DriverError::OperationOutcomeUnknown { .. })
        );
        if !stopped {
            return;
        }
        let uncertain = matches!(result, Err(DriverError::OperationOutcomeUnknown { .. }));
        let Some(tx) = self.tx.as_mut() else {
            return;
        };
        if !uncertain && matches!(interrupt::in_autocommit_mode(tx).await, Ok(false)) {
            return;
        }
        if let Some(tx) = self.tx.take() {
            let rollback = tokio::spawn(transaction::rollback_transaction(tx));
            if !uncertain {
                let _ = rollback.await;
            }
        }
    }
}

#[async_trait]
impl bookie_core::Transaction for SqliteTransaction {
    async fn query(&mut self, sql: &str) -> Result<QueryResult, DriverError> {
        stream_into_result(self.open()?, sql, MAX_QUERY_ROWS).await
    }

    async fn query_controlled(&mut self, sql: &str, control: &OperationControl) -> Result<QueryResult, DriverError> {
        let tx = self.open()?;
        let handle = InterruptHandle::of(tx).await?;
        let result = run_server_cancellable(
            stream_into_result(tx, sql, MAX_QUERY_ROWS),
            request_interrupt(&handle),
            confirms_cancellation,
            control,
        )
        .await;
        drop(handle);
        self.settle_stop(&result).await;
        result
    }

    async fn query_params_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        if params.is_empty() {
            return self.query_controlled(sql, control).await;
        }
        Err(DriverError::Unsupported(
            "query_params is not implemented for this transaction".into(),
        ))
    }

    async fn execute(&mut self, sql: &str) -> Result<ExecResult, DriverError> {
        execute_on(self.open()?, sql, &[]).await
    }

    async fn execute_params_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<ExecResult, DriverError> {
        if params.is_empty() {
            return self.execute_controlled(sql, control).await;
        }
        Err(DriverError::Unsupported(
            "execute_params is not implemented for this transaction".into(),
        ))
    }

    async fn execute_controlled(&mut self, sql: &str, control: &OperationControl) -> Result<ExecResult, DriverError> {
        let tx = self.open()?;
        let handle = InterruptHandle::of(tx).await?;
        let result = run_server_cancellable(
            execute_on(tx, sql, &[]),
            request_interrupt(&handle),
            confirms_cancellation,
            control,
        )
        .await;
        drop(handle);
        self.settle_stop(&result).await;
        result
    }

    async fn commit(mut self: Box<Self>) -> Result<(), DriverError> {
        let mut tx = self
            .tx
            .take()
            .ok_or_else(|| DriverError::Internal("transaction closed".into()))?;
        if matches!(interrupt::in_autocommit_mode(&mut tx).await, Ok(true)) {
            let _ = transaction::rollback_transaction(tx).await;
            return Err(DriverError::Internal(
                "the transaction ended before it was committed".into(),
            ));
        }
        tx.commit().await.map_err(map_sqlx_error)
    }

    async fn rollback(mut self: Box<Self>) -> Result<(), DriverError> {
        let tx = self
            .tx
            .take()
            .ok_or_else(|| DriverError::Internal("transaction closed".into()))?;
        transaction::rollback_transaction(tx).await.map_err(map_sqlx_error)
    }

    async fn rollback_controlled(mut self: Box<Self>, control: &OperationControl) -> Result<(), DriverError> {
        check_pre_dispatch(control)?;
        let tx = self
            .tx
            .take()
            .ok_or_else(|| DriverError::Internal("transaction closed".into()))?;
        let mut rollback = tokio::spawn(transaction::rollback_transaction(tx));
        let expiry = async {
            match control.deadline() {
                Some(deadline) => tokio::time::sleep_until(deadline).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            biased;
            () = control.cancellation_token().cancelled() => Err(DriverError::OperationOutcomeUnknown {
                source: Box::new(DriverError::Cancelled),
            }),
            () = expiry => Err(DriverError::OperationOutcomeUnknown {
                source: Box::new(DriverError::TimedOut),
            }),
            joined = &mut rollback => joined
                .map_err(|error| DriverError::Internal(format!("sqlite rollback task failed: {error}")))?
                .map_err(map_sqlx_error),
        }
    }
}

async fn stream_into_result(
    connection: &mut SqlxSqliteConnection,
    sql: &str,
    limit: usize,
) -> Result<QueryResult, DriverError> {
    stream_counted(connection, sql, limit).await.map(|(result, _)| result)
}

async fn stream_counted(
    connection: &mut SqlxSqliteConnection,
    sql: &str,
    limit: usize,
) -> Result<(QueryResult, Option<u64>), DriverError> {
    stream_counted_bounded(connection, sql, limit, bookie_core::MAX_QUERY_RESULT_BYTES).await
}

async fn stream_counted_bounded(
    connection: &mut SqlxSqliteConnection,
    sql: &str,
    limit: usize,
    max_bytes: usize,
) -> Result<(QueryResult, Option<u64>), DriverError> {
    drop_guard::refuse_referenced_drop(connection, sql).await?;
    let statement = connection
        .prepare(sqlx::AssertSqlSafe(sql).into_sql_str())
        .await
        .map_err(map_sqlx_error)?;
    check_parameter_count(&statement, 0)?;
    let columns = result_columns(connection, statement.columns(), sql).await;
    drop(statement);
    if columns.is_empty() {
        let done = sqlx::query(sqlx::AssertSqlSafe(sql))
            .execute(&mut *connection)
            .await
            .map_err(map_sqlx_error)?;
        let empty = QueryResult {
            columns,
            rows: QueryRows::with_capacity(0, 0),
            truncated: false,
        };
        return Ok((empty, Some(done.rows_affected())));
    }
    let mut stream = sqlx::query(sqlx::AssertSqlSafe(sql)).fetch(&mut *connection);
    let mut rows = QueryRows::with_capacity(limit.min(1024), 0);
    let mut decoded = Vec::with_capacity(columns.len());
    let mut budget = QueryResultBudget::with_limits(limit, max_bytes);
    let mut truncated = false;
    while let Some(row_result) = stream.next().await {
        let row = row_result.map_err(map_sqlx_error)?;
        if rows.len() >= limit {
            truncated = true;
            break;
        }
        let payload_bytes = sqlite_row_payload_bytes(&row);
        if !budget.decode_and_admit_row_into(columns.len(), payload_bytes, &mut decoded, |values| {
            values.extend((0..columns.len()).map(|index| extract_value(&row, index)));
            Ok(())
        })? {
            truncated = true;
            break;
        }
        rows.push_row(&mut decoded);
    }
    drop(stream);
    Ok((
        QueryResult {
            columns,
            rows,
            truncated,
        },
        None,
    ))
}

async fn result_columns(
    connection: &mut SqlxSqliteConnection,
    source_columns: &[sqlx::sqlite::SqliteColumn],
    sql: &str,
) -> Vec<ColumnInfo> {
    let mut columns: Vec<ColumnInfo> = source_columns
        .iter()
        .map(|c| ColumnInfo {
            name: c.name().to_string(),
            data_type: c.type_info().name().to_string(),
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
        })
        .collect();
    resolve_result_column_types(connection, source_columns, &mut columns, sql).await;
    columns
}

async fn resolve_result_column_types(
    connection: &mut SqlxSqliteConnection,
    source_columns: &[sqlx::sqlite::SqliteColumn],
    columns: &mut [ColumnInfo],
    sql: &str,
) {
    let unknown_origins = source_columns
        .iter()
        .enumerate()
        .filter_map(|(index, column)| {
            (columns[index].data_type == "NULL")
                .then(|| column.origin().table_column().cloned().map(|origin| (index, origin)))
                .flatten()
        })
        .collect::<Vec<_>>();
    if !unknown_origins.is_empty() && !result_origin_is_ambiguous(sql) {
        let mut table_types: HashMap<(String, String), HashMap<String, String>> = HashMap::new();
        let mut attached_schemas = None;
        let mut attached_schema_lookup_failed = false;
        for (index, origin) in unknown_origins {
            let origin_table = origin.table.as_ref();
            // SQLx flattens attached origins to "schema.table", which can also
            // be a main-schema table name. Use declared metadata only if unique.
            let mut candidates = vec![("main".to_string(), origin_table.to_string())];
            if origin_table.contains('.') {
                if attached_schemas.is_none() && !attached_schema_lookup_failed {
                    match attached_database_names(connection).await {
                        Some(schemas) => attached_schemas = Some(schemas),
                        None => attached_schema_lookup_failed = true,
                    }
                }
                if attached_schema_lookup_failed {
                    continue;
                }
                if let Some(schemas) = attached_schemas.as_ref() {
                    for schema in schemas {
                        if let Some(table) = origin_table.strip_prefix(&format!("{schema}.")) {
                            candidates.push((schema.clone(), table.to_string()));
                        }
                    }
                }
            }

            let mut declared_type = None;
            let mut matches = 0;
            for (schema, table) in candidates {
                let key = (schema.clone(), table.clone());
                if !table_types.contains_key(&key) {
                    let declared = declared_table_columns(connection, &schema, &table).await;
                    table_types.insert(key.clone(), declared);
                }
                if let Some(data_type) = table_types.get(&key).and_then(|types| types.get(origin.name.as_ref())) {
                    matches += 1;
                    declared_type = Some(data_type.clone());
                    if matches > 1 {
                        break;
                    }
                }
            }
            if matches == 1
                && let Some(data_type) = declared_type
            {
                columns[index].data_type = data_type;
            }
        }
    }
}

fn result_origin_is_ambiguous(sql: &str) -> bool {
    let Ok(statements) = Parser::parse_sql(&SQLiteDialect {}, sql) else {
        // Preserve SQLx's fallback metadata when the query shape is unknown.
        return true;
    };
    statements.iter().any(|statement| {
        let sqlparser::ast::Statement::Query(query) = statement else {
            return false;
        };
        query_has_compound_output(query)
    })
}

fn query_has_compound_output(query: &Query) -> bool {
    query
        .with
        .as_ref()
        .is_some_and(|with| with.cte_tables.iter().any(|cte| query_has_compound_output(&cte.query)))
        || match query.body.as_ref() {
            SetExpr::SetOperation { .. } => true,
            SetExpr::Query(query) => query_has_compound_output(query),
            SetExpr::Select(select) => select.from.iter().any(table_has_compound_output),
            _ => false,
        }
}

fn table_has_compound_output(table: &TableWithJoins) -> bool {
    table_factor_has_compound_output(&table.relation)
        || table
            .joins
            .iter()
            .any(|join| table_factor_has_compound_output(&join.relation))
}

fn table_factor_has_compound_output(table: &TableFactor) -> bool {
    match table {
        TableFactor::Derived { subquery, .. } => query_has_compound_output(subquery),
        _ => false,
    }
}

async fn attached_database_names(connection: &mut SqlxSqliteConnection) -> Option<Vec<String>> {
    refresh_schema(connection, "main").await.ok()?;
    sqlx::query("PRAGMA database_list")
        .fetch_all(&mut *connection)
        .await
        .ok()
        .map(|rows| {
            rows.into_iter()
                .filter_map(|row| row.try_get::<String, _>(1).ok())
                .filter(|schema| schema != "main")
                .collect()
        })
}

async fn declared_table_columns(
    connection: &mut SqlxSqliteConnection,
    schema: &str,
    table: &str,
) -> HashMap<String, String> {
    if refresh_schema(connection, schema).await.is_err() {
        return HashMap::new();
    }
    let sql = format!("PRAGMA {}.table_xinfo({})", quote_ident(schema), quote_ident(table));
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .fetch_all(&mut *connection)
        .await
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|row| Some((row.try_get::<String, _>(1).ok()?, row.try_get::<String, _>(2).ok()?)))
        .collect()
}

async fn index_keys(
    connection: &mut SqlxSqliteConnection,
    schema: &str,
    index: &str,
) -> Result<Vec<Option<String>>, DriverError> {
    let sql = format!("PRAGMA {}.index_info({})", quote_ident(schema), quote_ident(index));
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .fetch_all(connection)
        .await
        .map_err(map_sqlx_error)?
        .iter()
        .map(|row| row.try_get::<Option<String>, _>(2))
        .collect::<Result<_, _>>()
        .map_err(map_sqlx_error)
}

async fn refresh_schema(connection: &mut SqlxSqliteConnection, schema: &str) -> Result<(), DriverError> {
    let sql = format!("SELECT name FROM {}.sqlite_schema LIMIT 0", quote_ident(schema));
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .fetch_all(&mut *connection)
        .await
        .map_err(map_sqlx_error)?;
    Ok(())
}

fn quote_ident(name: &str) -> String {
    bookie_core::sql_dialect::quote_ident("sqlite", name)
}

async fn params_into_result(
    connection: &mut SqlxSqliteConnection,
    sql: &str,
    params: &[Value],
    limit: usize,
) -> Result<QueryResult, DriverError> {
    if params.is_empty() {
        return stream_into_result(connection, sql, limit).await;
    }
    params_into_result_bounded(connection, sql, params, limit, bookie_core::MAX_QUERY_RESULT_BYTES).await
}

async fn params_into_result_bounded(
    connection: &mut SqlxSqliteConnection,
    sql: &str,
    params: &[Value],
    limit: usize,
    max_bytes: usize,
) -> Result<QueryResult, DriverError> {
    if params.is_empty() {
        return stream_counted_bounded(connection, sql, limit, max_bytes)
            .await
            .map(|(result, _)| result);
    }
    let statement = connection
        .prepare(sqlx::AssertSqlSafe(sql).into_sql_str())
        .await
        .map_err(map_sqlx_error)?;
    check_parameter_count(&statement, params.len())?;
    let columns = result_columns(connection, statement.columns(), sql).await;
    drop(statement);
    let query = bind_sqlite_params(sqlx::query(sqlx::AssertSqlSafe(sql)), params)?;
    let mut stream = query.fetch(&mut *connection);
    let mut rows = QueryRows::with_capacity(limit.min(1024), 0);
    let mut decoded = Vec::with_capacity(columns.len());
    let mut budget = QueryResultBudget::with_limits(limit, max_bytes);
    let mut truncated = false;
    while let Some(row_result) = stream.next().await {
        let row = row_result.map_err(map_sqlx_error)?;
        if rows.len() >= limit {
            truncated = true;
            break;
        }
        let payload_bytes = sqlite_row_payload_bytes(&row);
        if !budget.decode_and_admit_row_into(columns.len(), payload_bytes, &mut decoded, |values| {
            values.extend((0..columns.len()).map(|index| extract_value(&row, index)));
            Ok(())
        })? {
            truncated = true;
            break;
        }
        rows.push_row(&mut decoded);
    }
    drop(stream);
    Ok(QueryResult {
        columns,
        rows,
        truncated,
    })
}

async fn execute_on(
    connection: &mut SqlxSqliteConnection,
    sql: &str,
    params: &[Value],
) -> Result<ExecResult, DriverError> {
    drop_guard::refuse_referenced_drop(connection, sql).await?;
    let statement = connection
        .prepare(sqlx::AssertSqlSafe(sql).into_sql_str())
        .await
        .map_err(map_sqlx_error)?;
    check_parameter_count(&statement, params.len())?;
    drop(statement);
    let query = bind_sqlite_params(sqlx::query(sqlx::AssertSqlSafe(sql)), params)?;
    let result = query.execute(connection).await.map_err(map_sqlx_error)?;
    Ok(ExecResult {
        rows_affected: result.rows_affected(),
    })
}

fn check_parameter_count(statement: &sqlx::sqlite::SqliteStatement, supplied: usize) -> Result<(), DriverError> {
    if let Some(sqlx::Either::Right(expected)) = statement.parameters()
        && supplied < expected
    {
        return Err(DriverError::Query {
            message: format!("SQLite statement expects {expected} parameters, but {supplied} were supplied"),
            sqlstate: None,
            position: None,
            hint: None,
        });
    }
    Ok(())
}

async fn acquire_controlled(
    pool: &Pool<Sqlite>,
    control: &OperationControl,
) -> Result<PoolConnection<Sqlite>, DriverError> {
    check_pre_dispatch(control)?;
    run_controlled_setup(pool.acquire(), control)
        .await?
        .map_err(map_sqlx_error)
}

async fn request_interrupt(handle: &InterruptHandle) -> Result<(), DriverError> {
    handle.interrupt();
    Ok(())
}

/// SQLite raises `SQLITE_INTERRUPT` for a statement it aborted. sqlx
/// reports the extended result code, so both the plain code and an
/// extended code in the same family have to be accepted.
fn confirms_cancellation(error: &DriverError) -> bool {
    match error {
        DriverError::Transaction { source, .. } => confirms_cancellation(source),
        DriverError::Cancelled => true,
        DriverError::Query { message, sqlstate, .. } => {
            sqlstate.as_deref() == Some("9") || message.to_lowercase().contains("interrupted")
        }
        _ => false,
    }
}

async fn settle_stopped_transaction<T>(
    connection: &mut PoolConnection<Sqlite>,
    result: Result<T, DriverError>,
) -> Result<T, DriverError> {
    let Err(error) = &result else {
        return result;
    };
    let rollback_raced_the_stop = matches!(
        error,
        DriverError::OperationOutcomeUnknown { source }
            if matches!(
                source.as_ref(),
                DriverError::TransactionRollbackFailed { source, .. }
                    if matches!(source.as_ref(), DriverError::Cancelled)
            )
    );
    if matches!(error, DriverError::OperationOutcomeUnknown { .. }) && !rollback_raced_the_stop {
        return result;
    }
    let _ = sqlx::query("ROLLBACK").execute(&mut **connection).await;
    if rollback_raced_the_stop && matches!(interrupt::in_autocommit_mode(connection).await, Ok(true)) {
        return Err(DriverError::Cancelled);
    }
    result
}

async fn release_connection<T>(connection: PoolConnection<Sqlite>, result: &Result<T, DriverError>) {
    if matches!(result, Err(DriverError::OperationOutcomeUnknown { .. })) {
        drop(connection.detach());
    }
}

fn map_sqlx_error(err: sqlx::Error) -> DriverError {
    use sqlx::Error::*;
    match err {
        Database(e) => DriverError::Query {
            message: e.message().to_string(),
            sqlstate: e.code().map(|c| c.to_string()),
            position: None,
            hint: None,
        },
        Io(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => DriverError::ConnectionRefused,
        Tls(e) => DriverError::Tls(e.to_string()),
        PoolClosed | PoolTimedOut => DriverError::Disconnected,
        other => DriverError::Internal(format!("{other}")),
    }
}

#[cfg(test)]
mod tests;
