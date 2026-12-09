use bookie_core::redis_command::split_redis_cli;
use std::time::Duration;

use async_trait::async_trait;
use redis::aio::ConnectionManager;
use redis::{AsyncCommands, Client, IntoConnectionInfo, RedisError, TlsCertificates, Value as RedisValue};
use secrecy::ExposeSecret;
use tokio::sync::Mutex;

use bookie_core::{
    ColumnInfo, ConnectOptions, Connection, DataModel, DatabaseDriver, DriverError, ExecResult, MAX_QUERY_RESULT_BYTES,
    MAX_QUERY_ROWS, OperationControl, QueryResult, QueryResultBudget, QueryRows, TableInfo, Value, error_chain_text,
    looks_like_tls_failure,
};

mod pubsub;
mod value;
pub use pubsub::{MAX_SAMPLE_MESSAGES, PubSubMessage, PubSubSample, check_request, follow_pubsub, sample_pubsub};

pub struct RedisDriver;

#[async_trait]
impl DatabaseDriver for RedisDriver {
    fn id(&self) -> &'static str {
        "redis"
    }

    fn display_name(&self) -> &'static str {
        "Redis"
    }

    fn data_model(&self) -> DataModel {
        DataModel::KeyValue
    }

    fn default_port(&self) -> u16 {
        6379
    }

    fn supports_browse_filters(&self) -> bool {
        false
    }

    fn default_database(&self) -> &'static str {
        "0"
    }

    fn default_username(&self) -> &'static str {
        "default"
    }

    async fn connect(&self, opts: ConnectOptions) -> Result<Box<dyn Connection>, DriverError> {
        opts.tls.reject_unsupported_fingerprint()?;
        let verifies = opts.tls.mode.verifies_cert();
        let client = build_client(&opts)?;
        let manager = match tokio::time::timeout(CONNECT_TIMEOUT, establish_connection_manager(client.clone())).await {
            Ok(result) => result.map_err(|err| map_redis_connect_error(err, verifies))?,
            Err(_) => return Err(DriverError::ConnectionRefused),
        };
        Ok(Box::new(RedisConnection {
            conn: Mutex::new(manager),
            db_count: 16,
            browse_client: client,
        }))
    }
}

