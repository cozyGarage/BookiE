use std::time::Duration;

mod query;
mod row_probe;
mod temporal;
mod tls;
mod value_literal;

use async_trait::async_trait;
use hyper_util::client::legacy::Client as HyperClient;
use hyper_util::rt::TokioExecutor;
use query::{
    LineReader, RowCell, confirms_cancellation, exception_row_message, new_query_id, parse_line, parse_row,
    request_cancellation, tag_query,
};
use secrecy::ExposeSecret;
use serde::Deserialize;
use tls::https_connector;
use value_literal::literal;

use bookie_core::{
    ColumnInfo, CommitResolution, CommitToken, ConnectOptions, Connection, DatabaseDriver, DriverError, EnumInputStyle,
    ExecResult, ForeignKeyInfo, IndexInfo, MAX_QUERY_ROWS, OperationControl, QueryResult, QueryResultBudget, QueryRows,
    TableInfo, Value, error_chain_text, looks_like_tls_failure, run_server_cancellable, sql_dialect::quote_ident,
};

const DRIVER_ID: &str = "clickhouse";

/// Applies to the reachability probe in `connect` and to `ping`. The
/// `clickhouse` crate drives hyper, which has no default timeout, so a
/// black-holed host would otherwise hang the connect dialog forever.
/// Queries stay unbounded: an analytical query that runs for minutes is
/// legitimate and the user can close the tab to drop it.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Newline-delimited format carrying column names on line 1 and column
/// types on line 2. Preferred over `JSON` because it streams: rows
/// arrive one line at a time, so a `SELECT *` over a billion-row table
/// stops at `MAX_QUERY_ROWS` instead of buffering the whole result.
const ROW_FORMAT: &str = "JSONCompactEachRowWithNamesAndTypes";

pub struct ClickhouseDriver;

#[async_trait]
impl DatabaseDriver for ClickhouseDriver {
    fn enum_input_style(&self) -> EnumInputStyle {
        EnumInputStyle::SqlQuotedLabel
    }

    fn supports_database_listing(&self) -> bool {
        true
    }

    fn id(&self) -> &'static str {
        DRIVER_ID
    }

    fn display_name(&self) -> &'static str {
        "ClickHouse"
    }

    fn default_port(&self) -> u16 {
        8123
    }
    fn supports_reverse_keyset(&self) -> bool {
        true
    }

    fn default_database(&self) -> &'static str {
        "default"
    }

    fn default_username(&self) -> &'static str {
        "default"
    }

    fn reports_rows_affected(&self) -> bool {
        false
    }

    fn supports_index_metadata(&self) -> bool {
        true
    }

    async fn connect(&self, opts: ConnectOptions) -> Result<Box<dyn Connection>, DriverError> {
        opts.tls.reject_unsupported_fingerprint()?;
        Ok(Box::new(open(opts).await?))
    }
}

pub async fn open(opts: ConnectOptions) -> Result<ClickhouseConnection, DriverError> {
    let scheme = if opts.tls.mode.encrypts() { "https" } else { "http" };
    let url = endpoint_url(scheme, &opts.host, opts.port);
    let http = HyperClient::builder(TokioExecutor::new()).build(https_connector(&opts.tls, opts.service_address().0)?);
    let mut client = clickhouse::Client::with_http_client(http)
        .with_url(url)
        .with_product_info("bookie-linux", env!("CARGO_PKG_VERSION"));
    if !opts.username.is_empty() {
        client = client.with_user(opts.username);
    }
    if !opts.password.expose_secret().is_empty() {
        client = client.with_password(opts.password.expose_secret());
    }
    if !opts.database.is_empty() {
        client = client.with_database(opts.database.clone());
    }
    if opts.read_only {
        client = client.with_setting("readonly", "2");
    }

    let probe = client.query("SELECT 1").execute();
    match tokio::time::timeout(PROBE_TIMEOUT, probe).await {
        Ok(result) => result.map_err(|err| map_clickhouse_connect_error(err, opts.tls.mode.verifies_cert()))?,
        Err(_) => return Err(DriverError::ConnectionRefused),
    }

    let output_settings_allowed = output_settings_allowed(&client).await;
    let database = if opts.database.is_empty() {
        resolve_current_database(&client).await
    } else {
        opts.database
    };
    let datetime_zones = read_datetime_zones(&client)
        .await
        .unwrap_or_else(temporal::DateTimeZones::unknown);
    Ok(open_connection(
        client,
        database,
        output_settings_allowed,
        datetime_zones,
    ))
}

fn endpoint_url(scheme: &str, host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        return format!("{scheme}://[{}]:{port}", host.replace('%', "%25"));
    }
    format!("{scheme}://{host}:{port}")
}

/// The catalog queries filter `system.tables` / `system.columns` by an
/// explicit database name, so an empty `ConnectOptions::database` has to
/// resolve to whatever the server picked for this user rather than being
/// assumed to be `default`.
async fn resolve_current_database(client: &clickhouse::Client) -> String {
    client
        .query("SELECT currentDatabase()")
        .fetch_one::<String>()
        .await
        .unwrap_or_else(|_| "default".into())
}

pub struct ClickhouseConnection {
    client: clickhouse::Client,
    database: String,
    output_settings_allowed: bool,
    datetime_zones: temporal::DateTimeZones,
}

fn open_connection(
    client: clickhouse::Client,
    database: String,
    output_settings_allowed: bool,
    datetime_zones: temporal::DateTimeZones,
) -> ClickhouseConnection {
    ClickhouseConnection {
        client,
        database,
        output_settings_allowed,
        datetime_zones,
    }
}

async fn output_settings_allowed(client: &clickhouse::Client) -> bool {
    matches!(
        client
            .query("SELECT toString(getSetting('readonly'))")
            .fetch_one::<String>()
            .await
            .as_deref(),
        Ok("0" | "2")
    )
}

#[derive(Debug, Deserialize, clickhouse::Row)]
struct TimeZoneRow {
    server_timezone: String,
    session_timezone: String,
}

async fn read_datetime_zones(client: &clickhouse::Client) -> Option<temporal::DateTimeZones> {
    let query = client
        .query("SELECT serverTimeZone() AS server_timezone, timezone() AS session_timezone")
        .fetch_one::<TimeZoneRow>();
    let row = tokio::time::timeout(PROBE_TIMEOUT, query).await.ok()?.ok()?;
    Some(temporal::DateTimeZones::new(
        &row.server_timezone,
        &row.session_timezone,
    ))
}

