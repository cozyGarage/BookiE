#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
#[cfg(target_os = "linux")]
use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
use std::{
    fs::File,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;
use duckdb::{
    AccessMode, Config, Connection as DuckConnection, core::LogicalTypeId, params_from_iter, types::ValueRef,
};

use bookie_core::sql_dialect::rows_page_sql;
use bookie_core::{
    ColumnInfo, ConnectOptions, Connection, DatabaseDriver, DriverError, DriverMaturity, DriverValueInputCapabilities,
    EnumInputStyle, ExecResult, MAX_QUERY_ROWS, OperationControl, QueryResult, QueryResultBudget, QueryRows, TableInfo,
    Value, check_pre_dispatch, run_server_cancellable,
};
use tempfile::TempDir;

mod temporal;
mod type_name;

pub struct DuckdbDriver;

#[async_trait]
impl DatabaseDriver for DuckdbDriver {
    fn catalog_object_kinds(&self) -> &'static [bookie_core::CatalogObjectKind] {
        &[bookie_core::CatalogObjectKind::Routine]
    }

    fn value_input_capabilities(&self) -> DriverValueInputCapabilities {
        DriverValueInputCapabilities {
            bit_string_input: true,
            extended_calendar_dates: true,
            timestamp_with_timezone: true,
            temporal_fraction_precision: true,
            ..DriverValueInputCapabilities::default()
        }
    }

    fn enum_input_style(&self) -> EnumInputStyle {
        EnumInputStyle::SqlQuotedLabel
    }

    fn id(&self) -> &'static str {
        "duckdb"
    }

    fn supports_value_search(&self) -> bool {
        true
    }

    fn import_upsert(&self) -> bookie_core::ImportUpsertStyle {
        bookie_core::ImportUpsertStyle::OnConflict
    }

    fn display_name(&self) -> &'static str {
        "DuckDB"
    }

    fn maturity(&self) -> DriverMaturity {
        DriverMaturity::Experimental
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

    fn initialize_new_database_file(&self, path: &std::path::Path) -> Result<(), DriverError> {
        initialize_database_file(path)
    }

    async fn connect(&self, opts: ConnectOptions) -> Result<Box<dyn Connection>, DriverError> {
        opts.tls.reject_unsupported_fingerprint()?;
        let path = opts.database.clone();
        let read_only = opts.read_only;
        let (conn, selected_file) = tokio::task::spawn_blocking(move || open_path_with_access(&path, read_only))
            .await
            .map_err(|e| DriverError::Internal(format!("duckdb connect join: {e}")))??;
        Ok(Box::new(DuckdbConnection {
            session: Arc::new(DuckdbSession {
                interrupt: conn.interrupt_handle(),
                conn: Mutex::new(conn),
                turn: Arc::new(tokio::sync::Mutex::new(())),
                _selected_file: selected_file,
            }),
        }))
    }
}

fn open_path_with_access(
    path: &str,
    read_only: bool,
) -> Result<(DuckConnection, Option<SelectedFlatFile>), DriverError> {
    if !read_only {
        return open_path(path).map(|conn| (conn, None));
    }
    if path.is_empty() || path == ":memory:" {
        return Err(DriverError::Unsupported(
            "read-only DuckDB requires a database file or a selected flat file".into(),
        ));
    }
    require_existing_file(path)?;
    if let Some(reader_fn) = flat_file_reader_fn(path) {
        let (conn, selected_file) = open_read_only_flat_file(path, reader_fn)?;
        return Ok((conn, Some(selected_file)));
    }

    let config = Config::default()
        .access_mode(AccessMode::ReadOnly)
        .map_err(map_duck_error)?
        .enable_external_access(false)
        .map_err(map_duck_error)?;
    let conn = DuckConnection::open_with_flags(path, config).map_err(map_duck_error)?;
    conn.execute_batch("SET lock_configuration = true;")
        .map_err(map_duck_error)?;
    Ok((conn, None))
}

#[cfg(target_os = "linux")]
fn open_read_only_flat_file(path: &str, reader_fn: &str) -> Result<(DuckConnection, SelectedFlatFile), DriverError> {
    let canonical = std::fs::canonicalize(path).map_err(map_file_error)?;
    let before_open = std::fs::metadata(&canonical).map_err(map_file_error)?;
    if !before_open.is_file() {
        return Err(DriverError::PolicyDenied(
            "the selected DuckDB input must be a regular file".into(),
        ));
    }
    let file = open_selected_file(&canonical, &before_open)?;
    let opened = file.metadata().map_err(map_file_error)?;
    let after_open = std::fs::metadata(&canonical).map_err(map_file_error)?;
    if !opened.is_file() || !same_file_identity(&before_open, &opened) || !same_file_identity(&opened, &after_open) {
        return Err(DriverError::PolicyDenied(
            "the selected DuckDB input changed during read-only connection setup".into(),
        ));
    }

    let parent = canonical
        .parent()
        .ok_or_else(|| DriverError::Unsupported("selected DuckDB input has no parent directory".into()))?;
    let private_dir = private_alias_directory(parent, opened.dev())?;
    let pinned_path = private_dir.path().join("selected-input");
    std::fs::hard_link(&canonical, &pinned_path).map_err(map_file_error)?;
    let alias_metadata = std::fs::metadata(&pinned_path).map_err(map_file_error)?;
    if !same_file_identity(&opened, &alias_metadata) {
        return Err(DriverError::PolicyDenied(
            "the selected DuckDB input changed while it was being pinned".into(),
        ));
    }
    let stable_path = pinned_path.to_string_lossy();
    let conn = DuckConnection::open_in_memory().map_err(map_duck_error)?;
    conn.execute_batch(&format!(
        "SET allowed_paths = ['{}']; \
         SET enable_external_access = false; \
         CREATE VIEW {} AS SELECT * FROM {}('{}'); \
         SET lock_configuration = true;",
        escape_duckdb_literal(&stable_path),
        quote_ident(&derive_view_name(path)),
        reader_fn,
        escape_duckdb_literal(&stable_path)
    ))
    .map_err(map_duck_error)?;
    Ok((
        conn,
        SelectedFlatFile {
            _file: file,
            _private_dir: private_dir,
        },
    ))
}

