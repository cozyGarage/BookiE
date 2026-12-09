use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use futures::TryStreamExt;
use secrecy::ExposeSecret;
use tiberius::{AuthMethod, Client, Column, ColumnType, Config, EncryptionLevel, QueryItem, ToSql};
use tokio::net::TcpStream;
use tokio::sync::{MappedMutexGuard, Mutex, Notify};
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

use bookie_core::sql_dialect::{build_order_and_pagination, qualified_table};
use bookie_core::{
    AuthMode, CatalogObject, CatalogObjectKind, ColumnInfo, ConnectOptions, Connection, DatabaseDriver, DriverError,
    DriverValueInputCapabilities, ExecResult, ForeignKeyInfo, InboundForeignKeyInfo, IndexInfo, MAX_QUERY_ROWS,
    OperationControl, QueryResult, QueryResultBatch, QueryResultBudget, ServerMessages, TableInfo, Value,
    check_pre_dispatch, run_server_cancellable,
};
use errors::*;
use schema_types::*;

mod attention;
mod catalog;
mod codec;
mod errors;
mod info;
mod schema_types;
mod session;
mod snapshot;
mod variant_guard;
mod view_editability;
mod zoned;

pub(crate) type MssqlClient = Client<Compat<TcpStream>>;

/// Matches the `acquire_timeout` the sqlx-backed drivers give their
/// pools, so a dead host fails at the same speed on every engine.
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
static KERBEROS_CONNECTING: AtomicBool = AtomicBool::new(false);

struct KerberosAttempt;

impl KerberosAttempt {
    fn acquire() -> Result<Self, DriverError> {
        KERBEROS_CONNECTING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| Self)
            .map_err(|_| DriverError::IntegratedAuth("another Kerberos connection attempt is still running".into()))
    }
}

impl Drop for KerberosAttempt {
    fn drop(&mut self) {
        KERBEROS_CONNECTING.store(false, Ordering::Release);
    }
}

pub struct MssqlDriver;

#[async_trait]
impl DatabaseDriver for MssqlDriver {
    fn supports_table_row_estimates(&self) -> bool {
        true
    }

    fn value_input_capabilities(&self) -> DriverValueInputCapabilities {
        DriverValueInputCapabilities {
            datetimeoffset_input: true,
            ..DriverValueInputCapabilities::default()
        }
    }

    fn supports_database_listing(&self) -> bool {
        true
    }

    fn snapshot_support(&self) -> bookie_core::DatabaseSnapshotSupport {
        bookie_core::DatabaseSnapshotSupport::NativeSnapshot
    }

    fn snapshot_recovery_maintenance_database(&self, target_database: &str) -> Option<&'static str> {
        if ["master", "model", "tempdb"]
            .iter()
            .any(|name| target_database.eq_ignore_ascii_case(name))
        {
            None
        } else {
            Some("master")
        }
    }

    fn id(&self) -> &'static str {
        "mssql"
    }

    fn supports_value_search(&self) -> bool {
        true
    }
    fn supports_reverse_keyset(&self) -> bool {
        true
    }

    fn display_name(&self) -> &'static str {
        "SQL Server"
    }

    fn default_port(&self) -> u16 {
        1433
    }

    fn default_database(&self) -> &'static str {
        "master"
    }

    fn default_username(&self) -> &'static str {
        "sa"
    }

    fn ddl_is_transactional(&self) -> bool {
        true
    }

    fn supports_interactive_transactions(&self) -> bool {
        true
    }

    fn supports_updatable_views(&self) -> bool {
        true
    }

    fn supports_index_metadata(&self) -> bool {
        true
    }

    fn supports_foreign_key_metadata(&self) -> bool {
        true
    }

    fn catalog_object_kinds(&self) -> &'static [bookie_core::CatalogObjectKind] {
        catalog::SUPPORTED_KINDS
    }

    fn supports_integrated_auth(&self) -> bool {
        cfg!(feature = "kerberos")
    }

    fn supports_strict_encryption(&self) -> bool {
        true
    }

    async fn connect(&self, opts: ConnectOptions) -> Result<Box<dyn Connection>, DriverError> {
        opts.tls.reject_unsupported_fingerprint()?;
        let client = open_for(&opts).await?;
        Ok(Box::new(MssqlConnection::new(client, opts)))
    }
}

struct MssqlTarget {
    config: Config,
    dial_host: String,
    dial_port: u16,
    plaintext_fallback: bool,
}

const ENCRYPTION_DECLINED: &str = "the server does not offer the requested encryption";

fn build_target(opts: &ConnectOptions) -> Result<MssqlTarget, DriverError> {
    let (service_host, service_port) = opts.service_address();
    let mut config = Config::new();
    config.host(service_host);
    config.port(service_port);
    config.database(&opts.database);
    config.authentication(auth_method(opts)?);
    use bookie_core::TlsMode;
    let encryption = encryption_level(&opts.tls)?;
    config.encryption(encryption);
    match opts.tls.mode {
        TlsMode::Disabled | TlsMode::Prefer | TlsMode::Require => config.trust_cert(),
        TlsMode::VerifyCa | TlsMode::VerifyFull => {
            if let Some(root_cert) = &opts.tls.root_cert {
                config.trust_cert_ca(root_cert.display().to_string());
            }
        }
    }

    Ok(MssqlTarget {
        config,
        dial_host: dial_host(&opts.host).to_string(),
        dial_port: opts.port,
        plaintext_fallback: opts.tls.mode == TlsMode::Prefer,
    })
}

fn encryption_level(tls: &bookie_core::TlsConfig) -> Result<EncryptionLevel, DriverError> {
    use bookie_core::TlsMode;
    match (tls.mode, tls.strict_encryption) {
        (TlsMode::Disabled | TlsMode::Prefer, true) => Err(DriverError::Tls(
            "strict encryption cannot be combined with the Disabled or Prefer TLS mode".into(),
        )),
        (_, true) => Ok(EncryptionLevel::Strict),
        (TlsMode::Disabled, false) => Ok(EncryptionLevel::Off),
        (_, false) => Ok(EncryptionLevel::Required),
    }
}