pub fn commit_token() -> CommitToken {
    CommitToken::ClickhouseQuery {
        query_id: query::new_query_id(),
    }
}

impl ClickhouseConnection {
    pub async fn execute_with_token(&self, sql: &str, token: &CommitToken) -> Result<u64, DriverError> {
        let CommitToken::ClickhouseQuery { query_id } = token else {
            return Err(DriverError::Unsupported(
                "the commit token is not a ClickHouse token".into(),
            ));
        };
        self.execute_tagged(sql, Some(query_id)).await
    }
}

#[derive(Debug, Deserialize, clickhouse::Row)]
struct QueryLogKind {
    kind: String,
}

fn resolution_from_kinds(kinds: &[String]) -> CommitResolution {
    if kinds.iter().any(|kind| kind == "QueryFinish") {
        CommitResolution::Applied
    } else if kinds.iter().any(|kind| kind.starts_with("Exception")) {
        CommitResolution::NotApplied
    } else {
        CommitResolution::Unresolvable
    }
}

impl ClickhouseConnection {
    async fn read_list_databases(&self, query_id: Option<&str>) -> Result<Vec<String>, DriverError> {
        #[derive(Debug, Deserialize, clickhouse::Row)]
        struct NameRow {
            name: String,
        }

        let rows = tag_query(
            self.client.query(
                "SELECT name FROM system.databases
                 WHERE name NOT IN ('system', 'information_schema', 'INFORMATION_SCHEMA')
                 ORDER BY name",
            ),
            query_id,
        )
        .fetch_all::<NameRow>()
        .await
        .map_err(map_clickhouse_error)?;
        Ok(rows.into_iter().map(|row| row.name).collect())
    }

    async fn read_list_databases_bounded(
        &self,
        query_id: Option<&str>,
    ) -> Result<bookie_core::CatalogListing<String>, DriverError> {
        #[derive(Debug, Deserialize, clickhouse::Row)]
        struct NameRow {
            name: String,
        }

        let rows = tag_query(
            self.client
                .query(
                    "SELECT name FROM system.databases
                     WHERE name NOT IN ('system', 'information_schema', 'INFORMATION_SCHEMA')
                     ORDER BY name LIMIT ?",
                )
                .bind((bookie_core::CATALOG_OBJECT_LIMIT + 1) as u64),
            query_id,
        )
        .fetch_all::<NameRow>()
        .await
        .map_err(map_clickhouse_error)?;
        Ok(bookie_core::CatalogListing::from_lookahead(
            rows.into_iter().map(|row| row.name).collect(),
            bookie_core::CATALOG_OBJECT_LIMIT,
        ))
    }

    async fn read_table_sizes(
        &self,
        schema: Option<&str>,
        query_id: Option<&str>,
    ) -> Result<Vec<bookie_core::TableSize>, DriverError> {
        #[derive(Debug, Deserialize, clickhouse::Row)]
        struct SizeRow {
            database: String,
            table: String,
            bytes: u64,
        }

        let rows = tag_query(
            self.client
                .query(
                    "SELECT database, table, sum(bytes_on_disk) AS bytes
                 FROM system.parts
                 WHERE active AND database = ?
                 GROUP BY database, table
                 ORDER BY table
                 LIMIT ?",
                )
                .bind(schema.unwrap_or(self.database.as_str()))
                .bind(u64::try_from(bookie_core::MAX_TABLE_SIZES).unwrap_or(u64::MAX)),
            query_id,
        )
        .fetch_all::<SizeRow>()
        .await
        .map_err(map_clickhouse_error)?;
        Ok(rows
            .into_iter()
            .map(|row| bookie_core::TableSize {
                comment: None,
                estimated_rows: None,
                schema: Some(row.database),
                name: row.table,
                bytes: row.bytes,
            })
            .collect())
    }

    async fn read_list_tables(&self, query_id: Option<&str>) -> Result<Vec<TableInfo>, DriverError> {
        #[derive(Debug, Deserialize, clickhouse::Row)]
        struct Row {
            database: String,
            name: String,
        }

        let rows = tag_query(
            self.client
                .query(
                    "SELECT database, name
                 FROM system.tables
                 WHERE database = ?
                   AND is_temporary = 0
                 ORDER BY name",
                )
                .bind(self.database.as_str()),
            query_id,
        )
        .fetch_all::<Row>()
        .await
        .map_err(map_clickhouse_error)?;

        Ok(rows
            .into_iter()
            .map(|r| TableInfo {
                schema: Some(r.database),
                name: r.name,
            })
            .collect())
    }

    async fn read_list_tables_bounded(
        &self,
        query_id: Option<&str>,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        #[derive(Debug, Deserialize, clickhouse::Row)]
        struct Row {
            database: String,
            name: String,
        }

        let rows = tag_query(
            self.client
                .query(
                    "SELECT database, name FROM system.tables
                     WHERE database = ? AND is_temporary = 0
                     ORDER BY name LIMIT ?",
                )
                .bind(self.database.as_str())
                .bind((bookie_core::CATALOG_OBJECT_LIMIT + 1) as u64),
            query_id,
        )
        .fetch_all::<Row>()
        .await
        .map_err(map_clickhouse_error)?;
        Ok(bookie_core::CatalogListing::from_lookahead(
            rows.into_iter()
                .map(|row| TableInfo {
                    schema: Some(row.database),
                    name: row.name,
                })
                .collect(),
            bookie_core::CATALOG_OBJECT_LIMIT,
        ))
    }

    async fn read_view_definition(
        &self,
        schema: Option<&str>,
        name: &str,
        query_id: Option<&str>,
    ) -> Result<Option<String>, DriverError> {
        let definition = tag_query(
            self.client
                .query(
                    "SELECT create_table_query
                 FROM system.tables
                 WHERE database = ? AND name = ?
                   AND engine IN ('View', 'MaterializedView', 'LiveView', 'WindowView')",
                )
                .bind(schema.unwrap_or(self.database.as_str()))
                .bind(name),
            query_id,
        )
        .fetch_optional::<String>()
        .await
        .map_err(map_clickhouse_error)?;
        Ok(definition.map(|text| bookie_core::cap_definition_marked(&text)))
    }

    async fn read_fetch_columns(
        &self,
        schema: Option<&str>,
        table: &str,
        query_id: Option<&str>,
    ) -> Result<Vec<ColumnInfo>, DriverError> {
        let rows = tag_query(
            self.client
                .query(
                    "SELECT
                    name,
                    type,
                    default_kind,
                    default_expression,
                    comment
                 FROM system.columns
                 WHERE database = ?
                   AND table = ?
                 ORDER BY position",
                )
                .bind(self.database_of(schema))
                .bind(table),
            query_id,
        )
        .fetch_all::<CatalogColumnRow>()
        .await
        .map_err(map_clickhouse_error)?;

        Ok(rows.into_iter().map(catalog_row_to_column_info).collect())
    }