#[cfg(target_os = "linux")]
fn private_alias_directory(parent: &std::path::Path, device: u64) -> Result<TempDir, DriverError> {
    let mut candidates = vec![parent.to_path_buf()];
    candidates.extend(
        ["XDG_CACHE_HOME", "HOME"]
            .into_iter()
            .filter_map(std::env::var_os)
            .map(std::path::PathBuf::from),
    );
    candidates.push(std::env::temp_dir());

    let mut last_error = None;
    for candidate in candidates {
        let Ok(metadata) = std::fs::metadata(&candidate) else {
            continue;
        };
        if !metadata.is_dir() || metadata.dev() != device {
            continue;
        }
        match tempfile::Builder::new().prefix(".bookie-duckdb-").tempdir_in(candidate) {
            Ok(directory) => return Ok(directory),
            Err(error) => last_error = Some(error),
        }
    }
    match last_error {
        Some(error) => Err(map_file_error(error)),
        None => Err(DriverError::Unsupported(
            "no writable private directory shares the selected DuckDB file system".into(),
        )),
    }
}

#[cfg(target_os = "linux")]
fn open_selected_file(path: &std::path::Path, expected: &std::fs::Metadata) -> Result<File, DriverError> {
    use std::os::unix::fs::OpenOptionsExt;

    let path_fd = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(map_file_error)?;
    let pinned = path_fd.metadata().map_err(map_file_error)?;
    if !pinned.is_file() || !same_file_identity(expected, &pinned) {
        return Err(DriverError::PolicyDenied(
            "the selected DuckDB input changed during read-only connection setup".into(),
        ));
    }

    let proc_fd_dir = std::path::Path::new("/proc/self/fd");
    if !proc_fd_dir.is_dir() {
        return Err(DriverError::Unsupported(
            "read-only DuckDB flat-file access requires Linux procfs file descriptors".into(),
        ));
    }
    let pinned_path = proc_fd_dir.join(path_fd.as_raw_fd().to_string());
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(pinned_path)
        .map_err(map_file_error)?;
    let opened = file.metadata().map_err(map_file_error)?;
    if !opened.is_file() || !same_file_identity(&pinned, &opened) {
        return Err(DriverError::PolicyDenied(
            "the selected DuckDB input changed during read-only connection setup".into(),
        ));
    }
    Ok(file)
}

#[cfg(not(target_os = "linux"))]
fn open_read_only_flat_file(_path: &str, _reader_fn: &str) -> Result<(DuckConnection, SelectedFlatFile), DriverError> {
    Err(DriverError::Unsupported(
        "read-only DuckDB flat-file access is supported only on Linux".into(),
    ))
}

#[cfg(target_os = "linux")]
fn same_file_identity(left: &std::fs::Metadata, right: &std::fs::Metadata) -> bool {
    left.dev() == right.dev() && left.ino() == right.ino()
}

fn map_file_error(error: std::io::Error) -> DriverError {
    DriverError::Internal(format!("DuckDB selected file setup failed: {error}"))
}

/// A `.duckdb`/`.db` file opens directly. A flat data file (Parquet,
/// CSV, TSV, JSON) isn't a DuckDB database at all -- open an in-memory
/// database instead and expose the file as a view through DuckDB's own
/// file-reading functions, so the rest of the driver (which only knows
/// how to query DuckDB tables/views) needs no special case.
fn open_path(path: &str) -> Result<DuckConnection, DriverError> {
    if path.is_empty() || path == ":memory:" {
        return DuckConnection::open_in_memory().map_err(map_duck_error);
    }
    require_existing_file(path)?;
    let Some(reader_fn) = flat_file_reader_fn(path) else {
        return DuckConnection::open(path).map_err(map_duck_error);
    };
    let conn = DuckConnection::open_in_memory().map_err(map_duck_error)?;
    let sql = format!(
        "CREATE VIEW {} AS SELECT * FROM {}('{}')",
        quote_ident(&derive_view_name(path)),
        reader_fn,
        escape_duckdb_literal(path)
    );
    conn.execute(&sql, []).map_err(map_duck_error)?;
    Ok(conn)
}

fn initialize_database_file(path: &std::path::Path) -> Result<(), DriverError> {
    let directory = path.parent().filter(|parent| !parent.as_os_str().is_empty());
    let staging = tempfile::Builder::new()
        .prefix(".bookie-new-")
        .tempdir_in(directory.unwrap_or_else(|| std::path::Path::new(".")))
        .map_err(map_file_error)?;
    let staged = staging.path().join("database");
    DuckConnection::open(&staged).map_err(map_duck_error)?;
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o600)).map_err(map_file_error)?;
    std::fs::rename(&staged, path).map_err(map_file_error)
}

fn require_existing_file(path: &str) -> Result<(), DriverError> {
    if std::path::Path::new(path).exists() {
        return Ok(());
    }
    Err(DriverError::DatabaseFileNotFound(path.to_string()))
}

fn flat_file_reader_fn(path: &str) -> Option<&'static str> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".parquet") {
        Some("read_parquet")
    } else if lower.ends_with(".csv") || lower.ends_with(".tsv") {
        Some("read_csv_auto")
    } else if lower.ends_with(".json") {
        Some("read_json_auto")
    } else {
        None
    }
}

