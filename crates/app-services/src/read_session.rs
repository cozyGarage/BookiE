use std::sync::Arc;

use bookie_core::{
    Connection, DriverRegistry, ObjectWriteCapabilities, OperationControl, QueryCursorId, QueryCursorPage, QueryResult,
    Session, TableInfo, ViewEditability,
};
use bookie_policy::{AuditedSession, PolicyGuard, Principal};
use bookie_storage::SavedConnection;
use bookie_transport::SshEnvironment;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::connection_service::open_saved;
use crate::database_service::DatabaseService;
use crate::driver_error_presentation::{DriverFailurePresentation, classify};
use crate::open_failure::OpenFailure;
use crate::sort_keys::SortKeys;

const OPEN_TIMEOUT_SECS: u32 = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionSummary {
    pub id: Uuid,
    pub name: String,
    pub driver_id: String,
    pub read_only: bool,
    pub environment: bookie_core::Environment,
    pub color: Option<String>,
    pub group: Option<String>,
    pub tags: Vec<String>,
    pub location: ConnectionLocation,
    pub last_opened_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConnectionLocation {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub socket: Option<std::path::PathBuf>,
}

pub async fn list_saved_connections() -> Result<Vec<ConnectionSummary>, String> {
    let saved = bookie_storage::load_connections()
        .await
        .map_err(|error| error.to_string())?;
    let organization = bookie_storage::load_organization().await.unwrap_or_else(|error| {
        tracing::warn!(%error, "connection colours unavailable");
        bookie_storage::ConnectionOrganizationIndex::default()
    });
    Ok(saved
        .into_iter()
        .map(|saved| {
            let organization = organization.get(saved.id);
            ConnectionSummary {
                group: organization.group,
                tags: organization.tags,
                color: organization
                    .color
                    .as_deref()
                    .and_then(bookie_storage::connection_color)
                    .map(str::to_owned),
                location: ConnectionLocation {
                    host: saved.host,
                    port: saved.port,
                    database: saved.database,
                    socket: saved.socket_path.or(saved.socket_dir),
                },
                id: saved.id,
                name: saved.name,
                driver_id: saved.driver_id,
                read_only: saved.read_only,
                environment: saved.environment,
                last_opened_at: saved.last_opened_at,
            }
        })
        .collect())
}

pub use bookie_storage::{CONNECTION_COLORS, connection_color_rgb};

pub async fn set_connection_color(id: Uuid, color: Option<&str>) -> Result<(), String> {
    let mut organization = bookie_storage::load_organization()
        .await
        .map_err(|error| error.to_string())?;
    let updated = organization.get(id).with_color(color);
    organization.set(id, updated).map_err(|error| error.to_string())?;
    bookie_storage::save_organization(&organization)
        .await
        .map_err(|error| error.to_string())
}

pub async fn set_connection_group_and_tags(id: Uuid, group: &str, tags: &str) -> Result<(), String> {
    let mut organization = bookie_storage::load_organization()
        .await
        .map_err(|error| error.to_string())?;
    let mut entry = organization.get(id);
    let tags: Vec<String> = tags.split(',').map(|tag| tag.trim().to_string()).collect();
    let checked = bookie_storage::ConnectionOrganization::new(Some(group), &tags, entry.favorite)
        .map_err(|error| error.to_string())?;
    entry.group = checked.group;
    entry.tags = checked.tags;
    organization.set(id, entry).map_err(|error| error.to_string())?;
    bookie_storage::save_organization(&organization)
        .await
        .map_err(|error| error.to_string())
}

pub fn check_group_and_tags(group: &str, tags: &str) -> Result<(), String> {
    let tags: Vec<String> = tags.split(',').map(|tag| tag.trim().to_string()).collect();
    bookie_storage::ConnectionOrganization::new(Some(group), &tags, false)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableStructure {
    pub indexes_supported: bool,
    pub foreign_keys_supported: bool,
    pub indexes: Vec<bookie_core::IndexInfo>,
    pub foreign_keys: Vec<bookie_core::ForeignKeyInfo>,
    pub referenced_by: Vec<bookie_core::InboundForeignKeyInfo>,
}

#[derive(Clone, Copy)]
pub enum SessionAccess {
    ReadOnly,
    Writable,
}

pub struct ReadSession {
    database: Arc<DatabaseService>,
    id: Uuid,
    generation: Uuid,
    database_name: String,
    supports_snapshot_cursor: bool,
    pub(crate) supports_interactive_transactions: bool,
    single_result_set: bool,
    supports_updatable_views: bool,
    writable: bool,
    pub driver_id: String,
    pub tables: Vec<TableInfo>,
    pub catalog_truncated: bool,
    views: Vec<TableInfo>,
}

pub(crate) async fn saved_connection(id: Uuid) -> Result<Option<SavedConnection>, bookie_storage::StorageError> {
    Ok(bookie_storage::load_connections()
        .await?
        .into_iter()
        .find(|saved| saved.id == id))
}

impl ReadSession {
    pub(crate) fn guard(&self) -> Result<PolicyGuard, DriverFailurePresentation> {
        self.database
            .guard_for_generation(self.id, self.generation, Principal::human_gui())
            .ok_or(DriverFailurePresentation::Disconnected)
    }

    pub(crate) fn backup_identity(&self) -> (Uuid, bool) {
        (self.id, self.writable)
    }

    pub(crate) fn with_generation(&self, generation: Uuid) -> Self {
        Self {
            database: Arc::clone(&self.database),
            id: self.id,
            generation,
            database_name: self.database_name.clone(),
            supports_snapshot_cursor: self.supports_snapshot_cursor,
            supports_interactive_transactions: self.supports_interactive_transactions,
            single_result_set: self.single_result_set,
            supports_updatable_views: self.supports_updatable_views,
            writable: self.writable,
            driver_id: self.driver_id.clone(),
            tables: self.tables.clone(),
            catalog_truncated: self.catalog_truncated,
            views: self.views.clone(),
        }
    }

    pub(crate) async fn refresh_catalog(&mut self, control: &OperationControl) -> Result<(), bookie_core::DriverError> {
        let guard = self
            .database
            .guard_for_generation(self.id, self.generation, Principal::human_gui())
            .ok_or(bookie_core::DriverError::Disconnected)?;
        let tables = guard.list_tables_bounded_controlled(control).await?;
        let views = guard.list_views_excluding_bounded_controlled(&[], control).await?;
        let mut inventory = tables.items;
        inventory.extend(views.items.iter().cloned());
        self.tables = inventory;
        self.catalog_truncated = tables.truncated || views.truncated;
        self.views = views.items;
        Ok(())
    }

    pub(crate) fn invalidate_catalog(&mut self) {
        self.tables.clear();
        self.catalog_truncated = true;
        self.views.clear();
    }
}

pub struct PostgresTableCursor {
    session: AuditedSession,
    cursor: QueryCursorId,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct TableSort {
    pub column: String,
    pub ascending: bool,
}

impl PostgresTableCursor {
    pub async fn open(
        guard: &PolicyGuard,
        table: &TableInfo,
        control: &OperationControl,
    ) -> Result<Self, DriverFailurePresentation> {
        Self::open_sorted(guard, table, None, control).await
    }

    pub async fn open_sorted(
        guard: &PolicyGuard,
        table: &TableInfo,
        sort: Option<&SortKeys>,
        control: &OperationControl,
    ) -> Result<Self, DriverFailurePresentation> {
        let columns = guard
            .fetch_columns_controlled(table.schema.as_deref(), &table.name, control)
            .await
            .map_err(|error| classify(&error))?;
        let key: Vec<String> = columns
            .iter()
            .filter(|column| column.primary_key)
            .map(|column| column.name.clone())
            .collect();
        let sql = match sort {
            Some(sort) => table_select_sorted(table, &columns, sort).map_err(DriverFailurePresentation::Unsupported)?,
            None => table_select(table, &key),
        };
        let mut session = guard
            .open_session_with_audit()
            .await
            .map_err(|error| classify(&error))?;
        if let Err(error) = session
            .query_params_controlled(crate::snapshot_export::SNAPSHOT_BEGIN, &[], control)
            .await
        {
            let _ = Box::new(session).close().await;
            return Err(classify(&error));
        }
        match open_table_cursor(&mut session, &sql, control).await {
            Ok(cursor) => Ok(Self { session, cursor }),
            Err(error) => {
                let _ = Box::new(session).close().await;
                Err(error)
            }
        }
    }

    pub async fn next_page(
        &mut self,
        control: &OperationControl,
    ) -> Result<QueryCursorPage, DriverFailurePresentation> {
        self.session
            .fetch_query_cursor_page_controlled_with_audit(self.cursor, control)
            .await
            .result
            .map_err(|error| classify(&error))
    }

    pub async fn close(self) -> Result<(), DriverFailurePresentation> {
        let cursor_control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
        let mut session = self.session;
        let cursor_result = session
            .close_query_cursor_controlled_with_audit(self.cursor, &cursor_control)
            .await
            .result;
        let session_result = Box::new(session).close().await;
        if let Err(error) = cursor_result
            && !matches!(error, bookie_core::DriverError::Unsupported(_))
        {
            return Err(classify(&error));
        }
        session_result.map_err(|error| classify(&error))
    }
}

async fn is_base_table(
    guard: &PolicyGuard,
    table: &TableInfo,
    control: &OperationControl,
) -> Result<Option<bool>, DriverFailurePresentation> {
    let listing = match table.schema.as_deref() {
        Some(schema) => guard.list_tables_for_schema_bounded_controlled(schema, control).await,
        None => guard.list_tables_bounded_controlled(control).await,
    }
    .map_err(|error| classify(&error))?;
    Ok(base_table_presence(&listing, table))
}

fn base_table_presence(listing: &bookie_core::CatalogListing<TableInfo>, table: &TableInfo) -> Option<bool> {
    if listing.items.contains(table) {
        Some(true)
    } else if listing.truncated {
        None
    } else {
        Some(false)
    }
}

fn table_select(table: &TableInfo, key: &[String]) -> String {
    let quote = |name: &str| bookie_core::sql_dialect::quote_ident("postgres", name);
    let relation = table.schema.as_deref().map_or_else(
        || quote(&table.name),
        |schema| format!("{}.{}", quote(schema), quote(&table.name)),
    );
    if key.is_empty() {
        return format!("SELECT * FROM {relation}");
    }
    let order = key.iter().map(|name| quote(name)).collect::<Vec<_>>().join(", ");
    format!("SELECT * FROM {relation} ORDER BY {order}")
}

fn table_select_sorted(
    table: &TableInfo,
    columns: &[bookie_core::ColumnInfo],
    sort: &SortKeys,
) -> Result<String, String> {
    let order = sort
        .keys()
        .iter()
        .map(|key| sort_column_index(columns, &key.column).map(|index| (index, key.ascending)))
        .collect::<Result<Vec<_>, _>>()?;
    let filter = bookie_core::FilterSet::default();
    let target = crate::browse_query::BrowseTarget {
        driver_id: "postgres",
        schema: table.schema.as_deref(),
        table: &table.name,
        columns,
        filter: &filter,
        hidden_columns: None,
        long_text_preview: false,
        supports_reverse_keyset: false,
    };
    target
        .full_select_ordered(&order, false)
        .map(|query| query.sql)
        .map_err(|error| error.to_string())
}

fn sort_column_index(columns: &[bookie_core::ColumnInfo], name: &str) -> Result<usize, String> {
    let mut matching = columns.iter().enumerate().filter(|(_, column)| column.name == name);
    let Some((index, _)) = matching.next() else {
        return Err("The requested sort column no longer exists.".into());
    };
    if matching.next().is_some() {
        return Err("The requested sort column is ambiguous.".into());
    }
    Ok(index)
}

async fn open_table_cursor(
    session: &mut AuditedSession,
    sql: &str,
    control: &OperationControl,
) -> Result<QueryCursorId, DriverFailurePresentation> {
    session
        .open_query_cursor_controlled_with_audit(sql, &[], control)
        .await
        .result
        .map_err(|error| classify(&error))
}

impl ReadSession {
    pub(crate) fn contains_view(&self, table: &TableInfo) -> bool {
        self.views.contains(table)
    }

    pub fn supports_snapshot_cursor(&self) -> bool {
        self.supports_snapshot_cursor
    }

    pub fn returns_at_most_one_result_set(&self) -> bool {
        self.single_result_set
    }

    pub async fn open(
        mut saved: SavedConnection,
        registry: Arc<DriverRegistry>,
        database: Arc<DatabaseService>,
        cancellation: CancellationToken,
        access: SessionAccess,
    ) -> Result<Self, OpenFailure> {
        let writable = matches!(access, SessionAccess::Writable);
        check_open_cancellation(&cancellation)?;
        if !writable {
            saved.read_only = true;
        }
        let driver = registry.get(&saved.driver_id);
        let database_name = selected_database(
            &saved.database,
            driver.as_ref().map_or("", |driver| driver.default_database()),
        );
        let capabilities = driver.as_ref().map(|driver| driver.capabilities());
        let supports_interactive_transactions = driver
            .as_ref()
            .is_some_and(|driver| driver.supports_interactive_transactions_for_database(&saved.database));
        let single_result_set = driver
            .as_ref()
            .is_some_and(|driver| driver.returns_at_most_one_result_set());
        let supports_snapshot_cursor = capabilities.is_some_and(|capabilities| capabilities.supports_snapshot_export);
        let supports_updatable_views = capabilities.is_some_and(|capabilities| capabilities.supports_updatable_views);
        let prepared = open_saved(
            registry,
            saved,
            Vec::new(),
            OPEN_TIMEOUT_SECS,
            SshEnvironment::builtin(bookie_ssh::UnknownHostKey::Refuse),
            cancellation.clone(),
            database.candidate_guard_factory(),
        )
        .await?;
        check_open_cancellation(&cancellation)?;
        let id = prepared.id();
        let views = prepared.views.clone();
        let mut tables = prepared.tables.clone();
        tables.extend(views.iter().cloned());
        let (activated, generation) = prepared
            .activate_with_generation(&database)
            .ok_or_else(|| OpenFailure::Other("the connection is already open in another window".into()))?;
        Ok(Self {
            database,
            id,
            generation,
            database_name,
            supports_snapshot_cursor,
            supports_interactive_transactions,
            single_result_set,
            supports_updatable_views,
            writable,
            driver_id: activated.driver_id,
            tables,
            catalog_truncated: activated.catalog_truncated,
            views,
        })
    }

    pub async fn read_page(
        &self,
        table: &TableInfo,
        offset: u64,
        limit: u64,
        control: &OperationControl,
    ) -> Result<QueryResult, DriverFailurePresentation> {
        if limit == 0 || limit > bookie_core::MAX_QUERY_CURSOR_PAGE_ROWS as u64 {
            return Err(DriverFailurePresentation::Unsupported(format!(
                "Page size must be between 1 and {} rows.",
                bookie_core::MAX_QUERY_CURSOR_PAGE_ROWS
            )));
        }
        let guard = self.guard()?;
        guard
            .fetch_rows_controlled(table.schema.as_deref(), &table.name, offset, limit, control)
            .await
            .map_err(|error| classify(&error))
    }

    pub async fn read_columns(
        &self,
        table: &TableInfo,
        control: &OperationControl,
    ) -> Result<Vec<bookie_core::ColumnInfo>, DriverFailurePresentation> {
        let guard = self.guard()?;
        guard
            .fetch_columns_controlled(table.schema.as_deref(), &table.name, control)
            .await
            .map_err(|error| classify(&error))
    }

    pub async fn read_view_editability(
        &self,
        table: &TableInfo,
        control: &OperationControl,
    ) -> Result<Option<ViewEditability>, DriverFailurePresentation> {
        let known_view = self.views.contains(table);
        if !known_view && self.tables.contains(table) {
            return Ok(None);
        }
        let guard = self.guard()?;
        if !self.supports_updatable_views {
            if !known_view {
                match is_base_table(&guard, table, control).await? {
                    Some(false) => {}
                    Some(true) | None => return Ok(None),
                }
            }
            return Ok(Some(ViewEditability::NotUpdatable));
        }
        guard
            .fetch_view_editability_controlled(table.schema.as_deref(), &table.name, control)
            .await
            .map(Some)
            .map_err(|error| classify(&error))
    }

    pub async fn read_table_write_capabilities(
        &self,
        table: &TableInfo,
        control: &OperationControl,
    ) -> Result<ObjectWriteCapabilities, DriverFailurePresentation> {
        let guard = self.guard()?;
        guard
            .fetch_table_write_capabilities_controlled(table.schema.as_deref(), &table.name, control)
            .await
            .map_err(|error| classify(&error))
    }

    pub async fn read_enum_labels(
        &self,
        type_name: &bookie_core::QualifiedTypeName,
        control: &OperationControl,
    ) -> Result<Vec<String>, DriverFailurePresentation> {
        let guard = self.guard()?;
        guard
            .fetch_enum_labels_controlled(&type_name.schema, &type_name.name, control)
            .await
            .map_err(|error| classify(&error))
    }

    pub async fn server_version(
        &self,
        control: &OperationControl,
    ) -> Result<(Option<String>, std::time::Duration), DriverFailurePresentation> {
        let guard = self.guard()?;
        let started = std::time::Instant::now();
        let version = guard
            .server_version_controlled(control)
            .await
            .map_err(|error| classify(&error))?;
        Ok((version, started.elapsed()))
    }

    pub async fn table_sizes(
        &self,
        control: &OperationControl,
    ) -> Result<crate::table_sizes::SizeIndex, DriverFailurePresentation> {
        let guard = self.guard()?;
        crate::table_sizes::load_table_sizes(&guard, control)
            .await
            .map_err(|error| classify(&error))
    }

    pub async fn read_structure(
        &self,
        table: &TableInfo,
        capabilities: bookie_core::DriverCapabilities,
        control: &OperationControl,
    ) -> Result<TableStructure, DriverFailurePresentation> {
        let guard = self.guard()?;
        let schema = table.schema.as_deref();
        let (indexes, foreign_keys) =
            crate::structure_metadata::load_table_constraints(&guard, schema, &table.name, capabilities, control)
                .await
                .map_err(|error| classify(&error))?;
        let referenced_by = if capabilities.supports_foreign_key_metadata {
            guard
                .fetch_inbound_foreign_keys_controlled(schema, &table.name, control)
                .await
                .map_err(|error| classify(&error))?
        } else {
            Vec::new()
        };
        Ok(TableStructure {
            indexes_supported: capabilities.supports_index_metadata,
            foreign_keys_supported: capabilities.supports_foreign_key_metadata,
            indexes,
            foreign_keys,
            referenced_by,
        })
    }

    pub async fn read_catalog(
        &self,
        kind: bookie_core::CatalogObjectKind,
        control: &OperationControl,
    ) -> Result<Vec<bookie_core::CatalogObject>, DriverFailurePresentation> {
        let guard = self.guard()?;
        crate::catalog::list_objects_excluding(&guard, kind, None, &[], control)
            .await
            .map_err(|error| classify(&error))
    }

    pub async fn read_data_dictionary(
        &self,
        capabilities: bookie_core::DriverCapabilities,
        control: &OperationControl,
    ) -> Result<QueryResult, DriverFailurePresentation> {
        let guard = self.guard()?;
        let tables = guard
            .list_tables_bounded_controlled(control)
            .await
            .map_err(|error| classify(&error))?;
        crate::data_dictionary::load(&guard, None, &tables, capabilities, control)
            .await
            .map_err(|error| classify(&error))
    }

    pub async fn open_table_cursor(
        &self,
        table: &TableInfo,
        control: &OperationControl,
    ) -> Result<Option<PostgresTableCursor>, DriverFailurePresentation> {
        self.open_table_cursor_sorted(table, None, control).await
    }

    pub async fn open_table_cursor_sorted(
        &self,
        table: &TableInfo,
        sort: Option<&SortKeys>,
        control: &OperationControl,
    ) -> Result<Option<PostgresTableCursor>, DriverFailurePresentation> {
        if !self.supports_snapshot_cursor {
            if sort.is_some() {
                return Err(DriverFailurePresentation::Unsupported(
                    "Server-side table sorting is not available for this connection.".into(),
                ));
            }
            return Ok(None);
        }
        let guard = self.guard()?;
        PostgresTableCursor::open_sorted(&guard, table, sort, control)
            .await
            .map(Some)
    }
}

fn check_open_cancellation(cancellation: &CancellationToken) -> Result<(), OpenFailure> {
    let control = OperationControl::new(cancellation.clone(), None);
    bookie_core::check_pre_dispatch(&control).map_err(|error| OpenFailure::from_driver(&error))
}

impl ReadSession {
    fn validate_mongodb_import_database(&self, requested: &str) -> Result<(), DriverFailurePresentation> {
        if self.database_name != requested {
            return Err(DriverFailurePresentation::Unsupported(
                "the import target database differs from the active connection".into(),
            ));
        }
        Ok(())
    }

    pub async fn import_documents(
        &self,
        database: &str,
        collection: &str,
        documents: &[Vec<bookie_core::import::DocumentField<'_>>],
        control: &OperationControl,
    ) -> Result<u64, DriverFailurePresentation> {
        if !self.writable {
            return Err(DriverFailurePresentation::Unsupported(
                "this session was opened for reading and cannot save changes".into(),
            ));
        }
        self.validate_mongodb_import_database(database)?;
        self.guard()?
            .insert_documents_for_target(database, collection, documents, control)
            .await
            .map_err(|error| classify(&error))
    }

    pub async fn import_key_values(
        &self,
        database: &str,
        items: &[bookie_core::import::KeyValueItem<'_>],
        control: &OperationControl,
    ) -> Result<u64, DriverFailurePresentation> {
        if !self.writable {
            return Err(DriverFailurePresentation::Unsupported(
                "this session was opened for reading and cannot save changes".into(),
            ));
        }
        self.guard()?
            .insert_key_values_controlled(database, items, control)
            .await
            .map_err(|error| classify(&error))
    }

    fn validate_write_batch(
        &self,
        statements: &[(String, Vec<bookie_core::Value>)],
    ) -> Result<(), DriverFailurePresentation> {
        if !self.writable {
            return Err(DriverFailurePresentation::Unsupported(
                "this session was opened for reading and cannot save changes".into(),
            ));
        }
        if let Some(index) = statements.iter().position(|(sql, _)| {
            bookie_core::sql_lex::split_statements(sql, &self.driver_id).len() != 1
                || bookie_core::sql_lex::has_executable_comment(sql, &self.driver_id)
        }) {
            return Err(DriverFailurePresentation::Unsupported(format!(
                "change {} is not a single statement",
                index + 1
            )));
        }
        Ok(())
    }

    fn refuse_free_form_on_a_writable_session(&self) -> Result<(), DriverFailurePresentation> {
        if self.writable {
            return Err(DriverFailurePresentation::Unsupported(
                "a session opened for saving changes does not run free-form statements".into(),
            ));
        }
        Ok(())
    }

    pub async fn apply_changes(
        &self,
        statements: &[(String, Vec<bookie_core::Value>)],
        expect_one: &[usize],
        control: &OperationControl,
    ) -> Result<Vec<u64>, DriverFailurePresentation> {
        self.validate_write_batch(statements)?;
        let guard = self.guard()?;
        guard
            .execute_in_transaction_checked_controlled(statements, expect_one, control)
            .await
            .map_err(|error| classify(&error))
    }

    pub async fn apply_changes_with_messages(
        &self,
        statements: &[(String, Vec<bookie_core::Value>)],
        expect_one: &[usize],
        control: &OperationControl,
    ) -> Result<bookie_core::TransactionExecResult, DriverFailurePresentation> {
        self.validate_write_batch(statements)?;
        let guard = self.guard()?;
        guard
            .execute_in_transaction_checked_with_messages_controlled(statements, expect_one, control)
            .await
            .map_err(|error| classify(&error))
    }

    pub async fn apply_table_changes_with_messages(
        &self,
        table: &TableInfo,
        intent: &crate::write_capabilities::TableWriteIntent,
        statements: &[(String, Vec<bookie_core::Value>)],
        expect_one: &[usize],
        control: &OperationControl,
    ) -> Result<bookie_core::TransactionExecResult, DriverFailurePresentation> {
        if *intent != crate::write_capabilities::TableWriteIntent::Other {
            let capabilities = match self.read_table_write_capabilities(table, control).await {
                Ok(capabilities) => capabilities,
                Err(error) if control.cancellation_token().is_cancelled() => return Err(error),
                Err(_) => ObjectWriteCapabilities::unknown(),
            };
            crate::write_capabilities::validate_intent(&capabilities, intent)
                .map_err(|error| DriverFailurePresentation::WriteCapabilityDenied(error.to_string()))?;
        }
        self.apply_changes_with_messages(statements, expect_one, control).await
    }

    pub async fn run_query_batch(
        &self,
        sql: &str,
        params: &[bookie_core::Value],
        max_rows: usize,
        control: &OperationControl,
    ) -> Result<bookie_core::QueryResultBatch, DriverFailurePresentation> {
        self.refuse_free_form_on_a_writable_session()?;
        let guard = self.guard()?;
        guard
            .query_result_sets_bounded_controlled(sql, params, max_rows, bookie_core::MAX_QUERY_RESULT_BYTES, control)
            .await
            .map_err(|error| classify(&error))
    }

    pub async fn open_interactive(
        &self,
    ) -> Result<crate::interactive_session::SharedSession, DriverFailurePresentation> {
        let guard = self.guard()?;
        let session = guard
            .open_session_with_audit()
            .await
            .map_err(|error| classify(&error))?;
        Ok(crate::interactive_session::SharedSession::new(Some(
            crate::interactive_session::SessionHandle::Audited(session),
        )))
    }

    pub async fn run_query(
        &self,
        sql: &str,
        control: &OperationControl,
    ) -> Result<QueryResult, DriverFailurePresentation> {
        self.refuse_free_form_on_a_writable_session()?;
        let guard = self.guard()?;
        guard
            .query_controlled(sql, control)
            .await
            .map_err(|error| classify(&error))
    }

    pub async fn cancel_server_process(
        &self,
        process_id: i64,
        control: &OperationControl,
    ) -> Result<bookie_core::QueryResult, DriverFailurePresentation> {
        if !self.writable {
            return Err(DriverFailurePresentation::Unsupported(
                "cancelling a server process requires a writable connection".into(),
            ));
        }
        let sql = crate::server_process::cancel_statement(&self.driver_id, process_id).ok_or_else(|| {
            DriverFailurePresentation::Unsupported("cancelling processes is not supported for this connection".into())
        })?;
        let statements = bookie_core::sql_lex::split_statements(&sql, &self.driver_id);
        let facts = bookie_policy::classify(&sql, &self.driver_id);
        if statements.len() != 1
            || facts.parse_error.is_some()
            || facts.class != bookie_policy::StatementClass::Administrative
            || !facts.writes()
        {
            return Err(DriverFailurePresentation::Unsupported(
                "the server process cancellation command was not recognized as one administrative statement".into(),
            ));
        }
        self.guard()?
            .query_controlled(&sql, control)
            .await
            .map_err(|error| classify(&error))
    }

    pub async fn run_query_params(
        &self,
        sql: &str,
        params: &[bookie_core::Value],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverFailurePresentation> {
        self.refuse_free_form_on_a_writable_session()?;
        let guard = self.guard()?;
        guard
            .query_params_controlled(sql, params, control)
            .await
            .map_err(|error| classify(&error))
    }
}

fn selected_database(saved: &str, default: &str) -> String {
    if saved.is_empty() {
        default.to_owned()
    } else {
        saved.to_owned()
    }
}

#[cfg(test)]
mod import_tests {
    use super::selected_database;

    #[test]
    fn an_empty_saved_database_uses_the_driver_default() {
        assert_eq!(selected_database("", "test"), "test");
        assert_eq!(selected_database("catalog", "test"), "catalog");
    }
}

#[cfg(test)]
mod cancel_process_tests {
    use super::*;
    use bookie_core::{DatabaseDriver, DriverError};
    use bookie_policy::{ApprovalOutcome, ApprovalRequest, ApprovalSink};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct PostgresFixture(Arc<crate::scripted_driver::Script>);

    #[async_trait::async_trait]
    impl DatabaseDriver for PostgresFixture {
        fn id(&self) -> &'static str {
            "postgres"
        }
        fn display_name(&self) -> &'static str {
            "PostgreSQL fixture"
        }
        fn default_port(&self) -> u16 {
            5432
        }
        async fn connect(&self, options: bookie_core::ConnectOptions) -> Result<Box<dyn Connection>, DriverError> {
            crate::scripted_driver::ScriptedDriver(self.0.clone())
                .connect(options)
                .await
        }
    }

    struct Approve(AtomicUsize);

    #[async_trait::async_trait]
    impl ApprovalSink for Approve {
        async fn request(&self, _: ApprovalRequest) -> ApprovalOutcome {
            self.0.fetch_add(1, Ordering::SeqCst);
            ApprovalOutcome::AllowOnce
        }
    }

    #[tokio::test]
    async fn approved_process_cancellation_reaches_the_guarded_connection() {
        let script = crate::scripted_driver::Script::new();
        let mut registry = DriverRegistry::new();
        registry.register(Arc::new(PostgresFixture(script.clone())));
        let database = Arc::new(DatabaseService::new_isolated());
        let approval = Arc::new(Approve(AtomicUsize::new(0)));
        database.set_approval_sink(approval.clone());
        let mut saved = crate::scripted_driver::saved_connection();
        saved.driver_id = "postgres".into();
        saved.read_only = false;
        saved.environment = bookie_core::Environment::Prod;
        let session = ReadSession::open(
            saved,
            Arc::new(registry),
            database,
            CancellationToken::new(),
            SessionAccess::Writable,
        )
        .await
        .unwrap();
        let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
        session.cancel_server_process(42, &control).await.unwrap();
        assert_eq!(approval.0.load(Ordering::SeqCst), 1);
        assert!(script.calls().iter().any(|sql| sql == "SELECT pg_cancel_backend(42);"));
    }
}

impl ReadSession {
    pub async fn with_subscription<T, F, Fut>(
        &self,
        registry: &bookie_core::DriverRegistry,
        control: &OperationControl,
        work: F,
    ) -> Result<T, DriverFailurePresentation>
    where
        F: FnOnce(bookie_core::ConnectOptions) -> Fut,
        Fut: std::future::Future<Output = Result<T, bookie_core::DriverError>>,
    {
        let guard = self.guard()?;
        let saved = crate::read_session::saved_connection(self.id)
            .await
            .map_err(|error| DriverFailurePresentation::Unsupported(error.to_string()))?
            .ok_or_else(|| {
                DriverFailurePresentation::Unsupported("only a saved connection can be subscribed to".into())
            })?;
        let driver = registry.get(&self.driver_id).ok_or_else(|| {
            DriverFailurePresentation::Unsupported(format!("driver {} not registered", self.driver_id))
        })?;
        let environment = bookie_transport::SshEnvironment::builtin(bookie_ssh::UnknownHostKey::Refuse);
        crate::database_subscription::with_subscription_endpoint(&guard, &*driver, &saved, &environment, control, work)
            .await
            .map_err(|error| classify(&error))
    }
}

impl ReadSession {
    pub fn overview(&self) -> Vec<crate::database_service::ConnectionOverview> {
        self.database.connection_overview()
    }
}

impl Drop for ReadSession {
    fn drop(&mut self) {
        self.database.close_generation(self.id, self.generation);
    }
}

#[cfg(test)]
mod table_select_tests {
    use super::*;

    fn table(schema: Option<&str>, name: &str) -> TableInfo {
        TableInfo {
            schema: schema.map(str::to_owned),
            name: name.into(),
        }
    }

    fn column(name: &str, primary_key: bool) -> bookie_core::ColumnInfo {
        bookie_core::ColumnInfo {
            name: name.into(),
            data_type: "text".into(),
            nullable: false,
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

    #[test]
    fn sorting_quotes_names_and_appends_unique_key_ties() {
        let columns = vec![
            column("tenant", true),
            column("id", true),
            column("x\"; DROP TABLE t; --", false),
        ];
        let request = SortKeys::single(columns[2].name.clone(), false);
        let sql = table_select_sorted(&table(Some("s\"chema"), "t"), &columns, &request).unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM \"s\"\"chema\".\"t\" ORDER BY \"x\"\"; DROP TABLE t; --\" DESC NULLS LAST, \"tenant\" ASC, \"id\" ASC"
        );
    }

    #[test]
    fn sorting_rejects_unknown_or_ambiguous_metadata_columns() {
        let columns = vec![column("id", true), column("id", false)];
        for name in ["missing", "id"] {
            let request = SortKeys::single(name, true);
            assert!(table_select_sorted(&table(None, "t"), &columns, &request).is_err());
        }
    }

    #[test]
    fn multi_key_sorting_orders_by_each_key_then_the_unselected_primary_key() {
        let columns = vec![column("id", true), column("label", false), column("note", false)];
        let request = SortKeys::new(vec![
            TableSort {
                column: "label".into(),
                ascending: false,
            },
            TableSort {
                column: "note".into(),
                ascending: true,
            },
        ])
        .unwrap();
        let sql = table_select_sorted(&table(None, "t"), &columns, &request).unwrap();
        assert_eq!(
            sql,
            "SELECT * FROM \"t\" ORDER BY \"label\" DESC NULLS LAST, \"note\" ASC NULLS LAST, \"id\" ASC"
        );
    }

    #[test]
    fn multi_key_sorting_rejects_a_key_that_is_unknown_or_ambiguous() {
        let columns = vec![column("id", true), column("id", false), column("a", false)];
        for second in ["missing", "id"] {
            let request = SortKeys::new(vec![
                TableSort {
                    column: "a".into(),
                    ascending: true,
                },
                TableSort {
                    column: second.into(),
                    ascending: true,
                },
            ])
            .unwrap();
            assert!(table_select_sorted(&table(None, "t"), &columns, &request).is_err());
        }
    }

    #[test]
    fn a_table_with_a_primary_key_is_read_in_key_order() {
        let sql = table_select(&table(Some("public"), "customers"), &["id".into()]);
        assert_eq!(sql, r#"SELECT * FROM "public"."customers" ORDER BY "id""#);
    }

    #[test]
    fn a_composite_key_orders_by_every_key_column_and_quotes_each() {
        let sql = table_select(&table(None, "t"), &["a b".into(), "c".into()]);
        assert_eq!(sql, r#"SELECT * FROM "t" ORDER BY "a b", "c""#);
    }

    #[test]
    fn a_table_without_a_primary_key_keeps_the_plain_select() {
        assert_eq!(
            table_select(&table(Some("s"), "log"), &[]),
            r#"SELECT * FROM "s"."log""#
        );
    }

    mod interactive {
        use std::time::Duration;

        use bookie_core::{ConnectOptions, DatabaseDriver, DriverRegistry, OperationControl, Session};

        use super::super::*;
        use crate::interactive_session::{SharedSession, commit_session, rollback_and_close};

        async fn fixture() -> (
            tempfile::TempDir,
            std::path::PathBuf,
            Box<dyn bookie_core::Connection>,
            SavedConnection,
        ) {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("interactive.db");
            std::fs::File::create(&path).unwrap();
            let writer = drivers_sqlite::SqliteDriver
                .connect(ConnectOptions {
                    database: path.to_string_lossy().into_owned(),
                    ..ConnectOptions::default()
                })
                .await
                .unwrap();
            writer
                .execute("CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT)")
                .await
                .unwrap();
            writer.execute("INSERT INTO items VALUES (1, 'a')").await.unwrap();
            let mut saved = crate::open_request::file_connection(&crate::open_request::classify_file(&path).unwrap());
            saved.read_only = false;
            (directory, path, writer, saved)
        }

        fn registry() -> Arc<DriverRegistry> {
            let mut registry = DriverRegistry::new();
            registry.register(Arc::new(drivers_sqlite::SqliteDriver));
            Arc::new(registry)
        }

        #[tokio::test]
        async fn read_session_reports_transaction_support_for_its_database() {
            let (_directory, _path, _writer, saved) = fixture().await;
            let file = ReadSession::open(
                saved.clone(),
                registry(),
                Arc::new(DatabaseService::new_isolated()),
                CancellationToken::new(),
                SessionAccess::Writable,
            )
            .await
            .unwrap();
            assert!(file.supports_interactive_transactions);

            let mut memory_saved = saved;
            memory_saved.database = ":memory:".into();
            let memory = ReadSession::open(
                memory_saved,
                registry(),
                Arc::new(DatabaseService::new_isolated()),
                CancellationToken::new(),
                SessionAccess::Writable,
            )
            .await
            .unwrap();
            assert!(!memory.supports_interactive_transactions);
        }

        async fn name(writer: &dyn bookie_core::Connection) -> bookie_core::Value {
            let rows = writer.query("SELECT name FROM items WHERE id = 1").await.unwrap();
            rows.rows[0][0].clone()
        }

        async fn run(shared: &SharedSession, sql: &str) -> Result<(), bookie_core::DriverError> {
            let control = OperationControl::with_timeout(Duration::from_secs(5));
            let mut guard = shared.lock().await;
            let session = guard.as_mut().expect("open session");
            session.query_params_controlled(sql, &[], &control).await.map(|_| ())
        }

        struct GrantsConnection(Box<dyn bookie_core::Connection>);

        #[async_trait::async_trait]
        impl bookie_core::Connection for GrantsConnection {
            async fn list_tables(&self) -> Result<Vec<TableInfo>, bookie_core::DriverError> {
                self.0.list_tables().await
            }
            async fn fetch_columns(
                &self,
                schema: Option<&str>,
                table: &str,
            ) -> Result<Vec<bookie_core::ColumnInfo>, bookie_core::DriverError> {
                self.0.fetch_columns(schema, table).await
            }
            async fn fetch_rows(
                &self,
                schema: Option<&str>,
                table: &str,
                offset: u64,
                limit: u64,
            ) -> Result<QueryResult, bookie_core::DriverError> {
                self.0.fetch_rows(schema, table, offset, limit).await
            }
            async fn query(&self, sql: &str) -> Result<QueryResult, bookie_core::DriverError> {
                self.0.query(sql).await
            }
            async fn query_params(
                &self,
                sql: &str,
                params: &[bookie_core::Value],
            ) -> Result<QueryResult, bookie_core::DriverError> {
                self.0.query_params(sql, params).await
            }
            async fn execute(&self, sql: &str) -> Result<bookie_core::ExecResult, bookie_core::DriverError> {
                self.0.execute(sql).await
            }
            async fn execute_params(
                &self,
                sql: &str,
                params: &[bookie_core::Value],
            ) -> Result<bookie_core::ExecResult, bookie_core::DriverError> {
                self.0.execute_params(sql, params).await
            }
            async fn execute_in_transaction(
                &self,
                statements: &[(String, Vec<bookie_core::Value>)],
            ) -> Result<Vec<u64>, bookie_core::DriverError> {
                self.0.execute_in_transaction(statements).await
            }
            async fn ping(&self) -> Result<(), bookie_core::DriverError> {
                self.0.ping().await
            }
            async fn execute_in_transaction_checked(
                &self,
                statements: &[(String, Vec<bookie_core::Value>)],
                expect_one: &[usize],
            ) -> Result<Vec<u64>, bookie_core::DriverError> {
                self.0.execute_in_transaction_checked(statements, expect_one).await
            }
            async fn close(self: Box<Self>) -> Result<(), bookie_core::DriverError> {
                self.0.close().await
            }
            async fn fetch_table_write_capabilities(
                &self,
                _schema: Option<&str>,
                _table: &str,
            ) -> Result<bookie_core::ObjectWriteCapabilities, bookie_core::DriverError> {
                Ok(bookie_core::ObjectWriteCapabilities {
                    update: bookie_core::WriteCapability::Denied,
                    ..bookie_core::ObjectWriteCapabilities::unknown()
                })
            }
        }

        struct GrantsDriver;

        #[async_trait::async_trait]
        impl DatabaseDriver for GrantsDriver {
            fn id(&self) -> &'static str {
                "sqlite"
            }
            fn display_name(&self) -> &'static str {
                "SQLite with denied updates"
            }
            fn default_port(&self) -> u16 {
                0
            }
            fn is_file_based(&self) -> bool {
                true
            }
            async fn connect(
                &self,
                opts: ConnectOptions,
            ) -> Result<Box<dyn bookie_core::Connection>, bookie_core::DriverError> {
                Ok(Box::new(GrantsConnection(
                    drivers_sqlite::SqliteDriver.connect(opts).await?,
                )))
            }
        }

        fn grants_registry() -> Arc<DriverRegistry> {
            let mut registry = DriverRegistry::new();
            registry.register(Arc::new(GrantsDriver));
            Arc::new(registry)
        }

        #[tokio::test]
        async fn reported_capabilities_reach_read_sessions_and_refuse_a_denied_save() {
            let (_directory, _path, writer, saved) = fixture().await;
            let table = TableInfo {
                schema: None,
                name: "items".into(),
            };
            let control = OperationControl::with_timeout(Duration::from_secs(5));
            let reader = ReadSession::open(
                saved.clone(),
                grants_registry(),
                Arc::new(DatabaseService::new_isolated()),
                CancellationToken::new(),
                SessionAccess::ReadOnly,
            )
            .await
            .unwrap();
            assert_eq!(
                reader
                    .read_table_write_capabilities(&table, &control)
                    .await
                    .unwrap()
                    .update,
                bookie_core::WriteCapability::Denied
            );

            let session = ReadSession::open(
                saved,
                grants_registry(),
                Arc::new(DatabaseService::new_isolated()),
                CancellationToken::new(),
                SessionAccess::Writable,
            )
            .await
            .unwrap();
            let refused = session
                .apply_table_changes_with_messages(
                    &table,
                    &crate::write_capabilities::TableWriteIntent::Update {
                        columns: vec!["name".into()],
                    },
                    &[("UPDATE items SET name = 'refused' WHERE id = 1".into(), Vec::new())],
                    &[0],
                    &control,
                )
                .await;
            assert!(
                matches!(refused, Err(DriverFailurePresentation::WriteCapabilityDenied(_))),
                "{refused:?}"
            );
            assert_eq!(name(writer.as_ref()).await, bookie_core::Value::Text("a".into()));
            session
                .apply_table_changes_with_messages(
                    &table,
                    &crate::write_capabilities::TableWriteIntent::Insert {
                        columns: vec!["id".into(), "name".into()],
                    },
                    &[("INSERT INTO items VALUES (2, 'b')".into(), Vec::new())],
                    &[0],
                    &control,
                )
                .await
                .unwrap();
        }

        #[tokio::test]
        async fn a_table_save_with_unknown_capabilities_still_reaches_the_database() {
            let (_directory, _path, writer, saved) = fixture().await;
            let session = ReadSession::open(
                saved,
                registry(),
                Arc::new(DatabaseService::new_isolated()),
                CancellationToken::new(),
                SessionAccess::Writable,
            )
            .await
            .unwrap();
            let table = TableInfo {
                schema: None,
                name: "items".into(),
            };
            let control = OperationControl::with_timeout(Duration::from_secs(5));
            assert_eq!(
                session.read_table_write_capabilities(&table, &control).await.unwrap(),
                bookie_core::ObjectWriteCapabilities::unknown()
            );
            session
                .apply_table_changes_with_messages(
                    &table,
                    &crate::write_capabilities::TableWriteIntent::Update {
                        columns: vec!["name".into()],
                    },
                    &[("UPDATE items SET name = 'saved' WHERE id = 1".into(), Vec::new())],
                    &[0],
                    &control,
                )
                .await
                .unwrap();
            assert_eq!(name(writer.as_ref()).await, bookie_core::Value::Text("saved".into()));
        }

        #[tokio::test]
        async fn a_read_session_transaction_refuses_writes_and_changes_nothing() {
            let (_directory, _path, writer, saved) = fixture().await;
            let session = ReadSession::open(
                saved,
                registry(),
                Arc::new(DatabaseService::new_isolated()),
                CancellationToken::new(),
                SessionAccess::ReadOnly,
            )
            .await
            .unwrap();
            let shared = session.open_interactive().await.unwrap();
            for sql in [
                "UPDATE items SET name = 'x'",
                "DELETE FROM items",
                "INSERT INTO items VALUES (2, 'b')",
            ] {
                assert!(
                    run(&shared, sql).await.is_err(),
                    "write accepted on a read session: {sql}"
                );
            }
            assert_eq!(name(writer.as_ref()).await, bookie_core::Value::Text("a".into()));
            let _ = rollback_and_close(&shared).await;
        }

        #[tokio::test]
        async fn a_writable_transaction_rolls_back_and_commits_through_the_guard() {
            let (_directory, _path, writer, saved) = fixture().await;
            let session = ReadSession::open(
                saved,
                registry(),
                Arc::new(DatabaseService::new_isolated()),
                CancellationToken::new(),
                SessionAccess::Writable,
            )
            .await
            .unwrap();

            let shared = session.open_interactive().await.unwrap();
            run(&shared, "BEGIN").await.unwrap();
            run(&shared, "UPDATE items SET name = 'rolled back' WHERE id = 1")
                .await
                .unwrap();
            rollback_and_close(&shared).await.unwrap();
            assert_eq!(name(writer.as_ref()).await, bookie_core::Value::Text("a".into()));

            let shared = session.open_interactive().await.unwrap();
            run(&shared, "BEGIN").await.unwrap();
            run(&shared, "UPDATE items SET name = 'committed' WHERE id = 1")
                .await
                .unwrap();
            commit_session(&shared).await.unwrap();
            assert_eq!(
                name(writer.as_ref()).await,
                bookie_core::Value::Text("committed".into())
            );
            assert!(
                run(&shared, "BEGIN; UPDATE items SET name = 'hidden' WHERE id = 1")
                    .await
                    .is_err(),
                "transaction control hidden in a batch is refused"
            );
        }
    }
}

#[cfg(test)]
mod group_and_tag_tests {
    use super::*;

    #[test]
    fn a_group_and_tags_are_checked_and_saved_with_the_connection_id() {
        assert!(check_group_and_tags("work/prod", "billing, eu").is_ok());
        assert!(check_group_and_tags("", "").is_ok(), "both optional");
        assert!(
            check_group_and_tags("a/b/c/d/e/f/g/h/i/j/k/l", "").is_err(),
            "a path has a depth limit"
        );
        assert!(
            check_group_and_tags("", &"x".repeat(500)).is_err(),
            "a tag has a length limit"
        );
        let id = Uuid::from_u128(0x4521_0001);
        crate::service_runtime::block_on(set_connection_group_and_tags(id, " work/prod ", "eu, billing, EU")).unwrap();
        let stored = crate::service_runtime::block_on(bookie_storage::load_organization())
            .unwrap()
            .get(id);
        assert_eq!(stored.group.as_deref(), Some("work / prod"));
        assert_eq!(stored.tags, ["billing", "eu"]);
        crate::service_runtime::block_on(set_connection_group_and_tags(id, "", "")).unwrap();
        assert!(
            crate::service_runtime::block_on(bookie_storage::load_organization())
                .unwrap()
                .get(id)
                .is_empty()
        );
    }
}

#[cfg(test)]
mod bounded_relation_presence_tests {
    use super::base_table_presence;
    use bookie_core::{CatalogListing, TableInfo};

    fn relation(name: &str) -> TableInfo {
        TableInfo {
            schema: Some("public".into()),
            name: name.into(),
        }
    }

    #[test]
    fn a_relation_beyond_a_truncated_catalog_is_not_misclassified_as_a_view() {
        let listing = CatalogListing {
            items: vec![relation("first")],
            truncated: true,
        };

        assert_eq!(base_table_presence(&listing, &relation("after_cap")), None);
    }

    #[test]
    fn a_complete_catalog_can_distinguish_a_missing_relation_from_a_table() {
        let listing = CatalogListing {
            items: vec![relation("first")],
            truncated: false,
        };

        assert_eq!(base_table_presence(&listing, &relation("first")), Some(true));
        assert_eq!(base_table_presence(&listing, &relation("missing")), Some(false));
    }
}