    async fn read_fetch_indexes(
        &self,
        schema: Option<&str>,
        table: &str,
        query_id: Option<&str>,
    ) -> Result<Vec<IndexInfo>, DriverError> {
        #[derive(Debug, Deserialize, clickhouse::Row)]
        struct Row {
            name: String,
            primary_key: String,
        }

        let rows = tag_query(
            self.client
                .query(
                    "SELECT name, primary_key
                 FROM system.tables
                 WHERE database = ?
                   AND name = ?
                 LIMIT 1",
                )
                .bind(self.database_of(schema))
                .bind(table),
            query_id,
        )
        .fetch_all::<Row>()
        .await
        .map_err(map_clickhouse_error)?;

        let Some(row) = rows.into_iter().next() else {
            return Ok(Vec::new());
        };
        let columns = split_key_expression(&row.primary_key);
        if columns.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![IndexInfo {
            constraint: None,
            name: format!("{}_sorting_key", row.name),
            columns,
            // A MergeTree primary key is a sparse sorting key, not a
            // uniqueness constraint: duplicate keys are legal and common.
            // Advertising it as unique would tell the UI that an UPDATE
            // built from these columns touches exactly one row.
            unique: false,
            primary: true,
            predicate: None,
            has_expression_key: false,
            using_clause: None,
        }])
    }

    async fn stopped_on_server<T>(
        &self,
        control: &OperationControl,
        query_id: &str,
        operation: impl std::future::Future<Output = Result<T, DriverError>>,
    ) -> Result<T, DriverError> {
        run_server_cancellable(
            operation,
            request_cancellation(&self.client, query_id),
            confirms_cancellation,
            control,
        )
        .await
    }

    async fn require_one_row(
        &self,
        sql: &str,
        params: &[Value],
        control: Option<&OperationControl>,
    ) -> Result<(), DriverError> {
        let Some(probe) = row_probe::single_row_probe(sql) else {
            return Ok(());
        };
        let skip = params.len().saturating_sub(probe.placeholders);
        let probed = match control {
            Some(control) => {
                self.query_params_controlled(&probe.sql, &params[skip..], control)
                    .await?
            }
            None => self.query_params(&probe.sql, &params[skip..]).await?,
        };
        let matched = probed.rows.len();
        match matched {
            0 => Err(DriverError::ConcurrentModification),
            1 => Ok(()),
            _ => Err(DriverError::Unsupported(
                "this edit would change more than one row: ClickHouse has no unique key, so the sorting key matches several rows. Nothing was changed".into(),
            )),
        }
    }

    fn rows_page_sql(&self, schema: Option<&str>, table: &str, offset: u64, limit: u64) -> String {
        let qualified = qualify(self.database_of(schema), table);
        format!("SELECT * FROM {qualified} LIMIT {limit} OFFSET {offset}")
    }

    fn database_of<'a>(&'a self, schema: Option<&'a str>) -> &'a str {
        schema.unwrap_or(self.database.as_str())
    }

    /// Runs a statement and reports the row count the server put in
    /// `X-ClickHouse-Summary`. Meaningful for INSERT; mutations report
    /// nothing, which is why the driver declares
    /// `reports_rows_affected() == false`.
    async fn execute_reporting(&self, sql: &str) -> Result<u64, DriverError> {
        self.execute_tagged(sql, None).await
    }

    async fn execute_tagged(&self, sql: &str, query_id: Option<&str>) -> Result<u64, DriverError> {
        let mut cursor = tag_query(self.client.query(&escape_bind_markers(sql)), query_id)
            // The summary header is sent before the body, so its counts
            // are only complete once the server has finished the query.
            .with_setting("wait_end_of_query", "1")
            .with_setting("mutations_sync", "1")
            .fetch_bytes(ROW_FORMAT)
            .map_err(map_clickhouse_error)?;
        while cursor.next().await.map_err(map_clickhouse_error)?.is_some() {}
        Ok(cursor.summary().and_then(|s| s.written_rows()).unwrap_or(0))
    }
}