fn auth_method(opts: &ConnectOptions) -> Result<AuthMethod, DriverError> {
    match opts.auth_mode {
        AuthMode::Password => Ok(AuthMethod::sql_server(&opts.username, opts.password.expose_secret())),
        #[cfg(feature = "kerberos")]
        AuthMode::Kerberos => Ok(AuthMethod::Integrated),
        #[cfg(not(feature = "kerberos"))]
        AuthMode::Kerberos => Err(DriverError::IntegratedAuth(
            "Kerberos support is not enabled in this build".into(),
        )),
    }
}

fn dial_host(host: &str) -> &str {
    if host == "." { "localhost" } else { host }
}

pub(crate) async fn open_for(options: &ConnectOptions) -> Result<MssqlClient, DriverError> {
    let target = build_target(options)?;
    let plaintext_fallback = target.plaintext_fallback;
    match open_with_auth(options.auth_mode, target).await {
        Err(DriverError::Tls(message)) if plaintext_fallback && message == ENCRYPTION_DECLINED => {
            tracing::warn!("SQL Server offers no encryption; the Prefer TLS mode continues without it");
            let mut plain = build_target(options)?;
            plain.config.encryption(EncryptionLevel::NotSupported);
            open_with_auth(options.auth_mode, plain).await
        }
        other => other,
    }
}

async fn open_with_auth(mode: AuthMode, target: MssqlTarget) -> Result<MssqlClient, DriverError> {
    match mode {
        AuthMode::Password => tokio::time::timeout(CONNECT_TIMEOUT, open_client(target))
            .await
            .map_err(|_| DriverError::ConnectionRefused)?,
        AuthMode::Kerberos => open_kerberos_client(target).await,
    }
}

async fn open_kerberos_client(target: MssqlTarget) -> Result<MssqlClient, DriverError> {
    let attempt = KerberosAttempt::acquire()?;
    let handle = tokio::runtime::Handle::current();
    let connecting = tokio::task::spawn_blocking(move || {
        let _attempt = attempt;
        handle.block_on(connect_with_deadline(CONNECT_TIMEOUT, open_client(target)))
    });
    match tokio::time::timeout(CONNECT_TIMEOUT, connecting).await {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => Err(DriverError::Internal(error.to_string())),
        Err(_) => Err(DriverError::ConnectionRefused),
    }
}

async fn connect_with_deadline<F, T>(duration: std::time::Duration, connecting: F) -> Result<T, DriverError>
where
    F: std::future::Future<Output = Result<T, DriverError>>,
{
    tokio::time::timeout(duration, connecting)
        .await
        .map_err(|_| DriverError::ConnectionRefused)?
}

async fn open_client(target: MssqlTarget) -> Result<MssqlClient, DriverError> {
    let tcp = TcpStream::connect((target.dial_host.as_str(), target.dial_port))
        .await
        .map_err(map_io_error)?;
    tcp.set_nodelay(true).map_err(map_io_error)?;
    socket2::SockRef::from(&tcp)
        .set_tcp_keepalive(
            &socket2::TcpKeepalive::new()
                .with_time(std::time::Duration::from_secs(30))
                .with_interval(std::time::Duration::from_secs(10)),
        )
        .map_err(map_io_error)?;
    Client::connect(target.config, tcp.compat_write())
        .await
        .map_err(map_tiberius_error)
}

struct MssqlConnection {
    client: Mutex<Option<MssqlClient>>,
    usable: AtomicBool,
    fault: std::sync::Mutex<Option<Arc<Notify>>>,
    session_options: ConnectOptions,
}

impl MssqlConnection {
    fn new(client: MssqlClient, session_options: ConnectOptions) -> Self {
        Self {
            client: Mutex::new(Some(client)),
            usable: AtomicBool::new(true),
            fault: std::sync::Mutex::new(None),
            session_options,
        }
    }

    #[cfg(test)]
    fn unconnected() -> Self {
        Self {
            client: Mutex::new(None),
            usable: AtomicBool::new(true),
            fault: std::sync::Mutex::new(None),
            session_options: ConnectOptions::default(),
        }
    }