/// The file's stem, sanitized into a safe view name -- falls back to
/// "data" for a stem that sanitizes away to nothing (an all-symbol
/// filename, or none at all).
fn derive_view_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_stem()
        .and_then(std::ffi::OsStr::to_str)
        .map(sanitize_ident)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "data".to_string())
}

fn sanitize_ident(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    if out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

fn escape_duckdb_literal(value: &str) -> String {
    value.replace('\'', "''")
}

struct DuckdbConnection {
    session: Arc<DuckdbSession>,
}

struct DuckdbSession {
    interrupt: Arc<duckdb::InterruptHandle>,
    conn: Mutex<DuckConnection>,
    turn: Arc<tokio::sync::Mutex<()>>,
    _selected_file: Option<SelectedFlatFile>,
}

struct SelectedFlatFile {
    _file: File,
    _private_dir: TempDir,
}

impl DuckdbConnection {
    async fn run<T: Send + 'static>(
        &self,
        control: Option<&OperationControl>,
        work: impl FnOnce(&DuckdbSession) -> Result<T, DriverError> + Send + 'static,
    ) -> Result<T, DriverError> {
        let session = Arc::clone(&self.session);
        let turn = Arc::clone(&session.turn).lock_owned();
        let Some(control) = control else {
            let turn = turn.await;
            return blocking(move || {
                let _turn = turn;
                work(&session)
            })
            .await;
        };
        let turn = tokio::select! {
            biased;
            _ = control.cancellation_token().cancelled() => return Err(DriverError::Cancelled),
            _ = wait_for_turn_deadline(control.deadline()) => return Err(DriverError::TimedOut),
            turn = turn => Arc::new(turn),
        };
        let worker_turn = Arc::clone(&turn);
        let worker_control = control.clone();
        let handle = Arc::clone(&session.interrupt);
        let result = run_server_cancellable(
            blocking(move || {
                let _turn = worker_turn;
                check_pre_dispatch(&worker_control)?;
                work(&session)
            }),
            async move {
                handle.interrupt();
                Ok(())
            },
            confirms_interrupt,
            control,
        )
        .await;
        drop(turn);
        result
    }

    async fn query_with_control(
        &self,
        sql: &str,
        params: &[Value],
        control: Option<&OperationControl>,
    ) -> Result<QueryResult, DriverError> {
        let sql = sql.to_owned();
        let params = params.to_vec();
        self.run(control, move |conn| run_query(conn, &sql, &params, MAX_QUERY_ROWS))
            .await
    }

    async fn execute_with_control(
        &self,
        sql: &str,
        params: &[Value],
        control: Option<&OperationControl>,
    ) -> Result<ExecResult, DriverError> {
        let sql = sql.to_owned();
        let params = params.to_vec();
        self.run(control, move |conn| {
            let guard = conn
                .conn
                .lock()
                .map_err(|_| DriverError::Internal("duckdb lock poisoned".into()))?;
            let bind = values_to_duck_params(&params)?;
            let rows_affected = guard
                .execute(&sql, params_from_iter(bind.iter()))
                .map_err(map_duck_error)? as u64;
            Ok(ExecResult { rows_affected })
        })
        .await
    }

    async fn transaction_with_control(
        &self,
        statements: &[(String, Vec<Value>)],
        expect_one: &[usize],
        control: Option<&OperationControl>,
    ) -> Result<Vec<u64>, DriverError> {
        let statements = statements.to_vec();
        let expect_one = expect_one.to_vec();
        self.run(control, move |conn| {
            let guard = conn
                .conn
                .lock()
                .map_err(|_| DriverError::Internal("duckdb lock poisoned".into()))?;
            guard.execute_batch("BEGIN").map_err(map_duck_error)?;
            let mut affected = Vec::with_capacity(statements.len());
            for (idx, (sql, params)) in statements.iter().enumerate() {
                let result = if params.is_empty() {
                    guard.execute(sql, [])
                } else {
                    let bind = match values_to_duck_params(params) {
                        Ok(bind) => bind,
                        Err(error) => return Err(rolled_back(&guard, idx, error)),
                    };
                    guard.execute(sql, params_from_iter(bind.iter()))
                };
                match result {
                    Ok(n) if expect_one.contains(&idx) && n != 1 => {
                        return Err(rolled_back(&guard, idx, DriverError::ConcurrentModification));
                    }
                    Ok(n) => affected.push(n as u64),
                    Err(e) => return Err(rolled_back(&guard, idx, map_duck_error(e))),
                }
            }
            guard.execute_batch("COMMIT").map_err(map_duck_error)?;
            Ok(affected)
        })
        .await
    }

    async fn list_catalog_objects(&self, table_type: &'static str) -> Result<Vec<TableInfo>, DriverError> {
        self.run(None, move |conn| {
            let guard = conn
                .conn
                .lock()
                .map_err(|_| DriverError::Internal("duckdb lock poisoned".into()))?;
            let mut stmt = guard
                .prepare(
                    "SELECT table_schema, table_name FROM information_schema.tables \
                     WHERE table_schema NOT IN ('information_schema', 'pg_catalog') \
                     AND table_type = ? \
                     ORDER BY table_schema, table_name",
                )
                .map_err(map_duck_error)?;
            let rows = stmt
                .query_map(params_from_iter([table_type]), |row| {
                    Ok(TableInfo {
                        schema: row.get::<_, Option<String>>(0)?,
                        name: row.get::<_, String>(1)?,
                    })
                })
                .map_err(map_duck_error)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(map_duck_error)?);
            }
            Ok(out)
        })
        .await
    }

    async fn list_catalog_objects_bounded(
        &self,
        table_type: &'static str,
        excluded_schemas: &[String],
        included_schema: Option<&str>,
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        let excluded_schemas = excluded_schemas.to_vec();
        let included_schema = included_schema.map(str::to_string);
        self.run(Some(control), move |conn| {
            let mut sql = "SELECT table_schema, table_name FROM information_schema.tables \
                           WHERE table_schema NOT IN ('information_schema', 'pg_catalog') \
                           AND table_type = ?"
                .to_string();
            if !excluded_schemas.is_empty() {
                let placeholders = std::iter::repeat_n("?", excluded_schemas.len())
                    .collect::<Vec<_>>()
                    .join(", ");
                sql.push_str(&format!(" AND table_schema NOT IN ({placeholders})"));
            }
            if included_schema.is_some() {
                sql.push_str(" AND table_schema = ?");
            }
            sql.push_str(" ORDER BY table_schema, table_name LIMIT ?");
            let mut params = Vec::with_capacity(excluded_schemas.len() + 3);
            params.push(Value::Text(table_type.to_string()));
            params.extend(excluded_schemas.into_iter().map(Value::Text));
            if let Some(schema) = included_schema {
                params.push(Value::Text(schema));
            }
            params.push(Value::Int((bookie_core::CATALOG_OBJECT_LIMIT + 1) as i64));
            let bind = values_to_duck_params(&params)?;
            let guard = conn
                .conn
                .lock()
                .map_err(|_| DriverError::Internal("duckdb lock poisoned".into()))?;
            let mut stmt = guard.prepare(&sql).map_err(map_duck_error)?;
            let rows = stmt
                .query_map(params_from_iter(bind.iter()), |row| {
                    Ok(TableInfo {
                        schema: row.get::<_, Option<String>>(0)?,
                        name: row.get::<_, String>(1)?,
                    })
                })
                .map_err(map_duck_error)?;
            let mut items = Vec::new();
            for row in rows {
                items.push(row.map_err(map_duck_error)?);
            }
            Ok(bookie_core::CatalogListing::from_lookahead(
                items,
                bookie_core::CATALOG_OBJECT_LIMIT,
            ))
        })
        .await
    }
}