#[async_trait]
impl Connection for ClickhouseConnection {
    async fn resolve_commit(&self, token: &CommitToken) -> Result<CommitResolution, DriverError> {
        let CommitToken::ClickhouseQuery { query_id } = token else {
            return Ok(CommitResolution::Unresolvable);
        };
        if !query_id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
            return Ok(CommitResolution::Unresolvable);
        }
        self.client
            .query("SYSTEM FLUSH LOGS")
            .execute()
            .await
            .map_err(map_clickhouse_error)?;
        let rows = self
            .client
            .query(&format!(
                "SELECT toString(type) AS kind FROM system.query_log WHERE query_id = '{query_id}'"
            ))
            .fetch_all::<QueryLogKind>()
            .await
            .map_err(map_clickhouse_error)?;
        let kinds: Vec<String> = rows.into_iter().map(|row| row.kind).collect();
        Ok(resolution_from_kinds(&kinds))
    }

    async fn list_databases(&self) -> Result<Vec<String>, DriverError> {
        self.read_list_databases(None).await
    }

    async fn list_databases_controlled(&self, control: &OperationControl) -> Result<Vec<String>, DriverError> {
        let query_id = new_query_id();
        self.stopped_on_server(control, &query_id, self.read_list_databases(Some(&query_id)))
            .await
    }

    async fn list_databases_bounded_controlled(
        &self,
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<String>, DriverError> {
        let query_id = new_query_id();
        self.stopped_on_server(control, &query_id, self.read_list_databases_bounded(Some(&query_id)))
            .await
    }

    async fn table_sizes(&self, schema: Option<&str>) -> Result<Vec<bookie_core::TableSize>, DriverError> {
        self.read_table_sizes(schema, None).await
    }

    async fn table_sizes_controlled(
        &self,
        schema: Option<&str>,
        control: &OperationControl,
    ) -> Result<Vec<bookie_core::TableSize>, DriverError> {
        let query_id = new_query_id();
        self.stopped_on_server(control, &query_id, self.read_table_sizes(schema, Some(&query_id)))
            .await
    }

    async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError> {
        self.read_list_tables(None).await
    }

    async fn list_tables_controlled(&self, control: &OperationControl) -> Result<Vec<TableInfo>, DriverError> {
        let query_id = new_query_id();
        self.stopped_on_server(control, &query_id, self.read_list_tables(Some(&query_id)))
            .await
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
        if schema != self.database.as_str() {
            return Ok(bookie_core::CatalogListing {
                items: Vec::new(),
                truncated: false,
            });
        }
        self.list_tables_bounded_controlled(control).await
    }

    async fn list_tables_excluding_bounded_controlled(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        if schemas.iter().any(|schema| schema == &self.database) {
            return Ok(bookie_core::CatalogListing {
                items: Vec::new(),
                truncated: false,
            });
        }
        let query_id = new_query_id();
        self.stopped_on_server(control, &query_id, self.read_list_tables_bounded(Some(&query_id)))
            .await
    }

    async fn list_tables_in(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<Vec<TableInfo>, DriverError> {
        let mut tables = self.list_tables_controlled(control).await?;
        tables.retain(|table| table.schema.as_ref().is_none_or(|schema| schemas.contains(schema)));
        Ok(tables)
    }

    async fn list_tables_excluding_controlled(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<Vec<TableInfo>, DriverError> {
        let mut tables = self.list_tables_controlled(control).await?;
        tables.retain(|table| table.schema.as_ref().is_none_or(|schema| !schemas.contains(schema)));
        Ok(tables)
    }

    async fn fetch_columns(&self, schema: Option<&str>, table: &str) -> Result<Vec<ColumnInfo>, DriverError> {
        self.read_fetch_columns(schema, table, None).await
    }

    async fn view_definition(&self, schema: Option<&str>, name: &str) -> Result<Option<String>, DriverError> {
        self.read_view_definition(schema, name, None).await
    }

    async fn view_definition_controlled(
        &self,
        schema: Option<&str>,
        name: &str,
        control: &OperationControl,
    ) -> Result<Option<String>, DriverError> {
        let query_id = new_query_id();
        self.stopped_on_server(
            control,
            &query_id,
            self.read_view_definition(schema, name, Some(&query_id)),
        )
        .await
    }

    async fn fetch_columns_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        control: &OperationControl,
    ) -> Result<Vec<ColumnInfo>, DriverError> {
        let query_id = new_query_id();
        self.stopped_on_server(
            control,
            &query_id,
            self.read_fetch_columns(schema, table, Some(&query_id)),
        )
        .await
    }

    async fn fetch_rows(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
    ) -> Result<QueryResult, DriverError> {
        let sql = self.rows_page_sql(schema, table, offset, limit);
        fetch_result(
            &self.client,
            &sql,
            limit as usize,
            None,
            self.output_settings_allowed,
            &self.datetime_zones,
        )
        .await
    }

    async fn fetch_rows_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        let query_id = new_query_id();
        let sql = self.rows_page_sql(schema, table, offset, limit);
        self.stopped_on_server(
            control,
            &query_id,
            fetch_result(
                &self.client,
                &sql,
                limit as usize,
                Some(&query_id),
                self.output_settings_allowed,
                &self.datetime_zones,
            ),
        )
        .await
    }

    async fn query(&self, sql: &str) -> Result<QueryResult, DriverError> {
        fetch_result(
            &self.client,
            sql,
            MAX_QUERY_ROWS,
            None,
            self.output_settings_allowed,
            &self.datetime_zones,
        )
        .await
    }

    async fn query_controlled(&self, sql: &str, control: &OperationControl) -> Result<QueryResult, DriverError> {
        let query_id = new_query_id();
        run_server_cancellable(
            fetch_result(
                &self.client,
                sql,
                MAX_QUERY_ROWS,
                Some(&query_id),
                self.output_settings_allowed,
                &self.datetime_zones,
            ),
            request_cancellation(&self.client, &query_id),
            confirms_cancellation,
            control,
        )
        .await
    }

    async fn query_params_controlled(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        if params.is_empty() {
            return self.query_controlled(sql, control).await;
        }
        let bound = bind_placeholders(sql, params)?;
        self.query_controlled(&bound, control).await
    }

    async fn execute_controlled_with_token(
        &self,
        sql: &str,
        control: &OperationControl,
    ) -> Result<(ExecResult, Option<CommitToken>), (DriverError, Option<CommitToken>)> {
        let query_id = query::new_query_id();
        let token = CommitToken::ClickhouseQuery {
            query_id: query_id.clone(),
        };
        let written = run_server_cancellable(
            self.execute_tagged(sql, Some(&query_id)),
            request_cancellation(&self.client, &query_id),
            confirms_cancellation,
            control,
        )
        .await;
        match written {
            Ok(rows_affected) => Ok((ExecResult { rows_affected }, Some(token))),
            Err(error) => Err((error, Some(token))),
        }
    }

    async fn execute_controlled(&self, sql: &str, control: &OperationControl) -> Result<ExecResult, DriverError> {
        let query_id = new_query_id();
        let rows_affected = run_server_cancellable(
            self.execute_tagged(sql, Some(&query_id)),
            request_cancellation(&self.client, &query_id),
            confirms_cancellation,
            control,
        )
        .await?;
        Ok(ExecResult { rows_affected })
    }

    async fn execute_params_controlled(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<ExecResult, DriverError> {
        if params.is_empty() {
            return self.execute_controlled(sql, control).await;
        }
        let bound = bind_placeholders(sql, params)?;
        self.execute_controlled(&bound, control).await
    }

    fn supports_server_cancellation(&self) -> bool {
        true
    }

    async fn query_params(&self, sql: &str, params: &[Value]) -> Result<QueryResult, DriverError> {
        if params.is_empty() {
            return self.query(sql).await;
        }
        let bound = bind_placeholders(sql, params)?;
        self.query(&bound).await
    }

    async fn execute(&self, sql: &str) -> Result<ExecResult, DriverError> {
        let rows_affected = self.execute_reporting(sql).await?;
        Ok(ExecResult { rows_affected })
    }

    async fn execute_params(&self, sql: &str, params: &[Value]) -> Result<ExecResult, DriverError> {
        let bound = bind_placeholders(sql, params)?;
        self.execute(&bound).await
    }

    async fn execute_in_transaction(&self, statements: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError> {
        // ClickHouse has no multi-statement ACID transaction for DML, so
        // this cannot honour the trait's rollback contract: statements
        // before the failing one stay applied. The index in the returned
        // error is still the one that failed, which is what the caller
        // uses to flag the offending row.
        let mut affected = Vec::with_capacity(statements.len());
        for (i, (sql, params)) in statements.iter().enumerate() {
            let outcome = match self.require_one_row(sql, params, None).await {
                Ok(()) => self.execute_params(sql, params).await,
                Err(error) => Err(error),
            };
            match outcome {
                Ok(r) => affected.push(r.rows_affected),
                Err(e) => {
                    return Err(DriverError::non_atomic_batch_failure(i, e));
                }
            }
        }
        Ok(affected)
    }

    async fn fetch_indexes(&self, schema: Option<&str>, table: &str) -> Result<Vec<IndexInfo>, DriverError> {
        self.read_fetch_indexes(schema, table, None).await
    }

    async fn execute_in_transaction_controlled(
        &self,
        statements: &[(String, Vec<Value>)],
        control: &OperationControl,
    ) -> Result<Vec<u64>, DriverError> {
        let mut affected = Vec::with_capacity(statements.len());
        for (i, (sql, params)) in statements.iter().enumerate() {
            let outcome = match self.require_one_row(sql, params, Some(control)).await {
                Ok(()) => self.execute_params_controlled(sql, params, control).await,
                Err(error) => Err(error),
            };
            match outcome {
                Ok(r) => affected.push(r.rows_affected),
                Err(e) => return Err(DriverError::non_atomic_batch_failure(i, e)),
            }
        }
        Ok(affected)
    }

    async fn fetch_indexes_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        control: &OperationControl,
    ) -> Result<Vec<IndexInfo>, DriverError> {
        let query_id = new_query_id();
        self.stopped_on_server(
            control,
            &query_id,
            self.read_fetch_indexes(schema, table, Some(&query_id)),
        )
        .await
    }

    async fn fetch_foreign_keys(
        &self,
        _schema: Option<&str>,
        _table: &str,
    ) -> Result<Vec<ForeignKeyInfo>, DriverError> {
        // ClickHouse has no classical FK constraints.
        Ok(Vec::new())
    }

    async fn ping(&self) -> Result<(), DriverError> {
        let probe = self.client.query("SELECT 1").execute();
        match tokio::time::timeout(PROBE_TIMEOUT, probe).await {
            Ok(result) => result.map_err(map_clickhouse_error),
            Err(_) => Err(DriverError::Disconnected),
        }
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

async fn fetch_result(
    client: &clickhouse::Client,
    sql: &str,
    max_rows: usize,
    query_id: Option<&str>,
    output_settings_allowed: bool,
    datetime_zones: &temporal::DateTimeZones,
) -> Result<QueryResult, DriverError> {
    let mut query = tag_query(client.query(&escape_bind_markers(sql)), query_id);
    if output_settings_allowed {
        query = query
            .with_setting("output_format_json_quote_64bit_integers", "0")
            .with_setting("output_format_json_quote_denormals", "1")
            .with_setting("output_format_decimal_trailing_zeros", "1")
            .with_setting("date_time_output_format", "iso");
    }
    let cursor = query.fetch_bytes(ROW_FORMAT).map_err(map_clickhouse_error)?;
    let mut reader = LineReader::new(cursor);

    // A statement with no result set (DDL, INSERT) sends an empty body.
    let Some(names_line) = reader.next_line().await? else {
        return Ok(empty_result());
    };
    let names: Vec<String> = parse_line(&names_line)?;
    let Some(types_line) = reader.next_line().await? else {
        return Ok(empty_result());
    };
    let types: Vec<String> = parse_line(&types_line)?;

    let columns = response_columns(names, types)?;

    let mut rows = QueryRows::with_capacity(max_rows.min(1024), 0);
    let mut decoded = Vec::with_capacity(columns.len());
    let mut budget = QueryResultBudget::default();
    let mut truncated = false;
    while let Some(line) = reader.next_line().await? {
        if line.is_empty() {
            continue;
        }
        // Read one line past the cap so the flag reflects rows the
        // server actually had, not a result that happens to land on it.
        if rows.len() == max_rows {
            truncated = true;
            break;
        }
        if !budget.decode_and_admit_row_into(columns.len(), line.len(), &mut decoded, |values| {
            let raw = parse_row(&line)?;
            if let Some(message) = exception_row_message(&raw) {
                return Err(DriverError::Query {
                    message: message.to_owned(),
                    sqlstate: None,
                    position: None,
                    hint: None,
                });
            }
            response_row_into(raw, &columns, values, !output_settings_allowed, datetime_zones)
        })? {
            truncated = true;
            break;
        }
        rows.push_row(&mut decoded);
    }

    Ok(QueryResult {
        columns,
        rows,
        truncated,
    })
}

fn response_columns(names: Vec<String>, types: Vec<String>) -> Result<Vec<ColumnInfo>, DriverError> {
    if names.len() != types.len() {
        return Err(DriverError::Internal(format!(
            "clickhouse response column name/type count mismatch: {} names, {} types",
            names.len(),
            types.len()
        )));
    }
    Ok(names
        .into_iter()
        .zip(types)
        .map(|(name, data_type)| ColumnInfo {
            nullable: type_is_nullable(&data_type),
            name,
            data_type,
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
        .collect())
}

#[cfg(test)]
fn response_row(raw: Vec<RowCell>, columns: &[ColumnInfo]) -> Result<Vec<Value>, DriverError> {
    let mut values = Vec::with_capacity(columns.len());
    response_row_into(
        raw,
        columns,
        &mut values,
        false,
        &temporal::DateTimeZones::new("UTC", "UTC"),
    )?;
    Ok(values)
}

fn response_row_into(
    raw: Vec<RowCell>,
    columns: &[ColumnInfo],
    values: &mut Vec<Value>,
    output_settings_forbidden: bool,
    datetime_zones: &temporal::DateTimeZones,
) -> Result<(), DriverError> {
    if raw.len() != columns.len() {
        return Err(DriverError::Internal(format!(
            "clickhouse response row width mismatch: {} values, {} columns",
            raw.len(),
            columns.len()
        )));
    }
    for (cell, column) in raw.into_iter().zip(columns) {
        values.push(response_cell_with_zones(
            cell,
            &column.data_type,
            output_settings_forbidden,
            datetime_zones,
        )?);
    }
    Ok(())
}

#[cfg(test)]
fn response_cell(cell: RowCell, data_type: &str, output_settings_forbidden: bool) -> Result<Value, DriverError> {
    response_cell_with_zones(
        cell,
        data_type,
        output_settings_forbidden,
        &temporal::DateTimeZones::new("UTC", "UTC"),
    )
}

fn response_cell_with_zones(
    cell: RowCell,
    data_type: &str,
    output_settings_forbidden: bool,
    datetime_zones: &temporal::DateTimeZones,
) -> Result<Value, DriverError> {
    if base_type(data_type) == "AggregateFunction" && !matches!(&cell, RowCell::Json(raw) if raw.is_null()) {
        return Ok(Value::Undecodable(data_type.to_owned()));
    }
    match cell {
        RowCell::Json(raw)
            if raw.is_null() && output_settings_forbidden && matches!(base_type(data_type), "Float32" | "Float64") =>
        {
            Ok(Value::Undecodable(
                "ClickHouse returned an ambiguous null for a floating-point value on a read-only connection".into(),
            ))
        }
        RowCell::Json(raw)
            if output_settings_forbidden && nested_has_float(data_type) && float_null_at(&raw, data_type) =>
        {
            Ok(Value::Undecodable(
                "ClickHouse returned an ambiguous null inside a floating-point value on a read-only connection".into(),
            ))
        }
        RowCell::Json(raw) if !raw.is_null() && output_settings_forbidden && nested_has_64_bit_integer(data_type) => {
            Ok(Value::Text(
                raw.as_str().map(str::to_owned).unwrap_or_else(|| raw.to_string()),
            ))
        }
        RowCell::Json(raw) => Ok(json_to_value_with_zones(raw, data_type, datetime_zones)),
        RowCell::StringBytes(bytes) if matches!(base_type(data_type), "String" | "FixedString") => {
            Ok(match String::from_utf8(bytes) {
                Ok(text) => Value::Text(text),
                Err(error) => Value::Bytes(error.into_bytes()),
            })
        }
        RowCell::StringBytes(bytes) => {
            let text = String::from_utf8(bytes).map_err(|_| {
                DriverError::Internal(format!("clickhouse response string for {data_type} is not UTF-8"))
            })?;
            if output_settings_forbidden && nested_has_64_bit_integer(data_type) {
                return Ok(Value::Text(text));
            }
            Ok(json_to_value_with_zones(
                serde_json::Value::String(text),
                data_type,
                datetime_zones,
            ))
        }
    }
}

fn nested_has_64_bit_integer(type_name: &str) -> bool {
    nested_has_part(type_name, &["Int64", "UInt64"])
}

fn nested_has_float(type_name: &str) -> bool {
    nested_has_part(type_name, &["Float32", "Float64"])
}

fn nested_has_part(type_name: &str, parts: &[&str]) -> bool {
    matches!(
        base_type(type_name),
        "Array" | "Map" | "Tuple" | "Nested" | "JSON" | "Object" | "Variant" | "Dynamic"
    ) && type_name
        .split(|character: char| !character.is_ascii_alphanumeric())
        .any(|part| parts.contains(&part))
}

fn float_null_at(value: &serde_json::Value, type_name: &str) -> bool {
    let type_name = strip_wrappers(type_name);
    let arguments = type_arguments(type_name);
    match (base_type(type_name), value) {
        ("Float32" | "Float64", serde_json::Value::Null) => true,
        ("JSON" | "Object" | "Variant" | "Dynamic", _) => json_has_null(value),
        (_, serde_json::Value::String(text))
            if matches!(base_type(type_name), "Array" | "Map" | "Tuple" | "Nested") =>
        {
            serde_json::from_str::<serde_json::Value>(text).is_ok_and(|parsed| float_null_at(&parsed, type_name))
        }
        ("Array", serde_json::Value::Array(items)) => arguments
            .first()
            .is_some_and(|item| items.iter().any(|value| float_null_at(value, item))),
        ("Map", serde_json::Value::Object(fields)) => arguments
            .get(1)
            .is_some_and(|item| fields.values().any(|value| float_null_at(value, item))),
        ("Tuple" | "Nested", serde_json::Value::Array(items)) => items
            .iter()
            .zip(&arguments)
            .any(|(value, item)| float_null_at(value, element_type(item))),
        ("Tuple" | "Nested", serde_json::Value::Object(fields)) => arguments.iter().any(|item| {
            let (name, item_type) = named_element(item);
            fields.get(name).is_some_and(|value| float_null_at(value, item_type))
        }),
        _ => false,
    }
}

fn strip_wrappers(type_name: &str) -> &str {
    let mut stripped = type_name.trim();
    while let Some(inner) = unwrap_type(stripped, "LowCardinality").or_else(|| unwrap_type(stripped, "Nullable")) {
        stripped = inner;
    }
    stripped
}

fn type_arguments(type_name: &str) -> Vec<&str> {
    let Some(open) = type_name.find('(') else {
        return Vec::new();
    };
    let Some(inner) = type_name[open + 1..].strip_suffix(')') else {
        return Vec::new();
    };
    let mut arguments = Vec::new();
    let (mut depth, mut start, mut quoted) = (0usize, 0usize, false);
    for (index, character) in inner.char_indices() {
        match character {
            '\'' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => depth = depth.saturating_sub(1),
            ',' if !quoted && depth == 0 => {
                arguments.push(inner[start..index].trim());
                start = index + 1;
            }
            _ => {}
        }
    }
    arguments.push(inner[start..].trim());
    arguments
}

fn named_element(item: &str) -> (&str, &str) {
    match item.split_once(' ') {
        Some((name, rest)) if !name.contains('(') => (name.trim_matches('`'), rest.trim()),
        _ => ("", item),
    }
}

fn element_type(item: &str) -> &str {
    named_element(item).1
}

fn json_has_null(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Null => true,
        serde_json::Value::Array(items) => items.iter().any(json_has_null),
        serde_json::Value::Object(fields) => fields.values().any(json_has_null),
        serde_json::Value::String(text) => serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .filter(|parsed| parsed.is_array() || parsed.is_object())
            .is_some_and(|parsed| json_has_null(&parsed)),
        _ => false,
    }
}

fn empty_result() -> QueryResult {
    QueryResult {
        columns: Vec::new(),
        rows: Vec::new().into(),
        truncated: false,
    }
}

/// Peels the wrappers that do not change how a value is encoded, then
/// drops any type arguments. `LowCardinality(Nullable(String))` becomes
/// `String`, `Decimal(9, 2)` becomes `Decimal`, `DateTime64(3, 'UTC')`
/// becomes `DateTime64`. Matching the raw name instead would miss every
/// parameterised type, since the server always reports its arguments.
fn base_type(type_name: &str) -> &str {
    let mut t = type_name.trim();
    while let Some(inner) = unwrap_type(t, "LowCardinality").or_else(|| unwrap_type(t, "Nullable")) {
        t = inner;
    }
    t.split('(').next().unwrap_or(t).trim()
}

/// `Nullable(T)` survives inside `LowCardinality`, so the wrapper has to
/// come off before the nullability test.
#[derive(Debug, Deserialize, clickhouse::Row)]
struct CatalogColumnRow {
    name: String,
    #[serde(rename = "type")]
    data_type: String,
    default_kind: String,
    default_expression: String,
    comment: String,
}

fn catalog_row_to_column_info(r: CatalogColumnRow) -> ColumnInfo {
    let is_generated = matches!(r.default_kind.as_str(), "MATERIALIZED" | "ALIAS" | "EPHEMERAL");
    let default_value = if r.default_expression.is_empty() {
        None
    } else {
        Some(r.default_expression)
    };
    // system.columns.comment is an empty string, never NULL, for a
    // column with no comment.
    let comment = Some(r.comment).filter(|c| !c.is_empty());
    ColumnInfo {
        nullable: type_is_nullable(&r.data_type),
        name: r.name,
        data_type: r.data_type,
        primary_key: false,
        is_auto_increment: false,
        default_value,
        is_generated,
        comment,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    }
}

fn type_is_nullable(type_name: &str) -> bool {
    let t = type_name.trim();
    let inner = unwrap_type(t, "LowCardinality").unwrap_or(t);
    unwrap_type(inner, "Nullable").is_some()
}

fn unwrap_type<'a>(type_name: &'a str, wrapper: &str) -> Option<&'a str> {
    type_name
        .strip_prefix(wrapper)?
        .strip_prefix('(')?
        .strip_suffix(')')
        .map(str::trim)
}

#[cfg(test)]
fn json_to_value(raw: serde_json::Value, type_name: &str) -> Value {
    json_to_value_with_zones(raw, type_name, &temporal::DateTimeZones::new("UTC", "UTC"))
}

fn json_to_value_with_zones(
    raw: serde_json::Value,
    type_name: &str,
    datetime_zones: &temporal::DateTimeZones,
) -> Value {
    if raw.is_null() {
        return Value::Null;
    }
    match base_type(type_name) {
        "Bool" => raw
            .as_bool()
            .map(Value::Bool)
            .or_else(|| raw.as_u64().map(|n| Value::Bool(n != 0)))
            .unwrap_or_else(|| fallback_text(&raw)),
        "Int8" | "Int16" | "Int32" | "Int64" | "UInt8" | "UInt16" | "UInt32" | "UInt64" => raw
            .as_i64()
            .or_else(|| raw.as_u64().and_then(|n| i64::try_from(n).ok()))
            .or_else(|| raw.as_str().and_then(|s| s.parse::<i64>().ok()))
            .map(Value::Int)
            // Int128 / UInt64 past i64::MAX have no lossless `Value`.
            // Text keeps every digit; Float would round.
            .unwrap_or_else(|| fallback_text(&raw)),
        "Float32" | "Float64" => raw
            .as_f64()
            .or_else(|| raw.as_str().and_then(|s| s.parse::<f64>().ok()))
            .map(Value::Float)
            .unwrap_or_else(|| fallback_text(&raw)),
        "Decimal" | "Decimal32" | "Decimal64" | "Decimal128" | "Decimal256" => {
            let text = raw.as_str().map(str::to_owned).unwrap_or_else(|| raw.to_string());
            rust_decimal::Decimal::from_str_exact(&text)
                .map(Value::Decimal)
                .unwrap_or(Value::Text(text))
        }
        "Date" | "Date32" => raw
            .as_str()
            .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
            .map(Value::Date)
            .unwrap_or_else(|| fallback_text(&raw)),
        "DateTime" | "DateTime64" => temporal::parse_datetime(&raw, type_name, datetime_zones),
        "UUID" => raw
            .as_str()
            .and_then(|s| s.parse::<uuid::Uuid>().ok())
            .map(Value::Uuid)
            .unwrap_or_else(|| fallback_text(&raw)),
        "Array" | "Map" | "Tuple" | "Nested" | "JSON" | "Object" | "Variant" | "Dynamic" => {
            let value = match raw {
                serde_json::Value::String(ref text) => serde_json::from_str(text).unwrap_or(raw),
                other => other,
            };
            Value::Json(Box::new(value))
        }
        _ => fallback_text(&raw),
    }
}

/// A JSON string keeps its own text; anything else keeps its JSON
/// spelling so no digits are lost on the way to the grid.
fn fallback_text(raw: &serde_json::Value) -> Value {
    match raw.as_str() {
        Some(s) => Value::Text(s.to_string()),
        None => Value::Text(raw.to_string()),
    }
}

/// Splits a `primary_key` expression from `system.tables` on top-level
/// commas only. A naive split breaks `toYYYYMM(d), id` into
/// `toYYYYMM(d` and `d), id`.
fn split_key_expression(expression: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut current = String::new();
    for ch in expression.chars() {
        match ch {
            '(' => {
                depth += 1;
                current.push(ch);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                current.push(ch);
            }
            ',' if depth == 0 => {
                parts.push(std::mem::take(&mut current));
            }
            _ => current.push(ch),
        }
    }
    parts.push(current);
    parts
        .into_iter()
        .map(|s| s.trim().trim_matches('`').trim_matches('"').to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn qualify(schema: &str, table: &str) -> String {
    format!("{}.{}", quote_ident(DRIVER_ID, schema), quote_ident(DRIVER_ID, table))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScanState {
    Sql,
    SingleQuote,
    DoubleQuote,
    Backtick,
    LineComment,
    BlockComment,
}

/// Inlines `Value`s as escaped SQL literals. ClickHouse's HTTP interface
/// has no positional binding, so the driver has to do the substitution
/// itself, which means it also has to know where SQL ends and a string
/// literal begins: a `?` inside `'what?'` is data, not a placeholder.
/// Filters carry user-typed text (`FilterOp::Raw` concatenates a whole
/// clause), so scanning blind would let one apostrophe shift every
/// binding after it.
fn copy_heredoc_or_word(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, out: &mut String) {
    let mut tag = String::new();
    while let Some(next) = chars
        .peek()
        .copied()
        .filter(|next| next.is_ascii_alphanumeric() || *next == '_')
    {
        tag.push(next);
        chars.next();
    }
    out.push('$');
    out.push_str(&tag);
    if chars.peek() != Some(&'$') {
        return;
    }
    chars.next();
    out.push('$');
    let delimiter = format!("${tag}$");
    let body_start = out.len();
    for next in chars.by_ref() {
        out.push(next);
        if out.len() >= body_start + delimiter.len() && out.ends_with(&delimiter) {
            return;
        }
    }
}

fn bind_placeholders(sql: &str, params: &[Value]) -> Result<String, DriverError> {
    let mut out = String::with_capacity(sql.len() + params.len() * 8);
    let mut used = vec![false; params.len()];
    let mut next_positional = 0usize;
    let mut state = ScanState::Sql;
    let mut chars = sql.chars().peekable();

    while let Some(ch) = chars.next() {
        match state {
            ScanState::SingleQuote | ScanState::DoubleQuote | ScanState::Backtick => {
                out.push(ch);
                let closer = match state {
                    ScanState::SingleQuote => '\'',
                    ScanState::DoubleQuote => '"',
                    _ => '`',
                };
                if ch == '\\' {
                    // ClickHouse honours backslash escapes inside every
                    // quoted form, so the next character is literal.
                    if let Some(escaped) = chars.next() {
                        out.push(escaped);
                    }
                } else if ch == closer {
                    // A doubled quote is an escaped quote, not a close.
                    if chars.peek() == Some(&closer) {
                        out.push(closer);
                        chars.next();
                    } else {
                        state = ScanState::Sql;
                    }
                }
            }
            ScanState::LineComment => {
                out.push(ch);
                if ch == '\n' {
                    state = ScanState::Sql;
                }
            }
            ScanState::BlockComment => {
                out.push(ch);
                if ch == '*' && chars.peek() == Some(&'/') {
                    out.push('/');
                    chars.next();
                    state = ScanState::Sql;
                }
            }
            ScanState::Sql => match ch {
                '\'' | '"' | '`' => {
                    out.push(ch);
                    state = match ch {
                        '\'' => ScanState::SingleQuote,
                        '"' => ScanState::DoubleQuote,
                        _ => ScanState::Backtick,
                    };
                }
                '-' if chars.peek() == Some(&'-') => {
                    out.push_str("--");
                    chars.next();
                    state = ScanState::LineComment;
                }
                '/' if chars.peek() == Some(&'*') => {
                    out.push_str("/*");
                    chars.next();
                    state = ScanState::BlockComment;
                }
                '#' if matches!(chars.peek(), Some(' ' | '!')) => {
                    out.push('#');
                    state = ScanState::LineComment;
                }
                '$' if chars
                    .peek()
                    .is_some_and(|next| *next == '$' || next.is_ascii_alphabetic() || *next == '_') =>
                {
                    copy_heredoc_or_word(&mut chars, &mut out);
                }
                '?' => {
                    let Some(value) = params.get(next_positional) else {
                        return Err(DriverError::Internal(format!(
                            "not enough bind parameters: need at least {}",
                            next_positional + 1
                        )));
                    };
                    out.push_str(&literal(value)?);
                    used[next_positional] = true;
                    next_positional += 1;
                }
                '$' => {
                    let mut digits = String::new();
                    while let Some(d) = chars.peek().copied().filter(char::is_ascii_digit) {
                        digits.push(d);
                        chars.next();
                    }
                    if digits.is_empty() {
                        out.push('$');
                        continue;
                    }
                    let n: usize = digits
                        .parse()
                        .map_err(|_| DriverError::Internal(format!("bad placeholder ${digits}")))?;
                    let Some(index) = n.checked_sub(1) else {
                        return Err(DriverError::Internal("bind placeholders start at $1".into()));
                    };
                    let Some(value) = params.get(index) else {
                        return Err(DriverError::Internal(format!(
                            "bind parameter ${n} out of range (have {})",
                            params.len()
                        )));
                    };
                    out.push_str(&literal(value)?);
                    used[index] = true;
                }
                _ => out.push(ch),
            },
        }
    }

    if let Some(unused) = used.iter().position(|u| !u) {
        return Err(DriverError::Internal(format!(
            "bind parameter {} of {} was never referenced",
            unused + 1,
            params.len()
        )));
    }
    Ok(out)
}

/// The `clickhouse` crate treats every `?` in a query template as one of
/// its own bind markers and `??` as an escaped literal. Statements this
/// driver sends are already fully rendered, so any `?` left in them is
/// data: a value inlined by `bind_placeholders`, or a question mark the
/// user typed in the SQL editor. Without escaping, the crate rejects the
/// query as having unbound arguments before it ever reaches the server.
fn escape_bind_markers(sql: &str) -> String {
    sql.replace('?', "??")
}

/// ClickHouse error codes that mean the credentials were rejected.
/// 192 UNKNOWN_USER, 193 WRONG_PASSWORD, 194 REQUIRED_PASSWORD,
/// 497 ACCESS_DENIED, 516 AUTHENTICATION_FAILED.
const AUTH_CODES: [&str; 5] = ["code: 192", "code: 193", "code: 194", "code: 497", "code: 516"];

fn answered_without_tls(err: &clickhouse::error::Error) -> bool {
    let chain = error_chain_text(err).to_ascii_lowercase();
    chain.contains("invalidcontenttype") || chain.contains("corrupt message of type invalidcontent")
}

fn map_clickhouse_connect_error(err: clickhouse::error::Error, verifies_cert: bool) -> DriverError {
    if answered_without_tls(&err) {
        return DriverError::Tls("the server does not use TLS; it answered in plain text".into());
    }
    let is_ambiguous_network_disconnect = matches!(&err, clickhouse::error::Error::Network(_));
    match map_clickhouse_error_in_context(err, true) {
        DriverError::Disconnected if verifies_cert && is_ambiguous_network_disconnect => {
            DriverError::Tls("certificate hostname mismatch; connection closed during TLS verification".into())
        }
        other => other,
    }
}

fn map_clickhouse_error(err: clickhouse::error::Error) -> DriverError {
    map_clickhouse_error_in_context(err, false)
}

fn map_clickhouse_error_in_context(err: clickhouse::error::Error, connecting: bool) -> DriverError {
    let chain = error_chain_text(&err);
    let lower = chain.to_ascii_lowercase();
    match &err {
        clickhouse::error::Error::Network(_) => {
            if looks_like_tls_failure(&lower) {
                DriverError::Tls(chain)
            } else if connecting && (lower.contains("connection refused") || lower.contains("connect error")) {
                DriverError::ConnectionRefused
            } else {
                DriverError::Disconnected
            }
        }
        clickhouse::error::Error::TimedOut => DriverError::Disconnected,
        _ => {
            if AUTH_CODES.iter().any(|code| lower.contains(code)) {
                DriverError::AuthFailed
            } else {
                DriverError::Query {
                    message: err.to_string(),
                    sqlstate: None,
                    position: None,
                    hint: None,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