    async fn client(&self) -> Result<MappedMutexGuard<'_, MssqlClient>, DriverError> {
        if !self.usable.load(Ordering::Acquire) {
            return Err(DriverError::Disconnected);
        }
        let guard = self.client.lock().await;
        if !self.usable.load(Ordering::Acquire) {
            return Err(DriverError::Disconnected);
        }
        match tokio::sync::MutexGuard::try_map(guard, Option::as_mut) {
            Ok(client) => Ok(client),
            Err(_guard) => Err(DriverError::Disconnected),
        }
    }

    async fn list_relations(&self, catalog_view: &'static str) -> Result<Vec<TableInfo>, DriverError> {
        let sql = format!(
            "SELECT s.name AS schema_name, t.name AS table_name \
             FROM {catalog_view} t \
             JOIN sys.schemas s ON t.schema_id = s.schema_id \
             WHERE t.is_ms_shipped = 0 \
             ORDER BY s.name, t.name"
        );
        let mut client = self.client().await?;
        let result = self.query_result(&mut client, &sql, &[], MAX_QUERY_ROWS).await?;
        Ok(result
            .rows
            .iter()
            .filter_map(|row| {
                let name = as_text(row.get(1))?;
                Some(TableInfo {
                    schema: as_text(row.first()),
                    name,
                })
            })
            .collect())
    }

    async fn list_relations_bounded(
        &self,
        catalog_view: &'static str,
        excluded_schemas: &[String],
        included_schema: Option<&str>,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        let mut sql = format!(
            "SELECT TOP ({}) s.name AS schema_name, t.name AS table_name \
             FROM {catalog_view} t \
             JOIN sys.schemas s ON t.schema_id = s.schema_id \
             WHERE t.is_ms_shipped = 0",
            bookie_core::CATALOG_OBJECT_LIMIT + 1
        );
        let parameter_count = if excluded_schemas.len() > 2000 {
            usize::from(included_schema.is_some()) + 1
        } else {
            excluded_schemas.len() + usize::from(included_schema.is_some())
        };
        let mut params = Vec::with_capacity(parameter_count);
        append_schema_filters(&mut sql, &mut params, excluded_schemas, included_schema)?;
        sql.push_str(" ORDER BY s.name, t.name");
        let mut client = self.client().await?;
        let result = self
            .query_result(&mut client, &sql, &params, bookie_core::CATALOG_OBJECT_LIMIT + 1)
            .await?;
        let items = result
            .rows
            .iter()
            .filter_map(|row| {
                Some(TableInfo {
                    schema: as_text(row.first()),
                    name: as_text(row.get(1))?,
                })
            })
            .collect();
        Ok(bookie_core::CatalogListing::from_lookahead(
            items,
            bookie_core::CATALOG_OBJECT_LIMIT,
        ))
    }

    async fn run_abandonable<T, F>(&self, operation: F, control: &OperationControl) -> Result<T, DriverError>
    where
        F: std::future::Future<Output = Result<T, DriverError>>,
    {
        check_pre_dispatch(control)?;
        run_server_cancellable(operation, self.retire(), |_| false, control).await
    }

    async fn retire_if_unknown<T>(&self, result: Result<T, DriverError>) -> Result<T, DriverError> {
        if matches!(result, Err(DriverError::OperationOutcomeUnknown { .. })) {
            self.retire().await?;
        }
        result
    }

    async fn retire(&self) -> Result<(), DriverError> {
        self.usable.store(false, Ordering::Release);
        let guard = self.fault.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(fault) = guard.as_ref() {
            fault.notify_one();
        }
        Ok(())
    }

    async fn rollback_batch(&self, client: &mut MssqlClient, index: usize, source: DriverError) -> DriverError {
        match exec_simple(client, "IF @@TRANCOUNT > 0 ROLLBACK").await {
            Ok(()) => DriverError::Transaction {
                statement_index: index,
                source: Box::new(source),
            },
            Err(error) => {
                let _ = self.retire().await;
                DriverError::TransactionRollbackFailed {
                    statement_index: index,
                    source: Box::new(source),
                    rollback_error: Box::new(error),
                }
            }
        }
    }

    async fn run_transaction(
        &self,
        client: &mut MssqlClient,
        statements: &[(String, Vec<Value>)],
        expect_one: &[usize],
    ) -> Result<Vec<u64>, DriverError> {
        exec_simple(client, "BEGIN TRANSACTION").await?;
        let mut affected = Vec::with_capacity(statements.len());
        for (idx, (sql, params)) in statements.iter().enumerate() {
            let boxes = match boxed_params(params) {
                Ok(boxes) => boxes,
                Err(error) => {
                    return Err(self.rollback_batch(client, idx, error).await);
                }
            };
            let refs: Vec<&dyn ToSql> = boxes.iter().map(|b| &**b as &dyn ToSql).collect();
            match client.execute(sql.as_str(), &refs).await {
                Ok(res) => {
                    let total = res.total();
                    if expect_one.contains(&idx) && total != 1 {
                        return Err(self
                            .rollback_batch(client, idx, DriverError::ConcurrentModification)
                            .await);
                    }
                    affected.push(total);
                }
                Err(e) => {
                    return Err(self.rollback_batch(client, idx, map_tiberius_error(e)).await);
                }
            }
        }
        if let Err(error) = exec_simple(client, "COMMIT").await {
            self.retire().await?;
            return Err(DriverError::OperationOutcomeUnknown {
                source: Box::new(error),
            });
        }
        Ok(affected)
    }

    async fn query_result(
        &self,
        client: &mut MssqlClient,
        sql: &str,
        params: &[Value],
        limit: usize,
    ) -> Result<QueryResult, DriverError> {
        let result = match params.is_empty() {
            true => run_batch_sets(client, sql, limit, false)
                .await
                .map(QueryResultBatch::into_first),
            false => run_query(client, sql, params, limit).await,
        };
        if result.as_ref().is_err_and(variant_guard::is_unsupported_result) {
            self.retire().await?;
        }
        result
    }

    async fn query_result_sets(
        &self,
        client: &mut MssqlClient,
        sql: &str,
        params: &[Value],
        limit: usize,
    ) -> Result<QueryResultBatch, DriverError> {
        let result = match params.is_empty() {
            true => run_batch_sets(client, sql, limit, true).await,
            false => run_query_sets(client, sql, params, limit, true).await,
        };
        if result.as_ref().is_err_and(variant_guard::is_unsupported_result) {
            self.retire().await?;
        }
        result
    }
}

fn append_schema_filters(
    sql: &mut String,
    params: &mut Vec<Value>,
    excluded_schemas: &[String],
    included_schema: Option<&str>,
) -> Result<(), DriverError> {
    if let Some(schema) = included_schema {
        sql.push_str(&format!(" AND s.name = @P{}", params.len() + 1));
        params.push(Value::Text(schema.to_string()));
    }
    if excluded_schemas.len() <= 2000 {
        if !excluded_schemas.is_empty() {
            let placeholders = (params.len() + 1..=params.len() + excluded_schemas.len())
                .map(|index| format!("@P{index}"))
                .collect::<Vec<_>>()
                .join(", ");
            sql.push_str(&format!(" AND s.name NOT IN ({placeholders})"));
            params.extend(excluded_schemas.iter().cloned().map(Value::Text));
        }
    } else {
        let exclusions = serde_json::to_string(excluded_schemas)
            .map_err(|error| DriverError::Internal(format!("encode hidden schemas: {error}")))?;
        let parameter = params.len() + 1;
        sql.push_str(&format!(
            " AND NOT EXISTS (SELECT 1 FROM OPENJSON(@P{parameter}) hidden WHERE hidden.[value] = s.name)"
        ));
        params.push(Value::Text(exclusions));
    }
    Ok(())
}

#[async_trait]
impl Connection for MssqlConnection {
    fn attach_fault_notify(&self, notify: Arc<Notify>) {
        *self.fault.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(notify);
    }

    async fn open_session(&self) -> Result<Box<dyn bookie_core::Session>, DriverError> {
        session::open(&self.session_options).await
    }