fn build_client(opts: &ConnectOptions) -> Result<Client, DriverError> {
    let verifies = opts.tls.mode.verifies_cert();
    let info = connection_url(opts)?
        .into_connection_info()
        .map_err(|err| map_redis_connect_error(err, verifies))?
        .set_tcp_settings(tcp_settings());
    if opts.tls.mode.encrypts() {
        Client::build_with_tls(info, tls_certificates_for(opts, verifies)?)
            .map_err(|err| map_redis_connect_error(err, verifies))
    } else {
        Client::open(info).map_err(|err| map_redis_connect_error(err, verifies))
    }
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Builds the TLS certificates the client dials with. `verify_host` pins
/// certificate verification to the database's own hostname rather than
/// `opts.host`, which can be an SSH tunnel's `127.0.0.1`.
fn tls_certificates_for(opts: &ConnectOptions, verifies: bool) -> Result<TlsCertificates, DriverError> {
    Ok(TlsCertificates {
        client_tls: None,
        root_cert: root_certificate(&opts.tls, verifies)?,
        verify_host: verifies.then(|| opts.service_address().0.to_string()),
    })
}

/// Read the certificate authority the connection names. Only a verifying mode
/// consults it, so an encrypt-only session never fails on a path it ignores.
fn root_certificate(config: &bookie_core::TlsConfig, verifies: bool) -> Result<Option<Vec<u8>>, DriverError> {
    if !verifies {
        return Ok(None);
    }
    let Some(path) = &config.root_cert else {
        return Ok(None);
    };
    std::fs::read(path).map(Some).map_err(|error| {
        DriverError::Tls(format!(
            "cannot read the certificate authority at {}: {error}",
            path.display()
        ))
    })
}

struct RedisConnection {
    conn: Mutex<ConnectionManager>,
    db_count: usize,
    // Never clone the normal ConnectionManager for browsing: clones share SELECT state.
    browse_client: Client,
}

fn redis_columns() -> Vec<ColumnInfo> {
    vec![
        redis_column("Key", "string", false, true),
        redis_column("Type", "string", false, false),
        redis_column("TTL", "integer", false, false),
        redis_column("Cardinality", "integer", true, false),
        redis_column("Value", "string", true, false),
    ]
}

fn redis_column(name: &str, data_type: &str, nullable: bool, primary_key: bool) -> ColumnInfo {
    ColumnInfo {
        name: name.into(),
        data_type: data_type.into(),
        nullable,
        primary_key,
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

#[async_trait]
impl Connection for RedisConnection {
    async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError> {
        let mut conn = self.conn.lock().await;
        let count = match redis::cmd("CONFIG")
            .arg("GET")
            .arg("databases")
            .query_async::<Vec<String>>(&mut *conn)
            .await
        {
            Ok(pairs) => pairs
                .get(1)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(self.db_count),
            Err(_) => self.db_count,
        };
        Ok((0..count)
            .map(|i| TableInfo {
                schema: None,
                name: format!("db{i}"),
            })
            .collect())
    }

    async fn list_tables_bounded_controlled(
        &self,
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        self.list_tables_excluding_bounded_controlled(&[], control).await
    }

    async fn list_tables_for_schema_bounded_controlled(
        &self,
        _: &str,
        _: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        Ok(bookie_core::CatalogListing {
            items: Vec::new(),
            truncated: false,
        })
    }

    async fn list_tables_excluding_bounded_controlled(
        &self,
        _schemas: &[String],
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        bookie_core::run_controlled(
            async {
                let mut conn = self.conn.lock().await;
                let count = match redis::cmd("CONFIG")
                    .arg("GET")
                    .arg("databases")
                    .query_async::<Vec<String>>(&mut *conn)
                    .await
                {
                    Ok(pairs) => pairs
                        .get(1)
                        .and_then(|s| s.parse::<usize>().ok())
                        .unwrap_or(self.db_count),
                    Err(_) => self.db_count,
                };
                Ok(bookie_core::CatalogListing::from_lookahead(
                    (0..count.min(bookie_core::CATALOG_OBJECT_LIMIT + 1))
                        .map(|index| TableInfo {
                            schema: None,
                            name: format!("db{index}"),
                        })
                        .collect(),
                    bookie_core::CATALOG_OBJECT_LIMIT,
                ))
            },
            control,
        )
        .await
    }

    async fn fetch_columns(&self, _schema: Option<&str>, _table: &str) -> Result<Vec<ColumnInfo>, DriverError> {
        Ok(redis_columns())
    }

    async fn fetch_rows(
        &self,
        _schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
    ) -> Result<QueryResult, DriverError> {
        let db = parse_db_name(table)?;
        let mut conn = value::browse_connection(self, db).await?;
        fetch_page(&mut conn, offset, limit).await
    }

    async fn query_params(&self, sql: &str, params: &[Value]) -> Result<QueryResult, DriverError> {
        if params.is_empty() {
            return self.query(sql).await;
        }
        let Some(query) = value::parse_value_query(sql, params) else {
            return Err(DriverError::Unsupported(
                "Redis bound reads support the Value column for one key".into(),
            ));
        };
        value::fetch_string_value(self, query).await
    }

    async fn query(&self, sql: &str) -> Result<QueryResult, DriverError> {
        let trimmed = sql.trim();
        if trimmed.is_empty() {
            return Ok(QueryResult {
                columns: Vec::new(),
                rows: Vec::new().into(),
                truncated: false,
            });
        }
        let mut conn = self.conn.lock().await;
        let args = split_redis_cli(trimmed).map_err(DriverError::query)?;
        if args.is_empty() {
            return Err(DriverError::query("empty Redis command"));
        }
        if is_redis_stream_command(&args) {
            return Err(DriverError::Unsupported(
                "Redis Pub/Sub, MONITOR, and client tracking streams are not supported by the request/response query interface".into(),
            ));
        }
        let command =
            std::str::from_utf8(&args[0]).map_err(|_| DriverError::query("Redis command names must be valid UTF-8"))?;
        let mut cmd = redis::cmd(command);
        for arg in &args[1..] {
            cmd.arg(arg.as_slice());
        }
        let value: RedisValue = cmd.query_async(&mut *conn).await.map_err(map_redis_error)?;
        Ok(redis_value_to_result(value))
    }

    async fn insert_key_values_controlled(
        &self,
        database: &str,
        items: &[bookie_core::import::KeyValueItem<'_>],
        control: &bookie_core::OperationControl,
    ) -> Result<u64, DriverError> {
        let database = bookie_core::import::validate_key_value_batch(database, items)
            .map_err(|error| DriverError::Unsupported(error.to_string()))?;
        let mut connection =
            bookie_core::run_controlled_setup(value::browse_connection(self, database), control).await??;
        for (index, item) in items.iter().enumerate() {
            let response = bookie_core::run_controlled(
                async {
                    redis::cmd("SET")
                        .arg(item.key)
                        .arg(item.value)
                        .arg("NX")
                        .query_async::<Option<String>>(&mut connection)
                        .await
                        .map_err(|_| DriverError::OperationOutcomeUnknown {
                            source: Box::new(DriverError::Internal("key-value import failed after dispatch".into())),
                        })
                },
                control,
            )
            .await;
            let error = match response {
                Ok(Some(_)) => continue,
                Ok(None) => DriverError::query("an import key already exists"),
                Err(error) => error,
            };
            return if index == 0 {
                Err(error)
            } else {
                Err(DriverError::PartiallyApplied {
                    statement_index: index,
                    source: Box::new(error),
                })
            };
        }
        Ok(items.len() as u64)
    }

    async fn execute(&self, sql: &str) -> Result<ExecResult, DriverError> {
        let result = self.query(sql).await?;
        Ok(ExecResult {
            rows_affected: result.rows.len() as u64,
        })
    }

    async fn execute_params(&self, sql: &str, params: &[Value]) -> Result<ExecResult, DriverError> {
        if params.is_empty() {
            return self.execute(sql).await;
        }
        Err(DriverError::Unsupported(
            "Redis execute_params does not support bound parameters".into(),
        ))
    }

    async fn execute_in_transaction(&self, statements: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError> {
        let mut affected = Vec::with_capacity(statements.len());
        for (idx, (sql, params)) in statements.iter().enumerate() {
            match self.execute_params(sql, params).await {
                Ok(res) => affected.push(res.rows_affected),
                Err(e) => {
                    return Err(DriverError::non_atomic_batch_failure(idx, e));
                }
            }
        }
        Ok(affected)
    }

    async fn ping(&self) -> Result<(), DriverError> {
        let mut conn = self.conn.lock().await;
        redis::cmd("PING")
            .query_async::<String>(&mut *conn)
            .await
            .map_err(map_redis_error)?;
        Ok(())
    }

    async fn server_version(&self) -> Result<Option<String>, DriverError> {
        let mut conn = self.conn.lock().await;
        let info: String = redis::cmd("INFO")
            .arg("server")
            .query_async(&mut *conn)
            .await
            .map_err(map_redis_error)?;
        let version = info
            .lines()
            .find_map(|line| line.strip_prefix("redis_version:").map(str::trim).map(str::to_string));
        Ok(version.map(|v| format!("Redis {v}")))
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

async fn fetch_page(
    conn: &mut redis::aio::MultiplexedConnection,
    offset: u64,
    limit: u64,
) -> Result<QueryResult, DriverError> {
    let keys = scan_keys(conn, "*", scan_target(offset, limit)?).await?;
    let skip = offset as usize;
    let page: Vec<Vec<u8>> = keys.into_iter().skip(skip).take(limit as usize).collect();
    let mut rows = QueryRows::with_capacity(page.len(), 0);
    let mut decoded = Vec::with_capacity(4);
    for key in page {
        key_row_into(conn, &key, &mut decoded).await?;
        rows.push_row(&mut decoded);
    }
    Ok(QueryResult {
        columns: redis_columns(),
        rows,
        truncated: false,
    })
}

fn extend_unique(keys: &mut Vec<Vec<u8>>, seen: &mut std::collections::HashSet<Vec<u8>>, batch: Vec<Vec<u8>>) {
    keys.extend(batch.into_iter().filter(|key| seen.insert(key.clone())));
}

fn scan_target(offset: u64, limit: u64) -> Result<usize, DriverError> {
    offset
        .checked_add(limit)
        .and_then(|end| usize::try_from(end).ok())
        .ok_or_else(|| {
            DriverError::Unsupported("the requested page lies beyond what Redis browsing can address".into())
        })
}

async fn scan_keys(
    conn: &mut redis::aio::MultiplexedConnection,
    pattern: &str,
    limit: usize,
) -> Result<Vec<Vec<u8>>, DriverError> {
    let mut cursor: u64 = 0;
    let mut keys = Vec::new();
    let mut seen = std::collections::HashSet::new();
    loop {
        let (next, batch): (u64, Vec<Vec<u8>>) = redis::cmd("SCAN")
            .arg(cursor)
            .arg("MATCH")
            .arg(pattern)
            .arg("COUNT")
            .arg(100)
            .query_async(conn)
            .await
            .map_err(map_redis_error)?;
        extend_unique(&mut keys, &mut seen, batch);
        cursor = next;
        if cursor == 0 || keys.len() >= limit {
            break;
        }
    }
    keys.truncate(limit);
    Ok(keys)
}

const PREVIEW_BYTES: isize = 4096;
const COLLECTION_PREVIEW_OMITTED: &str = "Redis collection preview omitted";

async fn string_preview(conn: &mut redis::aio::MultiplexedConnection, key: &[u8]) -> Result<Value, DriverError> {
    let (exists, bytes, length): (u8, Option<Vec<u8>>, u64) = redis::pipe()
        .cmd("EXISTS")
        .arg(key)
        .cmd("GETRANGE")
        .arg(key)
        .arg(0)
        .arg(PREVIEW_BYTES - 1)
        .cmd("STRLEN")
        .arg(key)
        .query_async(conn)
        .await
        .map_err(map_redis_error)?;
    if exists == 0 {
        return Err(DriverError::Unsupported(
            "Redis string changed while its preview was being read".into(),
        ));
    }
    let bytes = bytes
        .ok_or_else(|| DriverError::Unsupported("Redis string changed while its preview was being read".into()))?;
    let expected_len = length.min(PREVIEW_BYTES as u64);
    if bytes.len() as u64 != expected_len {
        return Err(DriverError::Unsupported(
            "Redis string changed while its preview was being read".into(),
        ));
    }
    if length <= PREVIEW_BYTES as u64 {
        return Ok(bytes_to_value(bytes));
    }
    let prefix = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => format!("{:?}", error.into_bytes()),
    };
    Ok(bookie_core::partial_value(length, &prefix))
}

async fn key_row_into(
    conn: &mut redis::aio::MultiplexedConnection,
    key: &[u8],
    row: &mut Vec<Value>,
) -> Result<(), DriverError> {
    let key_type: String = conn.key_type(key).await.map_err(map_redis_error)?;
    let ttl: i64 = conn.ttl(key).await.map_err(map_redis_error)?;
    let cardinality = match collection_count_command(&key_type) {
        Some(command) => {
            let count: i64 = redis::cmd(command)
                .arg(key)
                .query_async(conn)
                .await
                .map_err(map_redis_error)?;
            Value::Int(count)
        }
        None => Value::Null,
    };
    let preview = match key_type.as_str() {
        "string" => string_preview(conn, key).await?,
        "hash" | "list" | "set" | "zset" => Value::Undecodable(COLLECTION_PREVIEW_OMITTED.into()),
        other => Value::Undecodable(format!("Redis {other} value preview unavailable")),
    };
    row.extend([
        bytes_to_value(key.to_vec()),
        Value::Text(key_type),
        Value::Int(ttl),
        cardinality,
        preview,
    ]);
    Ok(())
}

fn collection_count_command(key_type: &str) -> Option<&'static str> {
    match key_type {
        "hash" => Some("HLEN"),
        "list" => Some("LLEN"),
        "set" => Some("SCARD"),
        "zset" => Some("ZCARD"),
        _ => None,
    }
}

fn redis_value_to_result(value: RedisValue) -> QueryResult {
    match value {
        RedisValue::Nil => QueryResult {
            columns: vec![text_col("result")],
            rows: vec![vec![Value::Null]].into(),
            truncated: false,
        },
        RedisValue::Okay => QueryResult {
            columns: vec![text_col("result")],
            rows: vec![vec![Value::Text("OK".into())]].into(),
            truncated: false,
        },
        RedisValue::SimpleString(s) => QueryResult {
            columns: vec![text_col("result")],
            rows: vec![vec![Value::Text(s)]].into(),
            truncated: false,
        },
        RedisValue::Int(i) => QueryResult {
            columns: vec![ColumnInfo {
                name: "result".into(),
                data_type: "integer".into(),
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
            }],
            rows: vec![vec![Value::Int(i)]].into(),
            truncated: false,
        },
        RedisValue::Double(f) => QueryResult {
            columns: vec![ColumnInfo {
                name: "result".into(),
                data_type: "double".into(),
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
            }],
            rows: vec![vec![Value::Float(f)]].into(),
            truncated: false,
        },
        RedisValue::Boolean(b) => QueryResult {
            columns: vec![ColumnInfo {
                name: "result".into(),
                data_type: "boolean".into(),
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
            }],
            rows: vec![vec![Value::Bool(b)]].into(),
            truncated: false,
        },
        RedisValue::BulkString(bytes) => QueryResult {
            columns: vec![text_col("result")],
            rows: vec![vec![bytes_to_value(bytes)]].into(),
            truncated: false,
        },
        RedisValue::Array(items) | RedisValue::Set(items) => {
            let mut rows = QueryRows::with_capacity(items.len().min(MAX_QUERY_ROWS), 0);
            let mut decoded = Vec::with_capacity(1);
            let mut budget = QueryResultBudget::default();
            let mut truncated = false;
            for item in items {
                if rows.len() >= MAX_QUERY_ROWS {
                    truncated = true;
                    break;
                }
                decoded.clear();
                decoded.push(redis_scalar(item));
                if !budget.admit(&decoded) {
                    truncated = true;
                    break;
                }
                rows.push_row(&mut decoded);
            }
            QueryResult {
                columns: vec![text_col("value")],
                rows,
                truncated,
            }
        }
        RedisValue::Map(pairs) => {
            let mut rows = QueryRows::with_capacity(pairs.len().min(MAX_QUERY_ROWS), 0);
            let mut decoded = Vec::with_capacity(2);
            let mut budget = QueryResultBudget::default();
            let mut truncated = false;
            for (key, value) in pairs {
                decoded.clear();
                decoded.extend([redis_scalar(key), redis_scalar(value)]);
                if !budget.admit(&decoded) {
                    truncated = true;
                    break;
                }
                rows.push_row(&mut decoded);
            }
            QueryResult {
                columns: vec![text_col("key"), text_col("value")],
                rows,
                truncated,
            }
        }
        RedisValue::VerbatimString { text, .. } => QueryResult {
            columns: vec![text_col("result")],
            rows: vec![vec![Value::Text(text)]].into(),
            truncated: false,
        },
        other => QueryResult {
            columns: vec![text_col("result")],
            rows: vec![vec![redis_scalar(other)]].into(),
            truncated: false,
        },
    }
}

fn is_redis_stream_command(args: &[Vec<u8>]) -> bool {
    let Some(command) = args.first().and_then(|value| std::str::from_utf8(value).ok()) else {
        return false;
    };
    if matches!(
        command.to_ascii_uppercase().as_str(),
        "SUBSCRIBE" | "PSUBSCRIBE" | "SSUBSCRIBE" | "UNSUBSCRIBE" | "PUNSUBSCRIBE" | "SUNSUBSCRIBE" | "MONITOR"
    ) {
        return true;
    }
    command.eq_ignore_ascii_case("CLIENT")
        && args.get(1).is_some_and(|arg| arg.eq_ignore_ascii_case(b"TRACKING"))
        && args.get(2).is_some_and(|arg| arg.eq_ignore_ascii_case(b"ON"))
}

fn text_col(name: &str) -> ColumnInfo {
    ColumnInfo {
        name: name.into(),
        data_type: "string".into(),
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

fn redis_scalar(value: RedisValue) -> Value {
    match value {
        RedisValue::Nil => Value::Null,
        RedisValue::Int(i) => Value::Int(i),
        RedisValue::Double(f) => Value::Float(f),
        RedisValue::Boolean(b) => Value::Bool(b),
        RedisValue::SimpleString(s) => Value::Text(s),
        RedisValue::BulkString(b) => bytes_to_value(b),
        RedisValue::Okay => Value::Text("OK".into()),
        RedisValue::VerbatimString { text, .. } => Value::Text(text),
        RedisValue::Array(_)
        | RedisValue::Map(_)
        | RedisValue::Set(_)
        | RedisValue::Attribute { .. }
        | RedisValue::Push { .. }
        | RedisValue::ServerError(_) => Value::Json(Box::new(redis_value_to_json(value))),
        RedisValue::BigNumber(value) => Value::Text(value.to_string()),
        _ => Value::Undecodable("unknown Redis reply kind".into()),
    }
}

fn redis_value_to_json(value: RedisValue) -> serde_json::Value {
    match value {
        RedisValue::Nil => serde_json::Value::Null,
        RedisValue::Int(value) => serde_json::json!(value),
        RedisValue::Double(value) => serde_json::Number::from_f64(value)
            .map(serde_json::Value::Number)
            .unwrap_or_else(|| serde_json::json!({"$redisDouble": value.to_string()})),
        RedisValue::Boolean(value) => serde_json::json!(value),
        RedisValue::SimpleString(value) => serde_json::json!(value),
        RedisValue::Okay => serde_json::json!("OK"),
        RedisValue::BulkString(bytes) => bytes_to_json(bytes),
        RedisValue::Array(items) => serde_json::Value::Array(items.into_iter().map(redis_value_to_json).collect()),
        RedisValue::Set(items) => serde_json::json!({
            "$redisSet": items.into_iter().map(redis_value_to_json).collect::<Vec<_>>()
        }),
        RedisValue::Map(pairs) => serde_json::json!({
            "$redisMap": pairs
                .into_iter()
                .map(|(key, value)| [redis_value_to_json(key), redis_value_to_json(value)])
                .collect::<Vec<_>>()
        }),
        RedisValue::Attribute { data, attributes } => serde_json::json!({
            "$redisAttribute": {
                "data": redis_value_to_json(*data),
                "attributes": attributes
                    .into_iter()
                    .map(|(key, value)| [redis_value_to_json(key), redis_value_to_json(value)])
                    .collect::<Vec<_>>()
            }
        }),
        RedisValue::VerbatimString { format, text } => serde_json::json!({
            "$redisVerbatim": {"format": format!("{format:?}"), "text": text}
        }),
        RedisValue::BigNumber(value) => serde_json::json!({"$redisBigNumber": value.to_string()}),
        RedisValue::Push { kind, data } => serde_json::json!({
            "$redisPush": {
                "kind": format!("{kind:?}"),
                "data": data.into_iter().map(redis_value_to_json).collect::<Vec<_>>()
            }
        }),
        RedisValue::ServerError(error) => serde_json::json!({"$redisServerError": error.to_string()}),
        _ => serde_json::json!({"$redisUnsupportedReply": "unknown RESP value kind"}),
    }
}

fn bytes_to_json(bytes: Vec<u8>) -> serde_json::Value {
    match String::from_utf8(bytes) {
        Ok(text) => serde_json::json!(text),
        Err(error) => {
            let hex = error
                .into_bytes()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            serde_json::json!({"$redisBytes": hex})
        }
    }
}

fn bytes_to_value(bytes: Vec<u8>) -> Value {
    match String::from_utf8(bytes) {
        Ok(text) => Value::Text(text),
        Err(error) => Value::Bytes(error.into_bytes()),
    }
}

fn parse_db_name(table: &str) -> Result<u8, DriverError> {
    let stripped = table.strip_prefix("db").unwrap_or(table);
    stripped
        .parse::<u8>()
        .map_err(|_| DriverError::query(format!("invalid Redis database name: {table}")))
}

fn connection_url(opts: &ConnectOptions) -> Result<String, DriverError> {
    let scheme = match opts.tls.mode {
        bookie_core::TlsMode::Disabled => "redis",
        _ => "rediss",
    };
    let password = opts.password.expose_secret();
    let auth = if !opts.username.is_empty() && !password.is_empty() {
        format!("{}:{}@", urlencoding_lite(&opts.username), urlencoding_lite(password))
    } else if !password.is_empty() {
        format!(":{}@", urlencoding_lite(password))
    } else {
        String::new()
    };
    let host =
        bookie_core::uri_host(&opts.host).ok_or_else(|| DriverError::Unsupported("invalid Redis host".into()))?;
    let db_index = parse_db_index(&opts.database)?;
    let verifies = opts.tls.mode.verifies_cert();
    let suffix = if opts.tls.mode.encrypts() && !verifies {
        "#insecure"
    } else {
        ""
    };
    Ok(format!("{scheme}://{auth}{host}:{}/{}{suffix}", opts.port, db_index))
}

/// An empty database means "use Redis's default (0)". Anything else must be
/// a plain non-negative integer -- `"12 "`, `"db3"` and similar previously
/// fell back to db 0 silently, which is usually the production database.
fn parse_db_index(database: &str) -> Result<u8, DriverError> {
    let trimmed = database.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    trimmed
        .parse::<u8>()
        .map_err(|_| DriverError::Unsupported(format!("'{database}' is not a valid Redis database index")))
}

fn urlencoding_lite(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn tcp_settings() -> redis::io::tcp::TcpSettings {
    use redis::io::tcp::socket2::TcpKeepalive;
    redis::io::tcp::TcpSettings::default().set_keepalive(
        TcpKeepalive::new()
            .with_time(std::time::Duration::from_secs(30))
            .with_interval(std::time::Duration::from_secs(10)),
    )
}

async fn establish_connection_manager(client: Client) -> Result<ConnectionManager, RedisError> {
    client.get_multiplexed_async_connection().await?;
    ConnectionManager::new(client).await
}

fn redis_error_can_hide_tls(err: &RedisError) -> bool {
    matches!(err.kind(), redis::ErrorKind::Io | redis::ErrorKind::Client)
        || err.is_connection_refusal()
        || err.is_connection_dropped()
        || err.is_timeout()
}

fn map_redis_error(err: RedisError) -> DriverError {
    map_redis_error_in_context(err, false, false)
}

fn map_redis_connect_error(err: RedisError, verifies_cert: bool) -> DriverError {
    map_redis_error_in_context(err, true, verifies_cert)
}

fn map_redis_error_in_context(err: RedisError, connecting: bool, verifies_cert: bool) -> DriverError {
    let chain = error_chain_text(&err);
    if redis_error_can_hide_tls(&err) && looks_like_tls_failure(&chain) {
        return DriverError::Tls(chain);
    }
    let msg = err.to_string();
    if msg.contains("Connection refused") || err.is_connection_refusal() {
        if connecting {
            DriverError::ConnectionRefused
        } else {
            DriverError::Disconnected
        }
    } else if err.kind() == redis::ErrorKind::AuthenticationFailed
        || msg.contains("NOAUTH")
        || msg.contains("WRONGPASS")
        || msg.contains("invalid password")
    {
        DriverError::AuthFailed
    } else if verifies_cert && err.is_connection_dropped() {
        DriverError::Tls("certificate hostname mismatch; connection closed during TLS verification".into())
    } else if err.kind() == redis::ErrorKind::Io {
        if connecting {
            DriverError::ConnectionRefused
        } else {
            DriverError::Disconnected
        }
    } else {
        DriverError::query(msg)
    }
}

#[cfg(test)]
mod tests;