#[async_trait]
impl Connection for DuckdbConnection {
    async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError> {
        self.list_catalog_objects("BASE TABLE").await
    }

    async fn list_tables_bounded_controlled(
        &self,
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        self.list_catalog_objects_bounded("BASE TABLE", &[], None, control)
            .await
    }

    async fn list_tables_for_schema_bounded_controlled(
        &self,
        schema: &str,
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        self.list_catalog_objects_bounded("BASE TABLE", &[], Some(schema), control)
            .await
    }

    async fn list_tables_excluding_bounded_controlled(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        self.list_catalog_objects_bounded("BASE TABLE", schemas, None, control)
            .await
    }

    async fn list_views(&self) -> Result<Vec<TableInfo>, DriverError> {
        self.list_catalog_objects("VIEW").await
    }

    async fn list_views_excluding_bounded_controlled(
        &self,
        schemas: &[String],
        control: &OperationControl,
    ) -> Result<bookie_core::CatalogListing<TableInfo>, DriverError> {
        self.list_catalog_objects_bounded("VIEW", schemas, None, control).await
    }

    async fn view_definition(&self, schema: Option<&str>, name: &str) -> Result<Option<String>, DriverError> {
        let result = self
            .query_with_control(VIEW_DEFINITION_SQL, &view_params(schema, name), None)
            .await?;
        Ok(first_text(&result).map(|text| bookie_core::cap_definition_marked(&text)))
    }

    async fn view_definition_controlled(
        &self,
        schema: Option<&str>,
        name: &str,
        control: &OperationControl,
    ) -> Result<Option<String>, DriverError> {
        let result = self
            .query_with_control(VIEW_DEFINITION_SQL, &view_params(schema, name), Some(control))
            .await?;
        Ok(first_text(&result).map(|text| bookie_core::cap_definition_marked(&text)))
    }