    async fn list_collations(&self) -> Result<Vec<bookie_core::CollationInfo>, DriverError> {
        let sql = format!(
            "SELECT TOP {} name, CAST(COLLATIONPROPERTY(name, 'CodePage') AS varchar(10)),
                    CASE WHEN name = CAST(SERVERPROPERTY('Collation') AS nvarchar(128)) THEN '1' ELSE '0' END
             FROM sys.fn_helpcollations()
             ORDER BY CASE WHEN name = CAST(SERVERPROPERTY('Collation') AS nvarchar(128)) THEN 0 ELSE 1 END, name",
            bookie_core::MAX_COLLATIONS
        );
        let mut client = self.client().await?;
        let result = self
            .query_result(&mut client, &sql, &[], bookie_core::MAX_COLLATIONS)
            .await?;
        Ok(result
            .rows
            .iter()
            .filter_map(|row| {
                Some(bookie_core::CollationInfo {
                    name: as_text(row.first())?,
                    charset: as_text(row.get(1)).unwrap_or_default(),
                    is_default: as_text(row.get(2)).as_deref() == Some("1"),
                })
            })
            .collect())
    }

    async fn list_databases(&self) -> Result<Vec<String>, DriverError> {
        let sql = "SELECT name FROM sys.databases WHERE database_id > 4 AND HAS_DBACCESS(name) = 1 ORDER BY name";
        let mut client = self.client().await?;
        let result = self.query_result(&mut client, sql, &[], MAX_QUERY_ROWS).await?;
        Ok(result.rows.iter().filter_map(|row| as_text(row.first())).collect())
    }

    async fn list_databases_bounded_controlled(
        &self,
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<String>, DriverError> {
        let sql = format!(
            "SELECT TOP ({}) name FROM sys.databases \
             WHERE database_id > 4 AND HAS_DBACCESS(name) = 1 ORDER BY name",
            bookie_core::CATALOG_OBJECT_LIMIT + 1
        );
        let listing = self
            .run_abandonable(
                async {
                    let mut client = self.client().await?;
                    let result = self
                        .query_result(&mut client, &sql, &[], bookie_core::CATALOG_OBJECT_LIMIT + 1)
                        .await?;
                    Ok(bookie_core::CatalogListing::from_lookahead(
                        result.rows.iter().filter_map(|row| as_text(row.first())).collect(),
                        bookie_core::CATALOG_OBJECT_LIMIT,
                    ))
                },
                control,
            )
            .await;
        self.retire_if_unknown(listing).await
    }

    async fn table_sizes(&self, schema: Option<&str>) -> Result<Vec<bookie_core::TableSize>, DriverError> {
        let sql = "SELECT TOP (10000) s.name, t.name, COALESCE(SUM(CONVERT(bigint, a.used_pages)), 0) * 8192,
                (SELECT SUM(r.rows) FROM sys.partitions r
                 WHERE r.object_id = t.object_id AND r.index_id IN (0, 1)),
                (SELECT CONVERT(nvarchar(512), e.value) FROM sys.extended_properties e
                 WHERE e.class = 1 AND e.major_id = t.object_id AND e.minor_id = 0 AND e.name = N'MS_Description')
             FROM sys.tables t
             JOIN sys.schemas s ON s.schema_id = t.schema_id
             JOIN sys.partitions p ON p.object_id = t.object_id
             LEFT JOIN sys.allocation_units a
               ON (a.type IN (1, 3) AND a.container_id = p.hobt_id)
               OR (a.type = 2 AND a.container_id = p.partition_id)
             WHERE (@P1 IS NULL OR s.name = @P1)
             GROUP BY s.name, t.name, t.object_id
             ORDER BY s.name, t.name";
        let schema = schema.map_or(Value::Null, |schema| Value::Text(schema.to_string()));
        let mut client = self.client().await?;
        let result = self
            .query_result(&mut client, sql, &[schema], bookie_core::MAX_TABLE_SIZES)
            .await?;
        Ok(result
            .rows
            .iter()
            .filter_map(|row| {
                Some(bookie_core::TableSize {
                    comment: as_text(row.get(4)),
                    estimated_rows: match row.get(3) {
                        Some(Value::Int(rows)) => u64::try_from(*rows).ok(),
                        _ => None,
                    },
                    schema: as_text(row.first()),
                    name: as_text(row.get(1))?,
                    bytes: match row.get(2) {
                        Some(Value::Int(bytes)) => u64::try_from(*bytes).unwrap_or(0),
                        _ => 0,
                    },
                })
            })
            .collect())
    }

    async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError> {
        self.list_relations("sys.tables").await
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
        let listing = self
            .run_abandonable(self.list_relations_bounded("sys.tables", &[], Some(schema)), control)
            .await;
        self.retire_if_unknown(listing).await
    }

    async fn list_tables_excluding_bounded_controlled(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        let listing = self
            .run_abandonable(self.list_relations_bounded("sys.tables", schemas, None), control)
            .await;
        self.retire_if_unknown(listing).await
    }

    async fn list_views(&self) -> Result<Vec<TableInfo>, DriverError> {
        self.list_relations("sys.views").await
    }

    async fn list_views_excluding_bounded_controlled(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        let listing = self
            .run_abandonable(self.list_relations_bounded("sys.views", schemas, None), control)
            .await;
        self.retire_if_unknown(listing).await
    }

    async fn list_objects(
        &self,
        kind: CatalogObjectKind,
        schema: Option<&str>,
    ) -> Result<Vec<CatalogObject>, DriverError> {
        let mut client = self.client().await?;
        catalog::list_objects(&mut client, kind, schema).await
    }

    async fn list_objects_controlled(
        &self,
        kind: CatalogObjectKind,
        schema: Option<&str>,
        control: &OperationControl,
    ) -> Result<Vec<CatalogObject>, DriverError> {
        let mut client = bookie_core::run_controlled_setup(self.client(), control).await??;
        self.run_abandonable(catalog::list_objects(&mut client, kind, schema), control)
            .await
    }

    async fn trigger_definition(
        &self,
        schema: Option<&str>,
        table: &str,
        name: &str,
    ) -> Result<Option<String>, DriverError> {
        let mut client = self.client().await?;
        catalog::trigger_definition(&mut client, schema, table, name).await
    }

    async fn trigger_definition_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        name: &str,
        control: &OperationControl,
    ) -> Result<Option<String>, DriverError> {
        let mut client = bookie_core::run_controlled_setup(self.client(), control).await??;
        self.run_abandonable(catalog::trigger_definition(&mut client, schema, table, name), control)
            .await
    }

