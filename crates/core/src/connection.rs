use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;

use crate::catalog::{CatalogObject, CatalogObjectKind};
use crate::error::DriverError;
use crate::operation::{OperationControl, check_pre_dispatch, run_controlled};
use crate::query::{
    ColumnInfo, ExecResult, ForeignKeyInfo, InboundForeignKeyInfo, IndexInfo, QueryResult, QueryResultBatch,
    QueryResultBudget, TableInfo, TransactionExecResult, Value,
};
use crate::routine::{RoutineLookup, RoutineRef};
use crate::tls::TlsConfig;
use crate::transaction::Transaction;

pub type SchemaTableMetadataVisitor<'a> =
    dyn FnMut(usize, Result<(Vec<ColumnInfo>, Vec<ForeignKeyInfo>), DriverError>) -> bool + Send + 'a;

fn terminal_schema_metadata_error(error: &DriverError) -> bool {
    matches!(
        error,
        DriverError::Cancelled
            | DriverError::TimedOut
            | DriverError::Disconnected
            | DriverError::SessionEndedByServer { .. }
            | DriverError::TransactionRolledBackByServer { .. }
            | DriverError::ConnectionRefused
            | DriverError::AuthFailed
            | DriverError::Tls(_)
            | DriverError::PolicyDenied(_)
            | DriverError::OperationOutcomeUnknown { .. }
    )
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    #[default]
    Password,
    Kerberos,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct AttachedDatabase {
    pub name: String,
    pub path: String,
}

impl AttachedDatabase {
    pub fn new(name: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            path: path.into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConnectOptions {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub password: SecretString,
    pub tls: TlsConfig,
    pub auth_mode: AuthMode,
    pub service_endpoint: Option<(String, u16)>,
    /// Direct local Unix-domain socket directory selected by the user.
    /// This remains distinct from SSH-created forwarding sockets.
    pub local_socket_dir: Option<PathBuf>,
    pub local_socket_path: Option<PathBuf>,
    pub forwarded_socket_dir: Option<PathBuf>,
    pub application_name: Option<String>,
    pub connect_timeout_secs: Option<u32>,
    pub read_only: bool,
    pub auth_source: Option<String>,
    pub attached_databases: Vec<AttachedDatabase>,
}

pub fn bare_host(host: &str) -> &str {
    let trimmed = host.trim();
    trimmed
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(trimmed)
}

pub fn uri_host(host: &str) -> Option<String> {
    let raw_host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    if raw_host.is_empty()
        || raw_host.chars().any(|ch| {
            ch.is_control() || ch.is_whitespace() || matches!(ch, '/' | '?' | '#' | '@' | '%' | ',' | '\\' | '[' | ']')
        })
    {
        return None;
    }
    if raw_host.parse::<std::net::Ipv6Addr>().is_ok() {
        return Some(format!("[{raw_host}]"));
    }
    if host.starts_with('[') || raw_host.contains(':') {
        return None;
    }
    Some(raw_host.to_owned())
}

impl ConnectOptions {
    pub fn pool_acquire_timeout(&self) -> std::time::Duration {
        let configured = self.connect_timeout_secs.unwrap_or(0).max(5);
        std::time::Duration::from_secs(u64::from(configured))
    }

    pub fn service_address(&self) -> (&str, u16) {
        self.service_endpoint
            .as_ref()
            .map_or((bare_host(self.host.as_str()), self.port), |(host, port)| {
                (bare_host(host.as_str()), *port)
            })
    }

    pub fn transport(&self) -> Transport<'_> {
        match (
            &self.forwarded_socket_dir,
            &self.local_socket_dir,
            &self.local_socket_path,
        ) {
            (Some(dir), _, _) => {
                let (host, port) = self.service_address();
                Transport::Socket {
                    directory: dir.as_path(),
                    identity_host: host,
                    identity_port: port,
                    origin: SocketOrigin::Forwarded,
                }
            }
            (None, Some(dir), _) => Transport::Socket {
                directory: dir.as_path(),
                identity_host: bare_host(self.host.as_str()),
                identity_port: self.port,
                origin: SocketOrigin::Local,
            },
            (None, None, Some(path)) => Transport::LocalSocketFile { path: path.as_path() },
            (None, None, None) => Transport::Tcp {
                host: bare_host(self.host.as_str()),
                port: self.port,
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport<'a> {
    Tcp {
        host: &'a str,
        port: u16,
    },
    Socket {
        directory: &'a Path,
        identity_host: &'a str,
        identity_port: u16,
        origin: SocketOrigin,
    },
    LocalSocketFile {
        path: &'a Path,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocketOrigin {
    Local,
    Forwarded,
}

impl Default for ConnectOptions {
    fn default() -> Self {
        Self {
            host: "localhost".to_string(),
            port: 0,
            database: String::new(),
            username: String::new(),
            password: SecretString::new(String::new().into()),
            tls: TlsConfig::disabled(),
            auth_mode: AuthMode::Password,
            service_endpoint: None,
            local_socket_dir: None,
            local_socket_path: None,
            forwarded_socket_dir: None,
            application_name: None,
            connect_timeout_secs: None,
            read_only: false,
            auth_source: None,
            attached_databases: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollationInfo {
    pub name: String,
    pub charset: String,
    pub is_default: bool,
}

pub const MAX_COLLATIONS: usize = 2000;

#[async_trait]
pub trait Connection: Send + Sync {
    async fn list_collations(&self) -> Result<Vec<CollationInfo>, DriverError> {
        Err(DriverError::Unsupported("listing collations".into()))
    }
    async fn list_collations_controlled(&self, control: &OperationControl) -> Result<Vec<CollationInfo>, DriverError> {
        run_controlled(self.list_collations(), control).await
    }
    async fn list_databases(&self) -> Result<Vec<String>, DriverError> {
        Err(DriverError::Unsupported("listing databases".into()))
    }
    async fn table_sizes(&self, _schema: Option<&str>) -> Result<Vec<crate::TableSize>, DriverError> {
        Err(DriverError::Unsupported("table sizes".into()))
    }
    async fn table_sizes_controlled(
        &self,
        schema: Option<&str>,
        control: &OperationControl,
    ) -> Result<Vec<crate::TableSize>, DriverError> {
        run_controlled(self.table_sizes(schema), control).await
    }
    async fn list_databases_controlled(&self, control: &OperationControl) -> Result<Vec<String>, DriverError> {
        run_controlled(self.list_databases(), control).await
    }
    async fn list_databases_bounded_controlled(
        &self,
        control: &OperationControl,
    ) -> Result<crate::CatalogListing<String>, DriverError> {
        let items = self.list_databases_controlled(control).await?;
        Ok(crate::CatalogListing::from_lookahead(
            items,
            crate::CATALOG_OBJECT_LIMIT,
        ))
    }
    async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError>;
    async fn list_tables_controlled(&self, control: &OperationControl) -> Result<Vec<TableInfo>, DriverError> {
        run_controlled(self.list_tables(), control).await
    }
    async fn list_tables_bounded_controlled(
        &self,
        control: &OperationControl,
    ) -> Result<crate::CatalogListing<TableInfo>, DriverError> {
        let items = self.list_tables_controlled(control).await?;
        Ok(crate::CatalogListing::from_lookahead(
            items,
            crate::CATALOG_OBJECT_LIMIT,
        ))
    }
    async fn list_tables_for_schema_bounded_controlled(
        &self,
        schema: &str,
        control: &OperationControl,
    ) -> Result<crate::CatalogListing<TableInfo>, DriverError> {
        let mut items = self.list_tables_controlled(control).await?;
        items.retain(|table| table.schema.as_deref() == Some(schema));
        Ok(crate::CatalogListing::from_lookahead(
            items,
            crate::CATALOG_OBJECT_LIMIT,
        ))
    }
    async fn list_tables_excluding_bounded_controlled(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<crate::CatalogListing<TableInfo>, DriverError> {
        let items = self.list_tables_excluding_controlled(schemas, control).await?;
        Ok(crate::CatalogListing::from_lookahead(
            items,
            crate::CATALOG_OBJECT_LIMIT,
        ))
    }
    async fn list_views_excluding_bounded_controlled(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<crate::CatalogListing<TableInfo>, DriverError> {
        let items = self.list_views_excluding_controlled(schemas, control).await?;
        Ok(crate::CatalogListing::from_lookahead(
            items,
            crate::CATALOG_OBJECT_LIMIT,
        ))
    }
    async fn list_tables_scoped(&self, schemas: &[String]) -> Result<Vec<TableInfo>, DriverError> {
        let mut tables = self.list_tables().await?;
        tables.retain(|table| table.schema.as_ref().is_none_or(|schema| schemas.contains(schema)));
        Ok(tables)
    }
    async fn list_tables_in(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<Vec<TableInfo>, DriverError> {
        run_controlled(self.list_tables_scoped(schemas), control).await
    }
    async fn list_tables_excluding(&self, schemas: &[String]) -> Result<Vec<TableInfo>, DriverError> {
        let mut tables = self.list_tables().await?;
        tables.retain(|table| table.schema.as_ref().is_none_or(|schema| !schemas.contains(schema)));
        Ok(tables)
    }
    async fn list_tables_excluding_controlled(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<Vec<TableInfo>, DriverError> {
        run_controlled(self.list_tables_excluding(schemas), control).await
    }
    async fn list_views(&self) -> Result<Vec<TableInfo>, DriverError> {
        Ok(Vec::new())
    }
    async fn list_views_controlled(&self, control: &OperationControl) -> Result<Vec<TableInfo>, DriverError> {
        run_controlled(self.list_views(), control).await
    }
    async fn list_views_excluding(&self, schemas: &[String]) -> Result<Vec<TableInfo>, DriverError> {
        let mut views = self.list_views().await?;
        views.retain(|view| view.schema.as_ref().is_none_or(|schema| !schemas.contains(schema)));
        Ok(views)
    }
    async fn list_views_excluding_controlled(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<Vec<TableInfo>, DriverError> {
        run_controlled(self.list_views_excluding(schemas), control).await
    }
    async fn open_session(&self) -> Result<Box<dyn crate::Session>, DriverError> {
        Err(DriverError::Unsupported("dedicated sessions".into()))
    }
    async fn open_pooled_session_controlled(
        &self,
        control: &OperationControl,
    ) -> Result<Box<dyn crate::Session>, DriverError> {
        run_controlled(self.open_session(), control).await
    }
    async fn lexical_settings_controlled(
        &self,
        _control: &OperationControl,
    ) -> Result<Option<crate::sql_syntax::script::LexicalSettings>, DriverError> {
        Ok(None)
    }
    async fn list_objects(
        &self,
        kind: CatalogObjectKind,
        _schema: Option<&str>,
    ) -> Result<Vec<CatalogObject>, DriverError> {
        Err(DriverError::Unsupported(format!("listing {} objects", kind.as_str())))
    }
    async fn list_objects_controlled(
        &self,
        kind: CatalogObjectKind,
        schema: Option<&str>,
        control: &OperationControl,
    ) -> Result<Vec<CatalogObject>, DriverError> {
        run_controlled(self.list_objects(kind, schema), control).await
    }
    async fn list_objects_excluding(
        &self,
        kind: CatalogObjectKind,
        schema: Option<&str>,
        excluded_schemas: &[String],
    ) -> Result<Vec<CatalogObject>, DriverError> {
        let mut objects = self.list_objects(kind, schema).await?;
        objects.retain(|object| {
            object
                .schema
                .as_ref()
                .is_none_or(|name| !excluded_schemas.contains(name))
        });
        Ok(objects)
    }
    async fn list_objects_excluding_controlled(
        &self,
        kind: CatalogObjectKind,
        schema: Option<&str>,
        excluded_schemas: &[String],
        control: &OperationControl,
    ) -> Result<Vec<CatalogObject>, DriverError> {
        run_controlled(self.list_objects_excluding(kind, schema, excluded_schemas), control).await
    }
    async fn view_definition(&self, _schema: Option<&str>, _name: &str) -> Result<Option<String>, DriverError> {
        Err(DriverError::Unsupported("view definitions".into()))
    }
    async fn view_definition_controlled(
        &self,
        schema: Option<&str>,
        name: &str,
        control: &OperationControl,
    ) -> Result<Option<String>, DriverError> {
        run_controlled(self.view_definition(schema, name), control).await
    }
    async fn trigger_definition(
        &self,
        _schema: Option<&str>,
        _table: &str,
        _name: &str,
    ) -> Result<Option<String>, DriverError> {
        Err(DriverError::Unsupported("trigger definitions".into()))
    }
    async fn trigger_definition_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        name: &str,
        control: &OperationControl,
    ) -> Result<Option<String>, DriverError> {
        run_controlled(self.trigger_definition(schema, table, name), control).await
    }
    async fn routine_definition(&self, _routine: &RoutineRef) -> Result<RoutineLookup, DriverError> {
        Err(DriverError::Unsupported("routine definitions".into()))
    }
    async fn routine_definition_controlled(
        &self,
        routine: &RoutineRef,
        control: &OperationControl,
    ) -> Result<RoutineLookup, DriverError> {
        run_controlled(self.routine_definition(routine), control).await
    }
    async fn fetch_columns(&self, schema: Option<&str>, table: &str) -> Result<Vec<ColumnInfo>, DriverError>;
    async fn fetch_columns_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        control: &OperationControl,
    ) -> Result<Vec<ColumnInfo>, DriverError> {
        run_controlled(self.fetch_columns(schema, table), control).await
    }
    async fn fetch_schema_table_metadata_controlled(
        &self,
        tables: &[TableInfo],
        include_foreign_keys: bool,
        control: &OperationControl,
        visit: &mut SchemaTableMetadataVisitor<'_>,
    ) -> Result<(), DriverError> {
        for (index, table) in tables.iter().enumerate() {
            check_pre_dispatch(control)?;
            let columns = match self
                .fetch_columns_controlled(table.schema.as_deref(), &table.name, control)
                .await
            {
                Ok(columns) => columns,
                Err(error) => {
                    if terminal_schema_metadata_error(&error) {
                        return Err(error);
                    }
                    if !visit(index, Err(error)) {
                        break;
                    }
                    continue;
                }
            };
            let foreign_keys = if include_foreign_keys {
                match self
                    .fetch_foreign_keys_controlled(table.schema.as_deref(), &table.name, control)
                    .await
                {
                    Ok(keys) => keys,
                    Err(error) => {
                        if terminal_schema_metadata_error(&error) {
                            return Err(error);
                        }
                        if !visit(index, Err(error)) {
                            break;
                        }
                        continue;
                    }
                }
            } else {
                Vec::new()
            };
            if !visit(index, Ok((columns, foreign_keys))) {
                break;
            }
        }
        Ok(())
    }
    async fn fetch_rows(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
    ) -> Result<QueryResult, DriverError>;
    async fn fetch_rows_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        run_controlled(self.fetch_rows(schema, table, offset, limit), control).await
    }
    async fn fetch_rows_with_columns(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
        _columns: &[ColumnInfo],
    ) -> Result<QueryResult, DriverError> {
        self.fetch_rows(schema, table, offset, limit).await
    }
    async fn fetch_rows_with_columns_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
        _columns: &[ColumnInfo],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        self.fetch_rows_controlled(schema, table, offset, limit, control).await
    }
    async fn query(&self, sql: &str) -> Result<QueryResult, DriverError>;
    async fn query_controlled(&self, sql: &str, control: &OperationControl) -> Result<QueryResult, DriverError> {
        run_controlled(self.query(sql), control).await
    }
    /// Parameterised SELECT. Bound `Value`s are passed through to the
    /// driver's prepare/bind path (sqlx::query::bind for the built-in
    /// drivers). Default impl delegates to `query` when params is
    /// empty, so legacy callers compile unchanged; drivers that
    /// support real parameter binding override.
    async fn query_params(&self, sql: &str, params: &[Value]) -> Result<QueryResult, DriverError> {
        if params.is_empty() {
            self.query(sql).await
        } else {
            Err(DriverError::Internal(
                "query_params is not implemented for this driver".into(),
            ))
        }
    }
    async fn query_params_controlled(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        run_controlled(self.query_params(sql, params), control).await
    }
    /// Run a query and preserve each tabular result set in order, including
    /// empty sets. Drivers without multi-set results inherit single-result behavior.
    async fn query_result_sets_controlled(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        let result = if params.is_empty() {
            self.query_controlled(sql, control).await
        } else {
            self.query_params_controlled(sql, params, control).await
        }?;
        Ok(QueryResultBatch::single(result))
    }
    async fn query_result_sets_bounded_controlled(
        &self,
        sql: &str,
        params: &[Value],
        max_rows: usize,
        max_bytes: usize,
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        let mut batch = self.query_result_sets_controlled(sql, params, control).await?;
        let mut budget = QueryResultBudget::with_limits(max_rows, max_bytes);
        let mut exhausted = false;
        for result_set in &mut batch.result_sets {
            let original_len = result_set.rows.len();
            let retained = if exhausted {
                0
            } else {
                result_set.rows.iter().take_while(|row| budget.admit(row)).count()
            };
            if retained < original_len {
                result_set.rows.truncate(retained);
                result_set.truncated = true;
                batch.truncated = true;
                exhausted = true;
            }
        }
        Ok(batch)
    }
    async fn insert_text_documents_controlled(
        &self,
        _collection: &str,
        _documents: &[Vec<crate::import::DocumentField<'_>>],
        _control: &OperationControl,
    ) -> Result<u64, DriverError> {
        Err(DriverError::Unsupported("typed document import".into()))
    }
    async fn insert_key_values_controlled(
        &self,
        _database: &str,
        _items: &[crate::import::KeyValueItem<'_>],
        _control: &OperationControl,
    ) -> Result<u64, DriverError> {
        Err(DriverError::Unsupported("typed key-value import".into()))
    }
    async fn execute(&self, sql: &str) -> Result<ExecResult, DriverError>;
    async fn execute_controlled(&self, sql: &str, control: &OperationControl) -> Result<ExecResult, DriverError> {
        run_controlled(self.execute(sql), control).await
    }
    async fn execute_params(&self, sql: &str, params: &[Value]) -> Result<ExecResult, DriverError>;
    async fn execute_params_controlled(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<ExecResult, DriverError> {
        run_controlled(self.execute_params(sql, params), control).await
    }
    /// Run a sequence of parameterised statements inside a single
    /// database transaction. Rolls back automatically if any
    /// statement errors; returns `DriverError::Transaction` with the
    /// failing statement's index after the rollback request succeeds,
    /// or `DriverError::TransactionRollbackFailed` if rollback also
    /// errors. Atomicity still depends on the database and affected
    /// storage objects; this API cannot make non-transactional tables
    /// transactional. Returns one `rows_affected` value per successful
    /// statement, in order. Used by the inline-edit changeset Save flow.
    async fn execute_in_transaction(&self, statements: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError>;
    async fn execute_in_transaction_checked(
        &self,
        statements: &[(String, Vec<Value>)],
        expect_one: &[usize],
    ) -> Result<Vec<u64>, DriverError> {
        if expect_one.is_empty() {
            return self.execute_in_transaction(statements).await;
        }
        Err(DriverError::Unsupported("checked transaction writes".into()))
    }
    /// Bounded form of [`Connection::execute_in_transaction`]. The
    /// default drops the transaction future on an interruption, which
    /// rolls the transaction back but cannot prove it did, so the
    /// outcome is reported unknown. A driver that can confirm the
    /// rollback should override this.
    async fn execute_in_transaction_controlled(
        &self,
        statements: &[(String, Vec<Value>)],
        control: &OperationControl,
    ) -> Result<Vec<u64>, DriverError> {
        run_controlled(self.execute_in_transaction(statements), control).await
    }
    async fn synchronize_auto_increment_sequences(
        &self,
        _schema: Option<&str>,
        _table: &str,
        _columns: &[String],
    ) -> Result<(), DriverError> {
        Err(DriverError::Unsupported(
            "synchronizing auto-increment sequences".into(),
        ))
    }
    async fn synchronize_auto_increment_sequences_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        columns: &[String],
        control: &OperationControl,
    ) -> Result<(), DriverError> {
        run_controlled(
            self.synchronize_auto_increment_sequences(schema, table, columns),
            control,
        )
        .await
    }
    async fn execute_in_transaction_checked_controlled(
        &self,
        statements: &[(String, Vec<Value>)],
        expect_one: &[usize],
        control: &OperationControl,
    ) -> Result<Vec<u64>, DriverError> {
        if expect_one.is_empty() {
            return self.execute_in_transaction_controlled(statements, control).await;
        }
        run_controlled(self.execute_in_transaction_checked(statements, expect_one), control).await
    }
    async fn execute_in_transaction_checked_with_messages_controlled(
        &self,
        statements: &[(String, Vec<Value>)],
        expect_one: &[usize],
        control: &OperationControl,
    ) -> Result<TransactionExecResult, DriverError> {
        let rows_affected = self
            .execute_in_transaction_checked_controlled(statements, expect_one, control)
            .await?;
        Ok(TransactionExecResult {
            rows_affected,
            messages: crate::ServerMessages::default(),
        })
    }
    /// Indexes defined on `table`. Implementations may include the
    /// implicit primary-key index with `primary = true` so the UI can
    /// render it as read-only. The default answers with an empty list,
    /// which says nothing about whether the engine has indexes at all:
    /// `DatabaseDriver::supports_index_metadata` is what tells a caller
    /// whether this list can be trusted as "none".
    async fn fetch_indexes(&self, _schema: Option<&str>, _table: &str) -> Result<Vec<IndexInfo>, DriverError> {
        Ok(Vec::new())
    }
    async fn fetch_indexes_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        control: &OperationControl,
    ) -> Result<Vec<IndexInfo>, DriverError> {
        run_controlled(self.fetch_indexes(schema, table), control).await
    }
    /// Foreign-key constraints declared on `table`. Empty carries the
    /// same ambiguity as `fetch_indexes`; read
    /// `DatabaseDriver::supports_foreign_key_metadata` alongside it.
    async fn fetch_foreign_keys(
        &self,
        _schema: Option<&str>,
        _table: &str,
    ) -> Result<Vec<ForeignKeyInfo>, DriverError> {
        Ok(Vec::new())
    }
    async fn fetch_foreign_keys_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        control: &OperationControl,
    ) -> Result<Vec<ForeignKeyInfo>, DriverError> {
        run_controlled(self.fetch_foreign_keys(schema, table), control).await
    }
    async fn fetch_inbound_foreign_keys(
        &self,
        _schema: Option<&str>,
        _table: &str,
    ) -> Result<Vec<InboundForeignKeyInfo>, DriverError> {
        Ok(Vec::new())
    }
    async fn fetch_inbound_foreign_keys_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        control: &OperationControl,
    ) -> Result<Vec<InboundForeignKeyInfo>, DriverError> {
        run_controlled(self.fetch_inbound_foreign_keys(schema, table), control).await
    }
    async fn fetch_view_editability(
        &self,
        _schema: Option<&str>,
        _table: &str,
    ) -> Result<crate::ViewEditability, DriverError> {
        Ok(crate::ViewEditability::NotApplicable)
    }
    async fn fetch_view_editability_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        control: &OperationControl,
    ) -> Result<crate::ViewEditability, DriverError> {
        run_controlled(self.fetch_view_editability(schema, table), control).await
    }
    async fn fetch_table_write_capabilities(
        &self,
        _schema: Option<&str>,
        _table: &str,
    ) -> Result<crate::ObjectWriteCapabilities, DriverError> {
        Ok(crate::ObjectWriteCapabilities::unknown())
    }
    async fn fetch_table_write_capabilities_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        control: &OperationControl,
    ) -> Result<crate::ObjectWriteCapabilities, DriverError> {
        run_controlled(self.fetch_table_write_capabilities(schema, table), control).await
    }
    async fn fetch_enum_labels(&self, _schema: &str, _name: &str) -> Result<Vec<String>, DriverError> {
        Ok(Vec::new())
    }
    async fn fetch_enum_labels_controlled(
        &self,
        schema: &str,
        name: &str,
        control: &OperationControl,
    ) -> Result<Vec<String>, DriverError> {
        run_controlled(self.fetch_enum_labels(schema, name), control).await
    }
    /// Open an interactive transaction for preview-then-commit flows.
    /// Default returns `Unsupported` so drivers adopt incrementally.
    async fn begin(&self) -> Result<Box<dyn Transaction>, DriverError> {
        Err(DriverError::Unsupported(
            "begin is not implemented for this driver".into(),
        ))
    }
    async fn open_database_snapshot_session(
        &self,
        control: &OperationControl,
    ) -> Result<Box<dyn crate::DatabaseSnapshotSession>, DriverError> {
        check_pre_dispatch(control)?;
        Err(DriverError::Unsupported("managed database snapshots".into()))
    }
    async fn open_database_snapshot_recovery_session(
        &self,
        _target_database: &str,
        control: &OperationControl,
    ) -> Result<Box<dyn crate::DatabaseSnapshotSession>, DriverError> {
        check_pre_dispatch(control)?;
        Err(DriverError::Unsupported("managed database snapshot recovery".into()))
    }
    async fn begin_controlled(&self, control: &OperationControl) -> Result<Box<dyn Transaction>, DriverError> {
        run_controlled(self.begin(), control).await
    }
    /// Best-effort server version string (e.g. `PostgreSQL 16.3`). Default
    /// returns `None` when the driver has not implemented detection.
    async fn server_version(&self) -> Result<Option<String>, DriverError> {
        Ok(None)
    }
    async fn server_version_controlled(&self, control: &OperationControl) -> Result<Option<String>, DriverError> {
        run_controlled(self.server_version(), control).await
    }
    /// Whether an interrupted `*_controlled` call asks the server to
    /// stop the statement. When false the driver can only drop its own
    /// future, so the statement may still be running and the outcome is
    /// unknown; callers must not offer a Stop that cannot stop.
    fn supports_server_cancellation(&self) -> bool {
        false
    }
    /// Receives the `Notify` the connection monitor already waits on.
    /// A driver that retires its connection without returning
    /// [`DriverError::Disconnected`] wakes that same sink from the retirement.
    fn attach_fault_notify(&self, _notify: Arc<Notify>) {}
    async fn execute_controlled_with_token(
        &self,
        sql: &str,
        control: &OperationControl,
    ) -> Result<(ExecResult, Option<crate::CommitToken>), (DriverError, Option<crate::CommitToken>)> {
        self.execute_controlled(sql, control)
            .await
            .map(|rows| (rows, None))
            .map_err(|error| (error, None))
    }
    async fn resolve_commit(&self, _token: &crate::CommitToken) -> Result<crate::CommitResolution, DriverError> {
        Ok(crate::CommitResolution::Unresolvable)
    }
    async fn ping(&self) -> Result<(), DriverError>;
    async fn close_shared(&self) -> Result<(), DriverError> {
        Err(DriverError::Unsupported("closing shared connection owners".into()))
    }
    async fn close(self: Box<Self>) -> Result<(), DriverError>;
}

#[cfg(test)]
mod controlled_default_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use tokio_util::sync::CancellationToken;

    use super::*;

    #[derive(Default)]
    struct SlowConnection {
        dispatched: Arc<AtomicUsize>,
        listed: Vec<TableInfo>,
        listed_views: Vec<TableInfo>,
        listed_objects: Vec<CatalogObject>,
        result_batch: Option<QueryResultBatch>,
    }

    #[tokio::test]
    async fn default_typed_imports_refuse_without_dispatch() {
        let connection = SlowConnection::default();
        let control = OperationControl::with_timeout(Duration::from_secs(1));
        let results = [
            connection
                .insert_text_documents_controlled("documents", &[], &control)
                .await,
            connection.insert_key_values_controlled("0", &[], &control).await,
        ];
        assert!(
            results
                .into_iter()
                .all(|result| matches!(result, Err(DriverError::Unsupported(_))))
        );
        assert_eq!(connection.dispatched.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_driver_without_snapshot_support_refuses_before_dispatch() {
        let connection = SlowConnection::default();
        let control = OperationControl::with_timeout(Duration::from_secs(1));

        let result = connection.open_database_snapshot_session(&control).await;

        assert!(matches!(result, Err(DriverError::Unsupported(_))));
        assert_eq!(connection.dispatched.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_connection_without_snapshot_recovery_refuses_before_dispatch() {
        let connection = SlowConnection::default();
        let control = OperationControl::with_timeout(Duration::from_secs(1));

        let result = connection
            .open_database_snapshot_recovery_session("orders", &control)
            .await;

        assert!(matches!(result, Err(DriverError::Unsupported(_))));
        assert_eq!(connection.dispatched.load(Ordering::SeqCst), 0);
    }

    #[async_trait]
    impl Connection for SlowConnection {
        async fn list_databases(&self) -> Result<Vec<String>, DriverError> {
            self.stall().await
        }

        async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError> {
            if self.listed.is_empty() {
                return self.stall().await;
            }
            Ok(self.listed.clone())
        }

        async fn list_views(&self) -> Result<Vec<TableInfo>, DriverError> {
            if !self.listed_views.is_empty() {
                return Ok(self.listed_views.clone());
            }
            self.stall().await
        }

        async fn list_objects(
            &self,
            _kind: CatalogObjectKind,
            _schema: Option<&str>,
        ) -> Result<Vec<CatalogObject>, DriverError> {
            if !self.listed_objects.is_empty() {
                return Ok(self.listed_objects.clone());
            }
            self.stall().await
        }

        async fn fetch_columns(&self, _schema: Option<&str>, _table: &str) -> Result<Vec<ColumnInfo>, DriverError> {
            self.stall().await
        }

        async fn fetch_indexes(&self, _schema: Option<&str>, _table: &str) -> Result<Vec<IndexInfo>, DriverError> {
            self.stall().await
        }

        async fn fetch_foreign_keys(
            &self,
            _schema: Option<&str>,
            _table: &str,
        ) -> Result<Vec<ForeignKeyInfo>, DriverError> {
            self.stall().await
        }

        async fn fetch_rows(
            &self,
            _schema: Option<&str>,
            _table: &str,
            _offset: u64,
            _limit: u64,
        ) -> Result<QueryResult, DriverError> {
            self.stall().await
        }

        async fn query(&self, _sql: &str) -> Result<QueryResult, DriverError> {
            self.stall().await
        }

        async fn query_result_sets_controlled(
            &self,
            sql: &str,
            params: &[Value],
            control: &OperationControl,
        ) -> Result<QueryResultBatch, DriverError> {
            if let Some(batch) = &self.result_batch {
                return Ok(batch.clone());
            }
            let result = if params.is_empty() {
                self.query_controlled(sql, control).await
            } else {
                self.query_params_controlled(sql, params, control).await
            }?;
            Ok(QueryResultBatch::single(result))
        }

        async fn execute(&self, _sql: &str) -> Result<ExecResult, DriverError> {
            self.stall().await
        }

        async fn execute_params(&self, _sql: &str, _params: &[Value]) -> Result<ExecResult, DriverError> {
            self.stall().await
        }

        async fn execute_in_transaction(&self, _statements: &[(String, Vec<Value>)]) -> Result<Vec<u64>, DriverError> {
            self.stall().await
        }

        async fn begin(&self) -> Result<Box<dyn Transaction>, DriverError> {
            self.stall().await
        }

        async fn server_version(&self) -> Result<Option<String>, DriverError> {
            self.stall().await
        }

        async fn ping(&self) -> Result<(), DriverError> {
            Ok(())
        }

        async fn close(self: Box<Self>) -> Result<(), DriverError> {
            Ok(())
        }
    }

    impl SlowConnection {
        async fn stall<T>(&self) -> Result<T, DriverError> {
            self.dispatched.fetch_add(1, Ordering::SeqCst);
            std::future::pending().await
        }
    }

    fn cancelled_control() -> OperationControl {
        let token = CancellationToken::new();
        token.cancel();
        OperationControl::new(token, None)
    }

    fn expired_control() -> OperationControl {
        OperationControl::new(
            CancellationToken::new(),
            Some(tokio::time::Instant::now() - Duration::from_millis(1)),
        )
    }

    #[tokio::test]
    async fn bounded_results_do_not_retain_rows_from_later_sets_after_limit() {
        let set = |values: &[i64]| QueryResult {
            columns: Vec::new(),
            rows: values
                .iter()
                .map(|value| vec![Value::Int(*value)])
                .collect::<Vec<_>>()
                .into(),
            truncated: false,
        };
        let connection = SlowConnection {
            result_batch: Some(QueryResultBatch {
                result_sets: vec![set(&[1, 2]), set(&[3, 4]), set(&[5])],
                truncated: false,
                messages: Default::default(),
                rows_affected: None,
            }),
            ..Default::default()
        };
        let control = OperationControl::with_timeout(Duration::from_secs(1));
        for limit in [1, 2, 3] {
            let batch = connection
                .query_result_sets_bounded_controlled("SELECT 1", &[], limit, usize::MAX, &control)
                .await
                .unwrap();
            assert_eq!(batch.retained_rows(), limit as u64);
            assert!(batch.truncated);
            assert!(batch.result_sets[2].truncated);
        }
        let batch = connection
            .query_result_sets_bounded_controlled("SELECT 1", &[], 10, 1, &control)
            .await
            .unwrap();
        assert_eq!(batch.retained_rows(), 0);
        assert!(batch.result_sets.iter().all(|set| set.truncated));
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_server_version_request_is_bounded_by_the_deadline() {
        let dispatched = Arc::new(AtomicUsize::new(0));
        let connection = SlowConnection {
            dispatched: dispatched.clone(),
            ..SlowConnection::default()
        };
        let control = OperationControl::new(
            CancellationToken::new(),
            Some(tokio::time::Instant::now() + Duration::from_millis(50)),
        );
        assert!(matches!(
            connection.server_version_controlled(&control).await,
            Err(DriverError::OperationOutcomeUnknown { source }) if matches!(*source, DriverError::TimedOut)
        ));
        assert_eq!(
            dispatched.load(Ordering::SeqCst),
            1,
            "the request was dispatched and then bounded"
        );
    }

    #[tokio::test]
    async fn a_cancelled_control_stops_every_metadata_read_before_dispatch() {
        let dispatched = Arc::new(AtomicUsize::new(0));
        let connection = SlowConnection {
            dispatched: dispatched.clone(),
            listed: Vec::new(),
            ..SlowConnection::default()
        };
        let control = cancelled_control();

        assert!(matches!(
            connection.server_version_controlled(&control).await,
            Err(DriverError::Cancelled)
        ));
        assert!(matches!(
            connection.list_tables_controlled(&control).await,
            Err(DriverError::Cancelled)
        ));
        assert!(matches!(
            connection.list_views_controlled(&control).await,
            Err(DriverError::Cancelled)
        ));
        assert!(matches!(
            connection.fetch_columns_controlled(None, "t", &control).await,
            Err(DriverError::Cancelled)
        ));
        assert!(matches!(
            connection.fetch_indexes_controlled(None, "t", &control).await,
            Err(DriverError::Cancelled)
        ));
        assert!(matches!(
            connection.fetch_foreign_keys_controlled(None, "t", &control).await,
            Err(DriverError::Cancelled)
        ));
        assert!(matches!(
            connection.fetch_rows_controlled(None, "t", 0, 10, &control).await,
            Err(DriverError::Cancelled)
        ));
        assert!(matches!(
            connection.fetch_indexes_controlled(None, "t", &control).await,
            Err(DriverError::Cancelled)
        ));
        assert!(matches!(
            connection.fetch_foreign_keys_controlled(None, "t", &control).await,
            Err(DriverError::Cancelled)
        ));
        assert!(matches!(
            connection.execute_in_transaction_controlled(&[], &control).await,
            Err(DriverError::Cancelled)
        ));
        assert_eq!(
            dispatched.load(Ordering::SeqCst),
            0,
            "a cancelled control must never reach the database"
        );
    }

    #[tokio::test]
    async fn a_cancelled_control_stops_database_listing_before_dispatch() {
        let dispatched = Arc::new(AtomicUsize::new(0));
        let connection = SlowConnection {
            dispatched: dispatched.clone(),
            listed: Vec::new(),
            ..SlowConnection::default()
        };
        let control = cancelled_control();

        assert!(matches!(
            connection.list_databases_controlled(&control).await,
            Err(DriverError::Cancelled)
        ));
        assert_eq!(dispatched.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn cancelling_an_in_flight_database_listing_reports_an_unknown_outcome() {
        let dispatched = Arc::new(AtomicUsize::new(0));
        let connection = SlowConnection {
            dispatched: dispatched.clone(),
            listed: Vec::new(),
            ..SlowConnection::default()
        };
        let token = CancellationToken::new();
        let control = OperationControl::new(token.clone(), None);
        let task = tokio::spawn(async move { connection.list_databases_controlled(&control).await });

        tokio::time::timeout(Duration::from_secs(1), async {
            while dispatched.load(Ordering::SeqCst) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("database listing starts before cancellation");
        token.cancel();

        let error = task
            .await
            .expect("database listing task")
            .expect_err("cancellation cannot return success for an unfinished listing");
        assert!(
            matches!(error, DriverError::OperationOutcomeUnknown { .. }),
            "{error:?}"
        );
        assert_eq!(
            dispatched.load(Ordering::SeqCst),
            1,
            "the call started before cancellation"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_interrupted_default_schema_metadata_read_reports_an_unknown_outcome() {
        let dispatched = Arc::new(AtomicUsize::new(0));
        let connection = SlowConnection {
            dispatched: dispatched.clone(),
            ..SlowConnection::default()
        };
        let control = OperationControl::with_timeout(Duration::from_secs(5));
        let tables = [TableInfo {
            schema: Some("shop".into()),
            name: "items".into(),
        }];
        let task = tokio::spawn(async move {
            connection
                .fetch_schema_table_metadata_controlled(&tables, false, &control, &mut |_, _| true)
                .await
        });

        while dispatched.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(Duration::from_secs(5)).await;

        let error = task
            .await
            .expect("schema metadata task")
            .expect_err("the stalled read must not succeed");
        assert!(
            matches!(error, DriverError::OperationOutcomeUnknown { .. }),
            "{error:?}"
        );
        assert_eq!(dispatched.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_timed_out_database_listing_reports_an_unknown_outcome() {
        let dispatched = Arc::new(AtomicUsize::new(0));
        let connection = SlowConnection {
            dispatched: dispatched.clone(),
            listed: Vec::new(),
            ..SlowConnection::default()
        };
        let control = OperationControl::with_timeout(Duration::from_secs(5));
        let task = tokio::spawn(async move { connection.list_databases_controlled(&control).await });

        while dispatched.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(Duration::from_secs(5)).await;

        let error = task
            .await
            .expect("database listing task")
            .expect_err("the stalled call must time out");
        assert!(
            matches!(error, DriverError::OperationOutcomeUnknown { .. }),
            "{error:?}"
        );
        assert_eq!(
            dispatched.load(Ordering::SeqCst),
            1,
            "the database request started before timeout"
        );
    }

    #[tokio::test]
    async fn an_expired_deadline_stops_every_metadata_read_before_dispatch() {
        let dispatched = Arc::new(AtomicUsize::new(0));
        let connection = SlowConnection {
            dispatched: dispatched.clone(),
            listed: Vec::new(),
            ..SlowConnection::default()
        };
        let control = expired_control();

        assert!(matches!(
            connection.list_tables_controlled(&control).await,
            Err(DriverError::TimedOut)
        ));
        assert!(matches!(
            connection.fetch_columns_controlled(None, "t", &control).await,
            Err(DriverError::TimedOut)
        ));
        assert!(matches!(
            connection.fetch_indexes_controlled(None, "t", &control).await,
            Err(DriverError::TimedOut)
        ));
        assert!(matches!(
            connection.fetch_foreign_keys_controlled(None, "t", &control).await,
            Err(DriverError::TimedOut)
        ));
        assert!(matches!(
            connection.fetch_rows_controlled(None, "t", 0, 10, &control).await,
            Err(DriverError::TimedOut)
        ));
        assert!(matches!(
            connection.fetch_indexes_controlled(None, "t", &control).await,
            Err(DriverError::TimedOut)
        ));
        assert!(matches!(
            connection.fetch_foreign_keys_controlled(None, "t", &control).await,
            Err(DriverError::TimedOut)
        ));
        assert!(matches!(
            connection.execute_in_transaction_controlled(&[], &control).await,
            Err(DriverError::TimedOut)
        ));
        assert_eq!(dispatched.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_deadline_reached_mid_flight_reports_an_unknown_outcome() {
        let connection = SlowConnection::default();
        let control = OperationControl::new(
            CancellationToken::new(),
            Some(tokio::time::Instant::now() + Duration::from_secs(5)),
        );

        let error = connection
            .execute_in_transaction_controlled(&[("UPDATE t SET a = 1".into(), Vec::new())], &control)
            .await
            .expect_err("a stalled transaction must not report success");
        assert!(
            matches!(error, DriverError::OperationOutcomeUnknown { .. }),
            "an abandoned transaction cannot prove it rolled back: {error:?}"
        );
    }

    #[tokio::test]
    async fn a_driver_declares_no_server_cancellation_by_default() {
        let connection = SlowConnection::default();
        assert!(!connection.supports_server_cancellation());
    }

    #[tokio::test]
    async fn a_cancelled_control_stops_begin_before_dispatch() {
        let dispatched = Arc::new(AtomicUsize::new(0));
        let connection = SlowConnection {
            dispatched: dispatched.clone(),
            listed: Vec::new(),
            ..SlowConnection::default()
        };

        let error = connection
            .begin_controlled(&cancelled_control())
            .await
            .err()
            .expect("cancelled before dispatch");

        assert!(matches!(error, DriverError::Cancelled), "{error:?}");
        assert_eq!(dispatched.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_begin_interrupted_after_dispatch_reports_an_unknown_outcome() {
        let dispatched = Arc::new(AtomicUsize::new(0));
        let connection = SlowConnection {
            dispatched: dispatched.clone(),
            listed: Vec::new(),
            ..SlowConnection::default()
        };
        let control = OperationControl::new(
            CancellationToken::new(),
            Some(tokio::time::Instant::now() + Duration::from_millis(50)),
        );

        let error = connection
            .begin_controlled(&control)
            .await
            .err()
            .expect("the deadline interrupts the stalled begin");

        assert!(
            matches!(&error, DriverError::OperationOutcomeUnknown { source } if matches!(**source, DriverError::TimedOut)),
            "{error:?}"
        );
        assert_eq!(dispatched.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_default_scoped_listing_keeps_the_asked_schemas_and_tables_that_have_no_schema() {
        let table = |schema: Option<&str>, name: &str| TableInfo {
            schema: schema.map(str::to_string),
            name: name.into(),
        };
        let connection = SlowConnection {
            listed: vec![table(Some("a"), "x"), table(Some("b"), "y"), table(None, "plain")],
            ..SlowConnection::default()
        };
        let names = |tables: Vec<TableInfo>| tables.into_iter().map(|table| table.name).collect::<Vec<_>>();
        assert_eq!(
            names(connection.list_tables_scoped(&["a".to_string()]).await.unwrap()),
            ["x", "plain"]
        );
        assert_eq!(names(connection.list_tables_scoped(&[]).await.unwrap()), ["plain"]);
        let control = OperationControl::new(CancellationToken::new(), None);
        let scoped = connection.list_tables_in(&["b".to_string()], &control).await.unwrap();
        assert_eq!(names(scoped), ["y", "plain"]);
    }

    #[tokio::test]
    async fn default_catalog_exclusion_keeps_unscoped_objects_and_removes_hidden_schemas() {
        let table = |schema: Option<&str>, name: &str| TableInfo {
            schema: schema.map(str::to_string),
            name: name.into(),
        };
        let object = |schema: Option<&str>, name: &str| CatalogObject {
            kind: CatalogObjectKind::Routine,
            schema: schema.map(str::to_string),
            name: name.into(),
            detail: None,
        };
        let connection = SlowConnection {
            listed: vec![
                table(Some("public"), "visible"),
                table(Some("private"), "hidden"),
                table(None, "plain"),
            ],
            listed_views: vec![
                table(Some("public"), "visible_view"),
                table(Some("private"), "hidden_view"),
            ],
            listed_objects: vec![
                object(Some("public"), "visible_fn"),
                object(Some("private"), "hidden_fn"),
            ],
            ..SlowConnection::default()
        };
        let hidden = ["private".to_string()];

        let tables = connection.list_tables_excluding(&hidden).await.unwrap();
        let views = connection.list_views_excluding(&hidden).await.unwrap();
        let objects = connection
            .list_objects_excluding(CatalogObjectKind::Routine, None, &hidden)
            .await
            .unwrap();

        assert_eq!(
            tables.iter().map(|item| item.name.as_str()).collect::<Vec<_>>(),
            ["visible", "plain"]
        );
        assert_eq!(
            views.iter().map(|item| item.name.as_str()).collect::<Vec<_>>(),
            ["visible_view"]
        );
        assert_eq!(
            objects.iter().map(|item| item.name.as_str()).collect::<Vec<_>>(),
            ["visible_fn"]
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_address_uses_dial_endpoint_for_direct_connections() {
        let options = ConnectOptions {
            host: "sql.corp.example".into(),
            port: 1433,
            ..Default::default()
        };

        assert_eq!(options.service_address(), ("sql.corp.example", 1433));
    }

    #[test]
    fn a_uri_host_is_a_plain_name_or_an_address_that_cannot_alter_the_url() {
        for host in [
            "", "db/x", "db?x", "db#x", "u@db", "db%2f", "a,b", "db\\x", "db name", "[bad]", "a:b",
        ] {
            assert_eq!(uri_host(host), None, "{host:?}");
        }
        assert_eq!(uri_host("db.internal").as_deref(), Some("db.internal"));
        assert_eq!(uri_host("127.0.0.1").as_deref(), Some("127.0.0.1"));
        assert_eq!(uri_host("::1").as_deref(), Some("[::1]"));
        assert_eq!(uri_host("[::1]").as_deref(), Some("[::1]"));
    }

    #[test]
    fn a_bracketed_ipv6_host_dials_the_bare_address() {
        for (typed, dialled) in [
            ("[::1]", "::1"),
            ("::1", "::1"),
            (" [fe80::1] ", "fe80::1"),
            ("db.example", "db.example"),
        ] {
            let options = ConnectOptions {
                host: typed.into(),
                port: 5432,
                ..Default::default()
            };
            assert_eq!(
                options.transport(),
                Transport::Tcp {
                    host: dialled,
                    port: 5432
                },
                "{typed}"
            );
            assert_eq!(options.service_address(), (dialled, 5432), "{typed}");
        }
    }

    #[test]
    fn transport_uses_the_dial_address_without_socket_forwarding() {
        let options = ConnectOptions {
            host: "127.0.0.1".into(),
            port: 54321,
            service_endpoint: Some(("db.corp.example".into(), 5432)),
            ..Default::default()
        };

        assert_eq!(
            options.transport(),
            Transport::Tcp {
                host: "127.0.0.1",
                port: 54321
            }
        );
    }

    #[test]
    fn transport_presents_service_identity_over_a_forwarded_socket() {
        let options = ConnectOptions {
            host: "db.corp.example".into(),
            port: 5432,
            service_endpoint: Some(("db.corp.example".into(), 5432)),
            forwarded_socket_dir: Some(PathBuf::from("/run/user/1000/bookie-ssh-abc")),
            ..Default::default()
        };

        assert_eq!(
            options.transport(),
            Transport::Socket {
                directory: Path::new("/run/user/1000/bookie-ssh-abc"),
                identity_host: "db.corp.example",
                identity_port: 5432,
                origin: SocketOrigin::Forwarded,
            }
        );
    }

    #[test]
    fn transport_uses_a_distinct_local_socket_origin() {
        let options = ConnectOptions {
            host: "localhost".into(),
            port: 5432,
            local_socket_dir: Some(PathBuf::from("/run/postgresql")),
            ..Default::default()
        };

        assert_eq!(
            options.transport(),
            Transport::Socket {
                directory: Path::new("/run/postgresql"),
                identity_host: "localhost",
                identity_port: 5432,
                origin: SocketOrigin::Local,
            }
        );
    }

    #[test]
    fn transport_uses_the_exact_path_for_a_local_socket_file() {
        let options = ConnectOptions {
            host: "localhost".into(),
            port: 3306,
            local_socket_path: Some(PathBuf::from("/run/mysqld/mysqld.sock")),
            ..Default::default()
        };

        assert_eq!(
            options.transport(),
            Transport::LocalSocketFile {
                path: Path::new("/run/mysqld/mysqld.sock"),
            }
        );
    }

    #[test]
    fn service_address_preserves_service_identity_through_tunnels() {
        let options = ConnectOptions {
            host: "127.0.0.1".into(),
            port: 54321,
            service_endpoint: Some(("sql.corp.example".into(), 1433)),
            ..Default::default()
        };

        assert_eq!(options.service_address(), ("sql.corp.example", 1433));
    }

    #[test]
    fn a_pool_checkout_waits_at_least_as_long_as_the_saved_connect_timeout() {
        let mut opts = ConnectOptions::default();
        assert_eq!(opts.pool_acquire_timeout(), std::time::Duration::from_secs(5));
        opts.connect_timeout_secs = Some(0);
        assert_eq!(opts.pool_acquire_timeout(), std::time::Duration::from_secs(5));
        opts.connect_timeout_secs = Some(2);
        assert_eq!(opts.pool_acquire_timeout(), std::time::Duration::from_secs(5));
        opts.connect_timeout_secs = Some(45);
        assert_eq!(opts.pool_acquire_timeout(), std::time::Duration::from_secs(45));
    }
}