    async fn fetch_columns(&self, schema: Option<&str>, table: &str) -> Result<Vec<ColumnInfo>, DriverError> {
        let schema = schema.map(str::to_string);
        let table = table.to_string();
        self.run(None, move |conn| {
            let guard = conn
                .conn
                .lock()
                .map_err(|_| DriverError::Internal("duckdb lock poisoned".into()))?;
            let (sql, binds) = match schema {
                Some(schema) => (
                    "SELECT c.column_name, c.data_type, c.is_nullable, c.column_default, \
                            EXISTS (SELECT 1 FROM duckdb_constraints() con \
                                    WHERE con.database_name = c.table_catalog \
                                      AND con.schema_name = c.table_schema \
                                      AND con.table_name = c.table_name \
                                      AND con.constraint_type = 'PRIMARY KEY' \
                                      AND list_contains(con.constraint_column_names, c.column_name)), \
                            (SELECT dc.comment FROM duckdb_columns() dc \
                             WHERE dc.database_name = c.table_catalog AND dc.schema_name = c.table_schema \
                               AND dc.table_name = c.table_name AND dc.column_name = c.column_name) \
                     FROM information_schema.columns c \
                     WHERE c.table_schema = ? AND c.table_name = ? \
                       AND c.table_catalog = (SELECT t.table_catalog FROM information_schema.tables t \
                                              WHERE t.table_schema = c.table_schema AND t.table_name = c.table_name \
                                                AND t.table_catalog IN ('temp', current_database()) \
                                              ORDER BY t.table_catalog = 'temp' DESC LIMIT 1) \
                     ORDER BY c.ordinal_position",
                    vec![schema, table],
                ),
                None => (
                    "SELECT c.column_name, c.data_type, c.is_nullable, c.column_default, \
                            EXISTS (SELECT 1 FROM duckdb_constraints() con \
                                    WHERE con.database_name = c.table_catalog \
                                      AND con.schema_name = c.table_schema \
                                      AND con.table_name = c.table_name \
                                      AND con.constraint_type = 'PRIMARY KEY' \
                                      AND list_contains(con.constraint_column_names, c.column_name)), \
                            (SELECT dc.comment FROM duckdb_columns() dc \
                             WHERE dc.database_name = c.table_catalog AND dc.schema_name = c.table_schema \
                               AND dc.table_name = c.table_name AND dc.column_name = c.column_name) \
                     FROM information_schema.columns c \
                     WHERE c.table_name = ? \
                       AND c.table_catalog = (SELECT t.table_catalog FROM information_schema.tables t \
                                              WHERE t.table_name = c.table_name \
                                                AND t.table_catalog IN ('temp', current_database()) \
                                              ORDER BY t.table_catalog = 'temp' DESC LIMIT 1) \
                     ORDER BY c.ordinal_position",
                    vec![table],
                ),
            };
            let mut stmt = guard.prepare(sql).map_err(map_duck_error)?;
            let rows = stmt
                .query_map(params_from_iter(binds.iter()), |row| {
                    let nullable: String = row.get(2)?;
                    Ok(ColumnInfo {
                        name: row.get(0)?,
                        data_type: row.get(1)?,
                        nullable: nullable.eq_ignore_ascii_case("YES"),
                        primary_key: row.get(4)?,
                        is_auto_increment: false,
                        default_value: row.get(3)?,
                        is_generated: false,
                        comment: row.get::<_, Option<String>>(5)?.filter(|comment| !comment.is_empty()),
                        collation: None,
                        ddl_data_type: None,
                        enum_type: None,
                        domain_type: None,
                    })
                })
                .map_err(map_duck_error)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r.map_err(map_duck_error)?);
            }
            Ok(out)
        })
        .await
    }

    async fn fetch_rows(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
    ) -> Result<QueryResult, DriverError> {
        self.query(&rows_page_sql("duckdb", schema, table, offset, limit)).await
    }

    async fn fetch_rows_controlled(
        &self,
        schema: Option<&str>,
        table: &str,
        offset: u64,
        limit: u64,
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        self.query_controlled(&rows_page_sql("duckdb", schema, table, offset, limit), control)
            .await
    }

    fn supports_server_cancellation(&self) -> bool {
        true
    }

    async fn query_controlled(&self, sql: &str, control: &OperationControl) -> Result<QueryResult, DriverError> {
        self.query_with_control(sql, &[], Some(control)).await
    }

    async fn query_params_controlled(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        self.query_with_control(sql, params, Some(control)).await
    }

    async fn execute_controlled(&self, sql: &str, control: &OperationControl) -> Result<ExecResult, DriverError> {
        self.execute_with_control(sql, &[], Some(control)).await
    }

    async fn execute_params_controlled(
        &self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<ExecResult, DriverError> {
        self.execute_with_control(sql, params, Some(control)).await
    }

    async fn query(&self, sql: &str) -> Result<QueryResult, DriverError> {
        self.query_with_control(sql, &[], None).await
    }

    async fn query_params(&self, sql: &str, params: &[Value]) -> Result<QueryResult, DriverError> {
        self.query_with_control(sql, params, None).await
    }

    async fn execute(&self, sql: &str) -> Result<ExecResult, DriverError> {
        self.execute_with_control(sql, &[], None).await
    }

    async fn execute_params(&self, sql: &str, params: &[Value]) -> Result<ExecResult, DriverError> {
        self.execute_with_control(sql, params, None).await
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
        self.transaction_with_control(statements, expect_one, Some(control))
            .await
    }

    async fn execute_in_transaction_checked(
        &self,
        statements: &[(String, Vec<Value>)],
        expect_one: &[usize],
    ) -> Result<Vec<u64>, DriverError> {
        self.transaction_with_control(statements, expect_one, None).await
    }

    async fn list_objects(
        &self,
        kind: bookie_core::CatalogObjectKind,
        schema: Option<&str>,
    ) -> Result<Vec<bookie_core::CatalogObject>, DriverError> {
        self.list_macros(kind, schema, None).await
    }

    async fn list_objects_controlled(
        &self,
        kind: bookie_core::CatalogObjectKind,
        schema: Option<&str>,
        control: &OperationControl,
    ) -> Result<Vec<bookie_core::CatalogObject>, DriverError> {
        self.list_macros(kind, schema, Some(control)).await
    }

    async fn routine_definition(
        &self,
        routine: &bookie_core::RoutineRef,
    ) -> Result<bookie_core::RoutineLookup, DriverError> {
        self.macro_definition(routine, None).await
    }

    async fn routine_definition_controlled(
        &self,
        routine: &bookie_core::RoutineRef,
        control: &OperationControl,
    ) -> Result<bookie_core::RoutineLookup, DriverError> {
        self.macro_definition(routine, Some(control)).await
    }

    async fn ping(&self) -> Result<(), DriverError> {
        self.execute("SELECT 1").await.map(|_| ())
    }

    async fn server_version(&self) -> Result<Option<String>, DriverError> {
        let result = self.query("SELECT version()").await?;
        let version = result.rows.first().and_then(|r| r.first()).and_then(|v| match v {
            Value::Text(s) => Some(s.clone()),
            _ => None,
        });
        Ok(version.map(|v| format!("DuckDB {v}")))
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

const VIEW_DEFINITION_SQL: &str = "SELECT sql FROM duckdb_views() \
    WHERE NOT internal AND view_name = ? AND schema_name = COALESCE(?, current_schema()) \
    AND database_name IN ('temp', current_database()) \
    ORDER BY database_name = 'temp' DESC, database_name = current_database() DESC LIMIT 1";

fn view_params(schema: Option<&str>, name: &str) -> [Value; 2] {
    [
        Value::Text(name.to_owned()),
        schema.map_or(Value::Null, |schema| Value::Text(schema.to_owned())),
    ]
}

fn first_text(result: &QueryResult) -> Option<String> {
    match result.rows.first().and_then(|row| row.first()) {
        Some(Value::Text(text)) => Some(text.clone()),
        _ => None,
    }
}

async fn wait_for_turn_deadline(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

fn confirms_interrupt(error: &DriverError) -> bool {
    match error {
        DriverError::Cancelled | DriverError::TimedOut => true,
        DriverError::Transaction { source, .. } => confirms_interrupt(source),
        DriverError::Query { message, .. } => message.to_lowercase().contains("interrupt"),
        _ => false,
    }
}

fn rolled_back(connection: &DuckConnection, statement_index: usize, source: DriverError) -> DriverError {
    match connection.execute_batch("ROLLBACK") {
        Ok(()) => DriverError::Transaction {
            statement_index,
            source: Box::new(source),
        },
        Err(error) => DriverError::TransactionRollbackFailed {
            statement_index,
            source: Box::new(source),
            rollback_error: Box::new(map_duck_error(error)),
        },
    }
}

fn run_query(conn: &DuckdbSession, sql: &str, params: &[Value], limit: usize) -> Result<QueryResult, DriverError> {
    let guard = conn
        .conn
        .lock()
        .map_err(|_| DriverError::Internal("duckdb lock poisoned".into()))?;
    let mut stmt = guard.prepare(sql).map_err(map_duck_error)?;
    let bind = values_to_duck_params(params)?;
    let mut rows = if params.is_empty() {
        stmt.query([])
    } else {
        stmt.query(params_from_iter(bind.iter()))
    }
    .map_err(map_duck_error)?;

    // DuckDB requires the statement to be stepped before column metadata
    // is available. Collect all values first (capped), then read names.
    let mut raw_rows = QueryRows::with_capacity(limit.min(1024), 0);
    let mut decoded = Vec::new();
    let mut budget = QueryResultBudget::default();
    let mut truncated = false;
    let mut column_count = 0usize;
    let mut zoned_columns = Vec::new();
    let mut uuid_columns = Vec::new();
    let mut bit_columns = Vec::new();
    let mut json_columns = Vec::new();
    while let Some(row) = rows.next().map_err(map_duck_error)? {
        if column_count == 0 {
            column_count = row.as_ref().column_count();
            uuid_columns = (0..column_count)
                .map(|i| row.as_ref().column_logical_type(i).id() == LogicalTypeId::Uuid)
                .collect();
            bit_columns = (0..column_count)
                .map(|i| row.as_ref().column_logical_type(i).id() == LogicalTypeId::Bit)
                .collect();
            json_columns = (0..column_count)
                .map(|i| row.as_ref().column_logical_type(i).get_alias().as_deref() == Some("JSON"))
                .collect();
            zoned_columns = (0..column_count)
                .map(|i| {
                    matches!(
                        row.as_ref().column_type(i),
                        duckdb::arrow::datatypes::DataType::Timestamp(_, Some(_))
                    )
                })
                .collect();
        }
        if raw_rows.len() >= limit {
            truncated = true;
            break;
        }
        let payload_bytes = (0..column_count).fold(0usize, |total, i| {
            total.saturating_add(cell_payload_bytes(&row.get_ref_unwrap(i), bit_columns[i]))
        });
        let admitted = budget.decode_and_admit_row_into::<std::convert::Infallible>(
            column_count,
            payload_bytes,
            &mut decoded,
            |values| {
                values.extend(
                    zoned_columns
                        .iter()
                        .zip(&uuid_columns)
                        .enumerate()
                        .map(|(i, (zoned, uuid))| {
                            match if json_columns[i] {
                                match row.get_ref_unwrap(i) {
                                    ValueRef::Text(bytes) => std::str::from_utf8(bytes)
                                        .map(|text| Value::JsonText(text.to_owned()))
                                        .unwrap_or_else(|_| Value::Undecodable("JSON".into())),
                                    ValueRef::Null => Value::Null,
                                    _ => Value::Undecodable("JSON".into()),
                                }
                            } else if bit_columns[i] {
                                duck_bit_ref_to_value(row.get_ref_unwrap(i))
                            } else {
                                duck_value_ref_to_value(row.get_ref_unwrap(i), *uuid)
                            } {
                                Value::DateTime(timestamp) if *zoned => Value::TimestampTz(timestamp.and_utc()),
                                Value::Text(timestamp)
                                    if *zoned && !matches!(timestamp.as_str(), "infinity" | "-infinity") =>
                                {
                                    Value::Text(format!("{timestamp}+00"))
                                }
                                value => value,
                            }
                        }),
                );
                Ok(())
            },
        );
        match admitted {
            Ok(true) => raw_rows.push_row(&mut decoded),
            Ok(false) => {
                truncated = true;
                break;
            }
            Err(never) => match never {},
        }
    }
    if column_count == 0
        && let Some(stmt_ref) = rows.as_ref()
    {
        column_count = stmt_ref.column_count();
    }
    let columns: Vec<ColumnInfo> = if let Some(stmt_ref) = rows.as_ref() {
        (0..column_count)
            .map(|i| ColumnInfo {
                name: stmt_ref
                    .column_name(i)
                    .map(|s| s.to_string())
                    .unwrap_or_else(|_| format!("col{i}")),
                data_type: type_name::of(&stmt_ref.column_logical_type(i)),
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
            .collect()
    } else {
        (0..column_count)
            .map(|i| ColumnInfo {
                name: format!("col{i}"),
                data_type: "UNKNOWN".into(),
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
            .collect()
    };

    Ok(QueryResult {
        columns,
        rows: raw_rows,
        truncated,
    })
}

fn cell_payload_bytes(value: &ValueRef<'_>, bit_column: bool) -> usize {
    match value {
        ValueRef::Blob(bytes) if bit_column => bytes
            .len()
            .saturating_sub(1)
            .saturating_mul(8)
            .saturating_sub(usize::from(bytes.first().copied().unwrap_or(0))),
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) | ValueRef::Geometry(bytes) => bytes.len(),
        _ => 0,
    }
}

fn duck_bit_ref_to_value(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Blob(bytes) => {
            let Some((&padding, data)) = bytes.split_first() else {
                return Value::Undecodable("BIT".into());
            };
            if padding > 7 || data.is_empty() || (padding > 0 && data[0] >> (8 - padding) != (1u8 << padding) - 1) {
                return Value::Undecodable("BIT".into());
            }
            let mut text = String::with_capacity(data.len().saturating_mul(8) - usize::from(padding));
            for bit in usize::from(padding)..data.len() * 8 {
                text.push(if data[bit / 8] & (0x80 >> (bit % 8)) == 0 {
                    '0'
                } else {
                    '1'
                });
            }
            Value::Text(text)
        }
        _ => Value::Undecodable("BIT".into()),
    }
}

fn duck_value_ref_to_value(v: ValueRef<'_>, uuid_column: bool) -> Value {
    if uuid_column {
        return duck_uuid_ref_to_value(v);
    }
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Boolean(b) => Value::Bool(b),
        ValueRef::TinyInt(i) => Value::Int(i as i64),
        ValueRef::SmallInt(i) => Value::Int(i as i64),
        ValueRef::Int(i) => Value::Int(i as i64),
        ValueRef::BigInt(i) => Value::Int(i),
        ValueRef::HugeInt(i) => Value::Text(i.to_string()),
        ValueRef::UHugeInt(i) => Value::Text(i.to_string()),
        ValueRef::UTinyInt(i) => Value::Int(i as i64),
        ValueRef::USmallInt(i) => Value::Int(i as i64),
        ValueRef::UInt(i) => Value::Int(i as i64),
        ValueRef::UBigInt(i) => {
            if i <= i64::MAX as u64 {
                Value::Int(i as i64)
            } else {
                Value::Text(i.to_string())
            }
        }
        ValueRef::Float(f) => Value::Float(bookie_core::single_precision_as_f64(f)),
        ValueRef::Double(f) => Value::Float(f),
        ValueRef::Decimal(d) => rust_decimal_or_text(d),
        ValueRef::Text(t) => match std::str::from_utf8(t) {
            Ok(text) => Value::Text(text.to_owned()),
            Err(_) => Value::Bytes(t.to_vec()),
        },
        ValueRef::Blob(b) | ValueRef::Geometry(b) => Value::Bytes(b.to_vec()),
        ValueRef::Date32(d) => temporal::date(d),
        ValueRef::Time64(unit, t) => temporal::time(unit, t),
        ValueRef::Timestamp(unit, t) => temporal::timestamp(unit, t),
        ValueRef::Interval { months, days, nanos } if nanos % 1_000 == 0 => {
            let micros = nanos / 1_000;
            let month_unit = if months.unsigned_abs() == 1 { "month" } else { "months" };
            let day_unit = if days.unsigned_abs() == 1 { "day" } else { "days" };
            let microsecond_unit = if micros.unsigned_abs() == 1 {
                "microsecond"
            } else {
                "microseconds"
            };
            Value::Text(format!(
                "{months} {month_unit} {days} {day_unit} {micros} {microsecond_unit}"
            ))
        }
        ValueRef::Interval { .. } => Value::Undecodable("INTERVAL with sub-microsecond precision".into()),
        ValueRef::Enum(..) => v
            .as_str()
            .map(|s| Value::Text(s.into()))
            .unwrap_or_else(|_| Value::Undecodable("ENUM".into())),
        ValueRef::List(..) => Value::Undecodable("LIST".into()),
        ValueRef::Struct(..) => Value::Undecodable("STRUCT".into()),
        ValueRef::Array(..) => Value::Undecodable("ARRAY".into()),
        ValueRef::Map(..) => Value::Undecodable("MAP".into()),
        ValueRef::Union(..) => Value::Undecodable("UNION".into()),
        other => Value::Undecodable(format!("{:?}", other.data_type())),
    }
}

fn duck_uuid_ref_to_value(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Text(bytes) => std::str::from_utf8(bytes)
            .ok()
            .and_then(|text| text.parse().ok())
            .map(Value::Uuid)
            .unwrap_or_else(|| Value::Undecodable("UUID".into())),
        _ => Value::Undecodable("UUID".into()),
    }
}

fn rust_decimal_or_text(decimal: duckdb::types::Decimal) -> Value {
    decimal
        .try_into()
        .map(Value::Decimal)
        .unwrap_or_else(|_| Value::Text(decimal.to_string()))
}

fn values_to_duck_params(params: &[Value]) -> Result<Vec<duckdb::types::Value>, DriverError> {
    params
        .iter()
        .map(|p| {
            Ok(match p {
                Value::Null => duckdb::types::Value::Null,
                Value::Bool(b) => duckdb::types::Value::Boolean(*b),
                Value::Int(i) => duckdb::types::Value::BigInt(*i),
                Value::Float(f) => duckdb::types::Value::Double(*f),
                Value::Text(s) => duckdb::types::Value::Text(s.clone()),
                Value::JsonText(s) => duckdb::types::Value::Text(s.clone()),
                Value::Bytes(b) => duckdb::types::Value::Blob(b.clone()),
                Value::TextBytes(_) => {
                    return Err(DriverError::Unsupported(
                        "invalid UTF-8 SQLite TEXT cannot be bound as a DuckDB parameter".into(),
                    ));
                }
                Value::Date(d) => temporal::date_param(*d),
                Value::Time(t) => temporal::time_param(*t),
                Value::DateTime(dt) => temporal::timestamp_param(*dt),
                Value::TimestampTz(ts) => duckdb::types::Value::Text(ts.to_rfc3339()),
                Value::Decimal(d) => duckdb::types::Value::Decimal((*d).into()),
                Value::Uuid(u) => duckdb::types::Value::Text(u.to_string()),
                Value::Json(j) => duckdb::types::Value::Text(j.to_string()),
                Value::Undecodable(_) => {
                    return Err(DriverError::Unsupported(
                        "undecodable cell cannot be bound as a parameter".into(),
                    ));
                }
            })
        })
        .collect()
}

fn quote_ident(name: &str) -> String {
    bookie_core::sql_dialect::quote_ident("duckdb", name)
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, DriverError> + Send + 'static,
) -> Result<T, DriverError> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| DriverError::Internal(format!("duckdb task join: {e}")))?
}

fn map_duck_error(err: duckdb::Error) -> DriverError {
    DriverError::Query {
        message: err.to_string(),
        sqlstate: None,
        position: None,
        hint: None,
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;

const MACROS_SQL: &str = "SELECT DISTINCT schema_name, function_name, function_type FROM duckdb_functions() \
    WHERE NOT internal AND function_type IN ('macro', 'table_macro') \
    AND schema_name = COALESCE(?, current_schema()) AND database_name IN ('temp', current_database()) \
    ORDER BY 2, 3 LIMIT ?";

const MACRO_DEFINITION_SQL: &str = "SELECT function_type, array_to_string(parameters, ', '), macro_definition \
    FROM duckdb_functions() WHERE NOT internal AND function_type IN ('macro', 'table_macro') \
    AND schema_name = ? AND function_name = ? AND database_name IN ('temp', current_database()) LIMIT 3";

impl DuckdbConnection {
    async fn list_macros(
        &self,
        kind: bookie_core::CatalogObjectKind,
        schema: Option<&str>,
        control: Option<&OperationControl>,
    ) -> Result<Vec<bookie_core::CatalogObject>, DriverError> {
        if kind != bookie_core::CatalogObjectKind::Routine {
            return Err(DriverError::Unsupported(format!("listing {} objects", kind.as_str())));
        }
        let limit = i64::try_from(bookie_core::CATALOG_OBJECT_LIMIT).unwrap_or(i64::MAX);
        let params = [
            schema.map_or(Value::Null, |schema| Value::Text(schema.to_owned())),
            Value::Int(limit),
        ];
        let result = self.query_with_control(MACROS_SQL, &params, control).await?;
        Ok(result
            .rows
            .iter()
            .filter_map(|row| match row {
                [Value::Text(schema), Value::Text(name), Value::Text(macro_kind)] => Some(bookie_core::CatalogObject {
                    kind,
                    schema: Some(schema.clone()),
                    name: name.clone(),
                    detail: Some(macro_kind.replace('_', " ")),
                }),
                _ => None,
            })
            .collect())
    }

    async fn macro_definition(
        &self,
        routine: &bookie_core::RoutineRef,
        control: Option<&OperationControl>,
    ) -> Result<bookie_core::RoutineLookup, DriverError> {
        let params = [Value::Text(routine.schema.clone()), Value::Text(routine.name.clone())];
        let result = self.query_with_control(MACRO_DEFINITION_SQL, &params, control).await?;
        let rows: Vec<&[Value]> = result.rows.iter().collect();
        let [row] = rows.as_slice() else {
            return Ok(if rows.is_empty() {
                bookie_core::RoutineLookup::NotFound
            } else {
                bookie_core::RoutineLookup::Ambiguous {
                    signatures: rows
                        .iter()
                        .map(|row| format!("{}({})", routine.name, text_at(row, 1)))
                        .collect(),
                }
            });
        };
        let table = text_at(row, 0) == "table_macro";
        let text = format!(
            "CREATE MACRO {}.{}({}) AS {}{}",
            bookie_core::sql_dialect::quote_ident("duckdb", &routine.schema),
            bookie_core::sql_dialect::quote_ident("duckdb", &routine.name),
            text_at(row, 1),
            if table { "TABLE " } else { "" },
            text_at(row, 2)
        );
        let total_bytes = text.len() as u64;
        let (definition, truncated) = bookie_core::cap_definition(&text, bookie_core::ROUTINE_DEFINITION_LIMIT_BYTES);
        Ok(bookie_core::RoutineLookup::Found(bookie_core::RoutineDefinition {
            schema: routine.schema.clone(),
            name: routine.name.clone(),
            kind: if table { "table macro" } else { "macro" }.into(),
            identity_arguments: String::new(),
            definition,
            total_bytes: Some(total_bytes),
            truncated,
        }))
    }
}

fn text_at(row: &[Value], index: usize) -> String {
    match row.get(index) {
        Some(Value::Text(text)) => text.clone(),
        _ => String::new(),
    }
}