    async fn view_definition(&self, schema: Option<&str>, name: &str) -> Result<Option<String>, DriverError> {
        let mut client = self.client().await?;
        catalog::view_definition(&mut client, schema, name).await
    }

    async fn view_definition_controlled(
        &self,
        schema: Option<&str>,
        name: &str,
        control: &OperationControl,
    ) -> Result<Option<String>, DriverError> {
        let mut client = bookie_core::run_controlled_setup(self.client(), control).await??;
        self.run_abandonable(catalog::view_definition(&mut client, schema, name), control)
            .await
    }

    async fn routine_definition(
        &self,
        routine: &bookie_core::RoutineRef,
    ) -> Result<bookie_core::RoutineLookup, DriverError> {
        let mut client = self.client().await?;
        catalog::routine_definition(&mut client, routine).await
    }

    async fn routine_definition_controlled(
        &self,
        routine: &bookie_core::RoutineRef,
        control: &OperationControl,
    ) -> Result<bookie_core::RoutineLookup, DriverError> {
        let mut client = bookie_core::run_controlled_setup(self.client(), control).await??;
        self.run_abandonable(catalog::routine_definition(&mut client, routine), control)
            .await
    }

    async fn fetch_columns(&self, schema: Option<&str>, table: &str) -> Result<Vec<ColumnInfo>, DriverError> {
        // sys catalog is authoritative: is_identity/is_computed are exact
        // flags, sys.default_constraints.definition carries the DEFAULT
        // expression, and the primary-key join flags PK members. Type text
        // is rebuilt from sys.types + length/precision so it reads like the
        // user's CREATE TABLE (e.g. `nvarchar(255)`, `decimal(18,2)`).
        // A column comment is an extended property named MS_Description,
        // the convention SSMS reads and writes. Its value is sql_variant,
        // which tiberius cannot decode, so it is CAST to nvarchar here.
        let sql = "SELECT \
                       c.name AS col_name, \
                       ty.name AS type_name, \
                       c.max_length, \
                       c.precision, \
                       c.scale, \
                       c.is_nullable, \
                       c.is_identity, \
                       CASE WHEN c.is_computed = 1 OR c.system_type_id = 189 \
                            OR COLUMNPROPERTY(c.object_id, c.name, 'GeneratedAlwaysType') > 0 \
                            THEN 1 ELSE 0 END AS is_generated, \
                       dc.definition AS default_def, \
                       CASE WHEN pk.column_id IS NOT NULL THEN 1 ELSE 0 END AS is_pk, \
                       CAST(ep.value AS nvarchar(max)) AS column_comment, \
                       c.collation_name AS collation_name \
                   FROM sys.columns c \
                   JOIN sys.objects o ON c.object_id = o.object_id \
                   JOIN sys.schemas sc ON o.schema_id = sc.schema_id \
                   JOIN sys.types ty ON c.user_type_id = ty.user_type_id \
                   LEFT JOIN sys.default_constraints dc ON dc.object_id = c.default_object_id \
                   LEFT JOIN ( \
                       SELECT ic.object_id, ic.column_id \
                       FROM sys.index_columns ic \
                       JOIN sys.indexes i ON i.object_id = ic.object_id AND i.index_id = ic.index_id \
                       WHERE i.is_primary_key = 1 \
                   ) pk ON pk.object_id = c.object_id AND pk.column_id = c.column_id \
                   LEFT JOIN sys.extended_properties ep ON ep.class = 1 \
                       AND ep.major_id = c.object_id AND ep.minor_id = c.column_id \
                       AND ep.name = 'MS_Description' \
                   WHERE o.name = @P1 AND sc.name = COALESCE(@P2, SCHEMA_NAME()) \
                   ORDER BY c.column_id";
        let mut client = self.client().await?;
        let result = self
            .query_result(
                &mut client,
                sql,
                &[text_param(table), schema_param(schema)],
                MAX_QUERY_ROWS,
            )
            .await?;
        Ok(result.rows.iter().map(row_to_column_info).collect())
    }

    async fn fetch_view_editability(
        &self,
        schema: Option<&str>,
        table: &str,
    ) -> Result<bookie_core::ViewEditability, DriverError> {
        view_editability::fetch(self, schema, table).await
    }

    async fn fetch_rows(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
    ) -> Result<QueryResult, DriverError> {
        let sql = format!(
            "SELECT * FROM {}{}",
            qualified_table("mssql", schema, table),
            build_order_and_pagination("mssql", None, limit, offset)
        );
        let mut client = self.client().await?;
        self.query_result(&mut client, &sql, &[], limit as usize).await
    }

    async fn query(&self, sql: &str) -> Result<QueryResult, DriverError> {
        let mut client = self.client().await?;
        self.query_result(&mut client, sql, &[], MAX_QUERY_ROWS).await
    }

    async fn query_controlled(&self, sql: &str, control: &OperationControl) -> Result<QueryResult, DriverError> {
        self.query_params_controlled(sql, &[], control).await
    }

    async fn query_params_controlled(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        let mut client = self.client().await?;
        let result: Result<QueryResult, DriverError> = async {
            attention::with_attention!(
                client,
                control,
                self.query_result(&mut client, sql, params, MAX_QUERY_ROWS)
            )
        }
        .await;
        self.retire_if_unknown(result).await
    }

    async fn query_result_sets_controlled(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        let mut client = self.client().await?;
        let result: Result<QueryResultBatch, DriverError> = async {
            attention::with_attention!(
                client,
                control,
                self.query_result_sets(&mut client, sql, params, MAX_QUERY_ROWS)
            )
        }
        .await;
        self.retire_if_unknown(result).await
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
        let mut client = self.client().await?;
        let result: Result<u64, DriverError> =
            async { attention::with_attention!(client, control, run_execute(&mut client, sql, params)) }.await;
        let rows_affected = self.retire_if_unknown(result).await?;
        Ok(ExecResult { rows_affected })
    }

    async fn query_params(&self, sql: &str, params: &[Value]) -> Result<QueryResult, DriverError> {
        let mut client = self.client().await?;
        self.query_result(&mut client, sql, params, MAX_QUERY_ROWS).await
    }

    async fn execute(&self, sql: &str) -> Result<ExecResult, DriverError> {
        let mut client = self.client().await?;
        let rows_affected = run_execute(&mut client, sql, &[]).await?;
        Ok(ExecResult { rows_affected })
    }

    async fn execute_params(&self, sql: &str, params: &[Value]) -> Result<ExecResult, DriverError> {
        let mut client = self.client().await?;
        let rows_affected = run_execute(&mut client, sql, params).await?;
        Ok(ExecResult { rows_affected })
    }

    async fn execute_in_transaction(&self, statements: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError> {
        self.execute_in_transaction_checked(statements, &[]).await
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
        let mut client = self.client().await?;
        self.run_abandonable(self.run_transaction(&mut client, statements, expect_one), control)
            .await
    }

    async fn execute_in_transaction_checked(
        &self,
        statements: &[(String, Vec<Value>)],
        expect_one: &[usize],
    ) -> Result<Vec<u64>, DriverError> {
        let mut client = self.client().await?;
        self.run_transaction(&mut client, statements, expect_one).await
    }

    async fn fetch_indexes(&self, schema: Option<&str>, table: &str) -> Result<Vec<IndexInfo>, DriverError> {
        // Flat rows (one per index column) ordered by key_ordinal; grouped
        // into IndexInfo below since TDS has no array aggregation.
        // INCLUDE columns are not part of the key and carry key_ordinal
        // 0, so leaving them in would both list them as key columns and
        // sort them ahead of the real ones.
        let sql = "SELECT i.name AS index_name, i.is_unique, i.is_primary_key, c.name AS col_name \
                   FROM sys.indexes i \
                   JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
                   JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
                   JOIN sys.objects o ON o.object_id = i.object_id \
                   JOIN sys.schemas s ON s.schema_id = o.schema_id \
                   WHERE o.name = @P1 AND s.name = COALESCE(@P2, SCHEMA_NAME()) \
                     AND i.name IS NOT NULL AND i.type > 0 \
                     AND ic.is_included_column = 0 \
                   ORDER BY i.name, ic.key_ordinal";
        let mut client = self.client().await?;
        let result = self
            .query_result(
                &mut client,
                sql,
                &[text_param(table), schema_param(schema)],
                MAX_QUERY_ROWS,
            )
            .await?;
        let mut out: Vec<IndexInfo> = Vec::new();
        for row in &result.rows {
            let Some(name) = as_text(row.first()) else {
                continue;
            };
            let unique = as_bool(row.get(1)).unwrap_or(false);
            let primary = as_bool(row.get(2)).unwrap_or(false);
            let col = as_text(row.get(3)).unwrap_or_default();
            match out.iter_mut().find(|ix| ix.name == name) {
                Some(ix) => ix.columns.push(col),
                None => out.push(IndexInfo {
                    constraint: None,
                    name,
                    columns: vec![col],
                    unique,
                    primary,
                    predicate: None,
                    has_expression_key: false,
                    using_clause: None,
                }),
            }
        }
        Ok(out)
    }

    async fn fetch_foreign_keys(&self, schema: Option<&str>, table: &str) -> Result<Vec<ForeignKeyInfo>, DriverError> {
        let sql = "SELECT fk.name AS fk_name, \
                       cpar.name AS col_name, \
                       rs.name AS ref_schema, \
                       rt.name AS ref_table, \
                       cref.name AS ref_col, \
                       fk.delete_referential_action_desc, \
                       fk.update_referential_action_desc \
                   FROM sys.foreign_keys fk \
                   JOIN sys.foreign_key_columns fkc ON fkc.constraint_object_id = fk.object_id \
                   JOIN sys.objects o ON o.object_id = fk.parent_object_id \
                   JOIN sys.schemas s ON s.schema_id = o.schema_id \
                   JOIN sys.columns cpar ON cpar.object_id = fk.parent_object_id AND cpar.column_id = fkc.parent_column_id \
                   JOIN sys.objects rt ON rt.object_id = fk.referenced_object_id \
                   JOIN sys.schemas rs ON rs.schema_id = rt.schema_id \
                   JOIN sys.columns cref ON cref.object_id = fk.referenced_object_id AND cref.column_id = fkc.referenced_column_id \
                   WHERE o.name = @P1 AND s.name = COALESCE(@P2, SCHEMA_NAME()) \
                   ORDER BY fk.name, fkc.constraint_column_id";
        let mut client = self.client().await?;
        let result = self
            .query_result(
                &mut client,
                sql,
                &[text_param(table), schema_param(schema)],
                MAX_QUERY_ROWS,
            )
            .await?;
        let mut out: Vec<ForeignKeyInfo> = Vec::new();
        for row in &result.rows {
            let Some(name) = as_text(row.first()) else {
                continue;
            };
            let col = as_text(row.get(1)).unwrap_or_default();
            let ref_col = as_text(row.get(4)).unwrap_or_default();
            match out.iter_mut().find(|fk| fk.name == name) {
                Some(fk) => {
                    fk.columns.push(col);
                    fk.ref_columns.push(ref_col);
                }
                None => out.push(ForeignKeyInfo {
                    name,
                    columns: vec![col],
                    ref_schema: as_text(row.get(2)),
                    ref_table: as_text(row.get(3)).unwrap_or_default(),
                    ref_columns: vec![ref_col],
                    on_delete: as_text(row.get(5)).and_then(|d| map_referential_action(&d)),
                    on_update: as_text(row.get(6)).and_then(|d| map_referential_action(&d)),
                }),
            }
        }
        Ok(out)
    }

    async fn fetch_inbound_foreign_keys(
        &self,
        schema: Option<&str>,
        table: &str,
    ) -> Result<Vec<InboundForeignKeyInfo>, DriverError> {
        let sql = "SELECT fk.name AS fk_name, \
                       s.name AS source_schema, \
                       o.name AS source_table, \
                       cpar.name AS source_col, \
                       cref.name AS target_col \
                   FROM sys.foreign_keys fk \
                   JOIN sys.foreign_key_columns fkc ON fkc.constraint_object_id = fk.object_id \
                   JOIN sys.objects o ON o.object_id = fk.parent_object_id \
                   JOIN sys.schemas s ON s.schema_id = o.schema_id \
                   JOIN sys.columns cpar ON cpar.object_id = fk.parent_object_id AND cpar.column_id = fkc.parent_column_id \
                   JOIN sys.objects rt ON rt.object_id = fk.referenced_object_id \
                   JOIN sys.schemas rs ON rs.schema_id = rt.schema_id \
                   JOIN sys.columns cref ON cref.object_id = fk.referenced_object_id AND cref.column_id = fkc.referenced_column_id \
                   WHERE rt.name = @P1 AND rs.name = COALESCE(@P2, SCHEMA_NAME()) \
                   ORDER BY fk.name, fkc.constraint_column_id";
        let mut client = self.client().await?;
        let result = self
            .query_result(
                &mut client,
                sql,
                &[text_param(table), schema_param(schema)],
                MAX_QUERY_ROWS,
            )
            .await?;
        let mut out: Vec<InboundForeignKeyInfo> = Vec::new();
        for row in &result.rows {
            let Some(name) = as_text(row.first()) else {
                continue;
            };
            let source_schema = as_text(row.get(1));
            let source_table = as_text(row.get(2)).unwrap_or_default();
            let source_col = as_text(row.get(3)).unwrap_or_default();
            let target_col = as_text(row.get(4)).unwrap_or_default();
            match out.iter_mut().find(|fk| fk.name == name) {
                Some(fk) => {
                    fk.source_columns.push(source_col);
                    fk.target_columns.push(target_col);
                }
                None => out.push(InboundForeignKeyInfo {
                    name,
                    source_schema,
                    source_table,
                    source_columns: vec![source_col],
                    target_columns: vec![target_col],
                }),
            }
        }
        Ok(out)
    }

    async fn ping(&self) -> Result<(), DriverError> {
        let mut client = self.client().await?;
        exec_simple(&mut client, "SELECT 1").await
    }

    async fn open_database_snapshot_session(
        &self,
        control: &OperationControl,
    ) -> Result<Box<dyn bookie_core::DatabaseSnapshotSession>, DriverError> {
        check_pre_dispatch(control)?;
        let source_session_id = self
            .run_abandonable(
                async {
                    let mut client = self.client().await?;
                    let result = self
                        .query_result(&mut client, "SELECT CONVERT(bigint, @@SPID)", &[], 1)
                        .await?;
                    result
                        .rows
                        .first()
                        .and_then(|row| as_i64(row.first()))
                        .filter(|session_id| *session_id > 50)
                        .ok_or_else(|| DriverError::Internal("SQL Server did not return its session ID".into()))
                },
                control,
            )
            .await?;
        let options = self.session_options.clone();
        let source_database = options.database.clone();
        let session = snapshot::MssqlSnapshotSession::open(
            options,
            source_database,
            self.session_options.read_only,
            Some(source_session_id),
            control,
        )
        .await?;
        Ok(Box::new(session))
    }

    async fn open_database_snapshot_recovery_session(
        &self,
        target_database: &str,
        control: &OperationControl,
    ) -> Result<Box<dyn bookie_core::DatabaseSnapshotSession>, DriverError> {
        check_pre_dispatch(control)?;
        let session = snapshot::MssqlSnapshotSession::open(
            self.session_options.clone(),
            target_database.to_owned(),
            true,
            None,
            control,
        )
        .await?;
        Ok(Box::new(session))
    }

    fn supports_server_cancellation(&self) -> bool {
        true
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        if !self.usable.load(Ordering::Acquire) {
            return Ok(());
        }
        match self.client.into_inner() {
            Some(client) => client.close().await.map_err(map_tiberius_error),
            None => Ok(()),
        }
    }
}

pub(crate) async fn run_query(
    client: &mut MssqlClient,
    sql: &str,
    params: &[Value],
    limit: usize,
) -> Result<QueryResult, DriverError> {
    run_query_sets(client, sql, params, limit, false)
        .await
        .map(QueryResultBatch::into_first)
}

async fn run_query_sets(
    client: &mut MssqlClient,
    sql: &str,
    params: &[Value],
    limit: usize,
    retain_additional_sets: bool,
) -> Result<QueryResultBatch, DriverError> {
    variant_guard::catch_tiberius_variant_panic(async {
        let boxes = boxed_params(params)?;
        let refs: Vec<&dyn ToSql> = boxes.iter().map(|b| &**b as &dyn ToSql).collect();
        info::discard(client);
        let stream = client.query(sql, &refs).await.map_err(map_tiberius_error)?;
        let batch = collect_result_sets(stream, limit, retain_additional_sets).await?;
        Ok(batch.with_messages(info::drain(client)))
    })
    .await
}

// A parameterized query travels through sp_executesql, whose scope drops a
// #temp table and refuses a transaction left open when it returns. A
// statement without parameters is sent as a plain batch so both survive.
async fn run_batch_sets(
    client: &mut MssqlClient,
    sql: &str,
    limit: usize,
    retain_additional_sets: bool,
) -> Result<QueryResultBatch, DriverError> {
    variant_guard::catch_tiberius_variant_panic(async {
        info::discard(client);
        let stream = client.simple_query(sql).await.map_err(map_tiberius_error)?;
        let batch = collect_result_sets(stream, limit, retain_additional_sets).await?;
        Ok(batch.with_messages(info::drain(client)))
    })
    .await
}

struct RowAdmission {
    budget: QueryResultBudget,
    limit: usize,
    retained_rows: usize,
    refused: bool,
}

impl RowAdmission {
    fn new(limit: usize) -> Self {
        Self {
            budget: QueryResultBudget::default(),
            limit,
            retained_rows: 0,
            refused: false,
        }
    }

    fn is_closed(&self) -> bool {
        self.refused || self.retained_rows >= self.limit
    }

    fn admit(&mut self, values: &mut Vec<Value>, result_set: &mut QueryResult) -> bool {
        if self.is_closed() {
            return false;
        }
        if !self.budget.admit(values) {
            self.refused = true;
            return false;
        }
        result_set.rows.push_row(values);
        self.retained_rows += 1;
        true
    }
}

async fn collect_result_sets(
    mut stream: tiberius::QueryStream<'_>,
    limit: usize,
    retain_additional_sets: bool,
) -> Result<QueryResultBatch, DriverError> {
    let mut result_sets: Vec<QueryResult> = Vec::new();
    let mut current: Option<QueryResult> = None;
    let mut admission = RowAdmission::new(limit);
    let mut values = Vec::new();
    let mut truncated = false;
    // The stream is read to its end rather than dropped early: tiberius only
    // drains unread tokens at the start of the next call, so an early exit
    // leaves the batch running on the server holding its locks, and discards
    // any error the server raises after the first result set.
    while let Some(item) = stream.try_next().await.map_err(map_tiberius_error)? {
        match item {
            QueryItem::Metadata(meta) => {
                if let Some(previous) = current.take() {
                    result_sets.push(previous);
                }
                if result_sets.is_empty() || retain_additional_sets {
                    current = Some(QueryResult {
                        columns: meta.columns().iter().map(codec::col_to_info).collect(),
                        rows: Vec::new().into(),
                        truncated: false,
                    });
                }
            }
            QueryItem::Row(_) if current.is_none() => {}
            QueryItem::Row(_) if admission.is_closed() => {
                truncated = true;
                if let Some(result_set) = current.as_mut() {
                    result_set.truncated = true;
                }
            }
            QueryItem::Row(row) => {
                let types: Vec<ColumnType> = row.columns().iter().map(Column::column_type).collect();
                values.clear();
                values.extend(
                    row.into_iter()
                        .zip(types)
                        .map(|(data, column_type)| codec::column_data_to_value_for_type(&data, column_type)),
                );
                let kept = current
                    .as_mut()
                    .is_some_and(|result_set| admission.admit(&mut values, result_set));
                if !kept {
                    truncated = true;
                    if let Some(result_set) = current.as_mut() {
                        result_set.truncated = true;
                    }
                }
            }
        }
    }
    if let Some(last) = current {
        result_sets.push(last);
    }
    Ok(QueryResultBatch {
        result_sets,
        truncated,
        messages: ServerMessages::default(),
        rows_affected: None,
    })
}

async fn run_execute(client: &mut MssqlClient, sql: &str, params: &[Value]) -> Result<u64, DriverError> {
    let boxes = boxed_params(params)?;
    let refs: Vec<&dyn ToSql> = boxes.iter().map(|b| &**b as &dyn ToSql).collect();
    let res = client.execute(sql, &refs).await.map_err(map_tiberius_error)?;
    Ok(res.total())
}

/// Run a statement whose result set we don't consume (transaction control,
/// `SELECT 1` liveness). The stream must be drained so the DONE token is
/// read and the connection is left ready for the next command.
async fn exec_simple(client: &mut MssqlClient, sql: &str) -> Result<(), DriverError> {
    let stream = client.simple_query(sql).await.map_err(map_tiberius_error)?;
    stream.into_results().await.map_err(map_tiberius_error)?;
    Ok(())
}

fn sql_server_precision<T>(value: T, nanosecond: u32) -> Result<T, DriverError> {
    if !nanosecond.is_multiple_of(100) || nanosecond >= 1_000_000_000 {
        return Err(DriverError::Unsupported(
            "SQL Server keeps time to 100 nanoseconds; this value has finer digits or a leap second".into(),
        ));
    }
    Ok(value)
}

fn boxed_params(params: &[Value]) -> Result<Vec<Box<dyn ToSql>>, DriverError> {
    params
        .iter()
        .map(|p| -> Result<Box<dyn ToSql>, DriverError> {
            Ok(match p {
                // Type NULL as nvarchar: a typed-int NULL breaks COALESCE /
                // comparisons against string columns (e.g. the introspection
                // `COALESCE(@P, SCHEMA_NAME())`), while NULL always converts
                // cleanly into any target column type on INSERT/UPDATE.
                Value::Null => Box::new(Option::<String>::None),
                Value::Bool(b) => Box::new(*b),
                Value::Int(i) => Box::new(*i),
                Value::Float(f) => Box::new(*f),
                Value::Text(s) => Box::new(s.clone()),
                Value::JsonText(s) => Box::new(s.clone()),
                Value::Bytes(b) => Box::new(b.clone()),
                Value::TextBytes(_) => {
                    return Err(DriverError::Unsupported(
                        "invalid UTF-8 SQLite TEXT cannot be bound as a SQL Server parameter".into(),
                    ));
                }
                Value::Date(d) => Box::new(*d),
                Value::Time(t) => Box::new(sql_server_precision(*t, chrono::Timelike::nanosecond(t))?),
                Value::DateTime(dt) => Box::new(sql_server_precision(*dt, chrono::Timelike::nanosecond(dt))?),
                Value::TimestampTz(ts) => Box::new(sql_server_precision(*ts, chrono::Timelike::nanosecond(ts))?),
                Value::Decimal(d) => Box::new(*d),
                Value::Uuid(u) => Box::new(*u),
                // TDS has no JSON type; SQL Server stores JSON as nvarchar.
                Value::Json(j) => Box::new(serde_json::to_string(j).unwrap_or_default()),
                Value::Undecodable(_) => {
                    return Err(DriverError::Unsupported(
                        "undecodable cell cannot be bound as a parameter".into(),
                    ));
                }
            })
        })
        .collect()
}

fn text_param(s: &str) -> Value {
    Value::Text(s.to_string())
}

fn schema_param(schema: Option<&str>) -> Value {
    match schema {
        Some(s) => Value::Text(s.to_string()),
        None => Value::Null,
    }
}

fn as_text(v: Option<&Value>) -> Option<String> {
    match v {
        Some(Value::Text(s)) => Some(s.clone()),
        _ => None,
    }
}

fn as_i64(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Int(i)) => Some(*i),
        _ => None,
    }
}

fn as_bool(v: Option<&Value>) -> Option<bool> {
    match v {
        Some(Value::Bool(b)) => Some(*b),
        // sys catalog bit columns and the CASE-derived is_pk flag can arrive
        // as an integer depending on the shape of the projection.
        Some(Value::Int(i)) => Some(*i != 0),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
