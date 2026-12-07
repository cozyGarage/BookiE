use async_trait::async_trait;
use bookie_core::{
    Connection, DatabaseSnapshotDispatch, DatabaseSnapshotIdentity, DatabaseSnapshotInfo, DatabaseSnapshotMetadata,
    DatabaseSnapshotObjectKind, DatabaseSnapshotPreflight, DatabaseSnapshotRestoreMode, DatabaseSnapshotSession,
    DriverError, MAX_MANAGED_SNAPSHOTS_PER_DATABASE, MAX_QUERY_ROWS, OperationControl, QueryResult, Value,
    check_pre_dispatch,
};
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{MssqlConnection, as_bool, as_i64, as_text, open_for, run_execute};

const LEGACY_METADATA_ENGINE_ID: &str = "mssql-native-snapshot-v1";
const METADATA_ENGINE_ID: &str = "mssql-native-snapshot-v2";
const SQL_SERVER_LINUX_INTRODUCED_MAJOR_VERSION: i64 = 14;
const DATA_PAGE_BYTES: u64 = 8192;
const SNAPSHOT_LOCK_TIMEOUT_MS: i32 = 10_000;

pub(crate) struct MssqlSnapshotSession {
    connection: MssqlConnection,
    source_database: String,
    source_session_id: Option<i64>,
    identity: DatabaseSnapshotIdentity,
    read_only: bool,
}

struct SourceState {
    is_online: bool,
    is_read_only: bool,
    is_system_database: bool,
    in_availability_group: bool,
    mirrored: bool,
    can_inspect_mirroring: bool,
    can_create: bool,
    can_restore: bool,
    can_delete: bool,
    can_inspect: bool,
    can_view_server_state: bool,
}

struct FileState {
    total_files: usize,
    data_files: usize,
    offline_files: usize,
    unsupported_file_types: usize,
    read_only_filegroups: usize,
    non_rows_filegroups: usize,
    full_text_catalogs: usize,
    compressed_files: usize,
    compression_state_unknown: bool,
    size_estimate_bytes: Option<u64>,
    data_files_for_snapshot: Vec<SnapshotDataFile>,
}

struct SnapshotDataFile {
    logical_name: String,
    physical_name: String,
}

impl MssqlSnapshotSession {
    pub(crate) async fn open(
        mut options: bookie_core::ConnectOptions,
        source_database: String,
        read_only: bool,
        source_session_id: Option<i64>,
        control: &OperationControl,
    ) -> Result<Self, DriverError> {
        check_pre_dispatch(control)?;
        options.database = "master".into();
        let client = open_for(&options).await?;
        let connection = MssqlConnection::new(client, options.clone());
        let mut session = Self {
            connection,
            source_database: source_database.clone(),
            source_session_id,
            identity: DatabaseSnapshotIdentity {
                driver_id: "mssql".into(),
                server_identity: String::new(),
                database_name: source_database,
            },
            read_only,
        };
        let server_name = session
            .query(
                "SELECT COALESCE(CONVERT(nvarchar(128), SERVERPROPERTY('ServerName')), @@SERVERNAME)",
                Vec::new(),
                control,
            )
            .await?
            .rows
            .first()
            .and_then(|row| as_text(row.first()))
            .ok_or_else(|| DriverError::Internal("SQL Server did not return its server identity".into()))?;
        session.identity.server_identity = format!("{}:{}|{server_name}", options.host, options.port);
        Ok(session)
    }

    fn object_prefix(&self) -> String {
        let mut digest = Sha256::new();
        digest.update(b"bookie-managed-mssql-snapshots-v1\0");
        digest.update(self.identity.server_identity.as_bytes());
        digest.update([0]);
        digest.update(self.source_database.as_bytes());
        let digest = digest.finalize();
        let hash = digest[..8].iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        let slug = self
            .source_database
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(20)
            .map(|character| character.to_ascii_lowercase())
            .collect::<String>();
        let slug = if slug.is_empty() { "database" } else { &slug };
        format!("bookie_s_{hash}_{slug}_")
    }

    async fn query(
        &self,
        sql: &'static str,
        params: Vec<Value>,
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        let connection = &self.connection;
        connection
            .run_abandonable(
                async move {
                    let mut client = connection.client().await?;
                    connection.query_result(&mut client, sql, &params, MAX_QUERY_ROWS).await
                },
                control,
            )
            .await
    }

    async fn query_dynamic(
        &self,
        sql: String,
        params: Vec<Value>,
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        let connection = &self.connection;
        connection
            .run_abandonable(
                async move {
                    let mut client = connection.client().await?;
                    connection
                        .query_result(&mut client, &sql, &params, MAX_QUERY_ROWS)
                        .await
                },
                control,
            )
            .await
    }

    async fn execute_dispatched(
        &self,
        sql: String,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        let connection = &self.connection;
        connection
            .run_abandonable(
                async move {
                    let mut client = connection.client().await?;
                    dispatch.mark_dispatched().await?;
                    run_execute(&mut client, &sql, &[]).await?;
                    Ok(())
                },
                control,
            )
            .await
    }

    async fn execute_dispatched_then(
        &self,
        sql: String,
        follow_up: Option<String>,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        let connection = &self.connection;
        connection
            .run_abandonable(
                async move {
                    let mut client = connection.client().await?;
                    dispatch.mark_dispatched().await?;
                    run_execute(&mut client, &sql, &[]).await?;
                    if let Some(follow_up) = follow_up {
                        run_execute(&mut client, &follow_up, &[]).await?;
                    }
                    Ok(())
                },
                control,
            )
            .await
    }

    async fn server_principal_name_for_sid(
        &self,
        sid_hex: &str,
        control: &OperationControl,
    ) -> Result<String, DriverError> {
        let result = self
            .query(
                "SELECT name FROM sys.server_principals WHERE sid = CONVERT(varbinary(85), @P1, 1)",
                vec![Value::Text(sid_hex.into())],
                control,
            )
            .await?;
        result.rows.first().and_then(|row| as_text(row.first())).ok_or_else(|| {
            DriverError::PolicyDenied(
                "the server principal that owned this snapshot no longer exists; restore was not dispatched".into(),
            )
        })
    }

    async fn server_platform(
        &self,
        product_major_version: Option<i64>,
        control: &OperationControl,
    ) -> Result<Option<String>, DriverError> {
        if product_major_version.is_some_and(|version| version < SQL_SERVER_LINUX_INTRODUCED_MAJOR_VERSION) {
            return Ok(Some("Windows".into()));
        }
        if product_major_version.is_none() {
            return Ok(None);
        }
        let result = self
            .query(
                "SELECT CONVERT(nvarchar(128), host_platform) FROM sys.dm_os_host_info",
                Vec::new(),
                control,
            )
            .await?;
        Ok(result.rows.first().and_then(|row| as_text(row.first())))
    }

    async fn execute(&self, sql: String, control: &OperationControl) -> Result<(), DriverError> {
        let connection = &self.connection;
        connection
            .run_abandonable(
                async move {
                    let mut client = connection.client().await?;
                    run_execute(&mut client, &sql, &[]).await?;
                    Ok(())
                },
                control,
            )
            .await
    }

    async fn source_state(&self, control: &OperationControl) -> Result<Option<SourceState>, DriverError> {
        let result = self
            .query(
                "SELECT d.state_desc, CONVERT(bit, d.is_read_only), \
                 CONVERT(bit, CASE WHEN d.name IN (N'master', N'model', N'tempdb') THEN 1 ELSE 0 END), \
                 CONVERT(bit, CASE WHEN d.group_database_id IS NULL THEN 0 ELSE 1 END), \
                 CONVERT(bit, CASE WHEN IS_SRVROLEMEMBER(N'sysadmin') = 1 THEN 1 ELSE 0 END), \
                 CONVERT(bit, CASE WHEN IS_SRVROLEMEMBER(N'sysadmin') = 1 OR IS_SRVROLEMEMBER(N'dbcreator') = 1 \
                   OR HAS_PERMS_BY_NAME(NULL, N'SERVER', N'CREATE ANY DATABASE') = 1 \
                   OR HAS_PERMS_BY_NAME(NULL, N'SERVER', N'ALTER ANY DATABASE') = 1 \
                   OR HAS_PERMS_BY_NAME(N'master', N'DATABASE', N'CREATE DATABASE') = 1 THEN 1 ELSE 0 END), \
                 CONVERT(bit, CASE WHEN IS_SRVROLEMEMBER(N'sysadmin') = 1 OR IS_SRVROLEMEMBER(N'dbcreator') = 1 \
                   OR d.owner_sid = SUSER_SID() \
                   OR HAS_PERMS_BY_NAME(d.name, N'DATABASE', N'RESTORE') = 1 THEN 1 ELSE 0 END), \
                 CONVERT(bit, CASE WHEN IS_SRVROLEMEMBER(N'sysadmin') = 1 OR IS_SRVROLEMEMBER(N'dbcreator') = 1 \
                   OR d.owner_sid = SUSER_SID() \
                   OR HAS_PERMS_BY_NAME(NULL, N'SERVER', N'ALTER ANY DATABASE') = 1 THEN 1 ELSE 0 END), \
                 CONVERT(bit, CASE WHEN IS_SRVROLEMEMBER(N'sysadmin') = 1 \
                   OR IS_SRVROLEMEMBER(N'dbcreator') = 1 \
                   OR HAS_PERMS_BY_NAME(NULL, N'SERVER', N'CREATE ANY DATABASE') = 1 \
                   OR HAS_PERMS_BY_NAME(NULL, N'SERVER', N'ALTER ANY DATABASE') = 1 \
                   OR HAS_PERMS_BY_NAME(NULL, N'SERVER', N'VIEW ANY DEFINITION') = 1 THEN 1 ELSE 0 END), \
                 CONVERT(bit, CASE WHEN IS_SRVROLEMEMBER(N'sysadmin') = 1 \
                   OR (TRY_CONVERT(int, SERVERPROPERTY('ProductMajorVersion')) >= 16 \
                     AND HAS_PERMS_BY_NAME(NULL, N'SERVER', N'VIEW SERVER PERFORMANCE STATE') = 1) \
                   OR (TRY_CONVERT(int, SERVERPROPERTY('ProductMajorVersion')) < 16 \
                     AND HAS_PERMS_BY_NAME(NULL, N'SERVER', N'VIEW SERVER STATE') = 1) THEN 1 ELSE 0 END) \
                 FROM sys.databases d WHERE d.name = @P1",
                vec![Value::Text(self.source_database.clone())],
                control,
            )
            .await?;
        let Some(row) = result.rows.first() else {
            return Ok(None);
        };
        let can_inspect_mirroring = required_bool(row.get(4), "database mirroring visibility")?;
        let mirrored = if can_inspect_mirroring {
            let result = self
                .query(
                    "SELECT CONVERT(nvarchar(36), mirroring_guid) FROM sys.database_mirroring WHERE database_id = DB_ID(@P1)",
                    vec![Value::Text(self.source_database.clone())],
                    control,
                )
                .await?;
            let Some(mirroring_row) = result.rows.first() else {
                return Err(DriverError::Internal(
                    "SQL Server did not return the mirroring state".into(),
                ));
            };
            as_text(mirroring_row.first()).is_some()
        } else {
            false
        };
        Ok(Some(SourceState {
            is_online: as_text(row.first()).as_deref() == Some("ONLINE"),
            is_read_only: required_bool(row.get(1), "database read-only state")?,
            is_system_database: required_bool(row.get(2), "system database state")?,
            in_availability_group: required_bool(row.get(3), "availability group state")?,
            mirrored,
            can_inspect_mirroring,
            can_create: required_bool(row.get(5), "CREATE DATABASE permission")?,
            can_restore: required_bool(row.get(6), "RESTORE DATABASE permission")?,
            can_delete: required_bool(row.get(7), "DROP DATABASE permission")?,
            can_inspect: required_bool(row.get(8), "database file metadata visibility")?,
            can_view_server_state: required_bool(row.get(9), "server state visibility")?,
        }))
    }

    async fn file_state(&self, control: &OperationControl) -> Result<FileState, DriverError> {
        let sql = format!(
            "SELECT f.name, f.physical_name, f.type, f.state, \
             CONVERT(bit, COALESCE(fg.is_read_only, 0)), \
             CONVERT(bit, CASE WHEN fg.type_desc IS NOT NULL AND fg.type_desc <> N'ROWS_FILEGROUP' THEN 1 ELSE 0 END), \
             CONVERT(bigint, f.size) \
             FROM sys.master_files f \
             LEFT JOIN {}.sys.filegroups fg ON fg.data_space_id = f.data_space_id \
             WHERE f.database_id = DB_ID(@P1) ORDER BY f.file_id",
            quote_identifier(&self.source_database)
        );
        let result = self
            .query_dynamic(sql, vec![Value::Text(self.source_database.clone())], control)
            .await?;
        let mut state = FileState {
            total_files: result.rows.len(),
            data_files: 0,
            offline_files: 0,
            unsupported_file_types: 0,
            read_only_filegroups: 0,
            non_rows_filegroups: 0,
            full_text_catalogs: 0,
            compressed_files: 0,
            compression_state_unknown: false,
            size_estimate_bytes: Some(0),
            data_files_for_snapshot: Vec::new(),
        };
        for row in &result.rows {
            let file_type = required_i64(row.get(2), "database file type")?;
            let file_state = required_i64(row.get(3), "database file state")?;
            if file_state != 0 {
                state.offline_files += 1;
            }
            if file_type == 0 {
                state.data_files += 1;
                if let Some(size) = as_i64(row.get(6)).and_then(|size| u64::try_from(size).ok()) {
                    state.size_estimate_bytes = state
                        .size_estimate_bytes
                        .and_then(|total| total.checked_add(size.saturating_mul(DATA_PAGE_BYTES)));
                } else {
                    state.size_estimate_bytes = None;
                }
                if file_state == 0 {
                    state.data_files_for_snapshot.push(SnapshotDataFile {
                        logical_name: required_text(row.first(), "logical data file name")?,
                        physical_name: required_text(row.get(1), "physical data file name")?,
                    });
                }
            } else if file_type != 1 {
                state.unsupported_file_types += 1;
            }
            if as_bool(row.get(4)) == Some(true) {
                state.read_only_filegroups += 1;
            }
            if as_bool(row.get(5)) == Some(true) {
                state.non_rows_filegroups += 1;
            }
        }
        let full_text_sql = format!(
            "SELECT CONVERT(bigint, COUNT_BIG(*)) FROM {}.sys.fulltext_catalogs",
            quote_identifier(&self.source_database)
        );
        let catalogs = self.query_dynamic(full_text_sql, Vec::new(), control).await?;
        state.full_text_catalogs = catalogs
            .rows
            .first()
            .and_then(|row| as_i64(row.first()))
            .and_then(|count| usize::try_from(count).ok())
            .ok_or_else(|| DriverError::Internal("SQL Server did not return the full-text catalog count".into()))?;
        match self.compressed_volume_file_count(state.total_files, control).await? {
            Some(count) => state.compressed_files = count,
            None => state.compression_state_unknown = true,
        }
        Ok(state)
    }

    async fn compressed_volume_file_count(
        &self,
        expected_file_count: usize,
        control: &OperationControl,
    ) -> Result<Option<usize>, DriverError> {
        let server = self
            .query(
                "SELECT TRY_CONVERT(int, SERVERPROPERTY('ProductMajorVersion')), \
                 CONVERT(bit, CASE WHEN IS_SRVROLEMEMBER(N'sysadmin') = 1 \
                   OR (TRY_CONVERT(int, SERVERPROPERTY('ProductMajorVersion')) >= 16 \
                     AND HAS_PERMS_BY_NAME(NULL, N'SERVER', N'VIEW SERVER PERFORMANCE STATE') = 1) \
                   OR (TRY_CONVERT(int, SERVERPROPERTY('ProductMajorVersion')) < 16 \
                     AND HAS_PERMS_BY_NAME(NULL, N'SERVER', N'VIEW SERVER STATE') = 1) THEN 1 ELSE 0 END)",
                Vec::new(),
                control,
            )
            .await?;
        let Some(row) = server.rows.first() else {
            return Ok(None);
        };
        let version = as_i64(row.first());
        let can_view_volume_state = as_bool(row.get(1)) == Some(true);
        let platform = self.server_platform(version, control).await?;
        if platform
            .as_deref()
            .is_some_and(|platform| platform.eq_ignore_ascii_case("Linux"))
        {
            return Ok(Some(0));
        }
        if !platform
            .as_deref()
            .is_some_and(|platform| platform.eq_ignore_ascii_case("Windows"))
            || !version.is_some_and(|version| version >= 15)
            || !can_view_volume_state
        {
            return Ok(None);
        }
        let volumes = self
            .query(
                "SELECT CONVERT(bigint, COUNT_BIG(*)), \
                 COALESCE(SUM(CASE WHEN v.is_compressed = 1 THEN CONVERT(bigint, 1) ELSE CONVERT(bigint, 0) END), 0), \
                 COALESCE(SUM(CASE WHEN v.is_compressed IS NULL THEN CONVERT(bigint, 1) ELSE CONVERT(bigint, 0) END), 0) \
                 FROM sys.master_files f \
                 CROSS APPLY sys.dm_os_volume_stats(f.database_id, f.file_id) v \
                 WHERE f.database_id = DB_ID(@P1)",
                vec![Value::Text(self.source_database.clone())],
                control,
            )
            .await?;
        let Some(row) = volumes.rows.first() else {
            return Ok(None);
        };
        let Some(checked_files) = as_i64(row.first()).and_then(|count| usize::try_from(count).ok()) else {
            return Ok(None);
        };
        let Some(compressed_files) = as_i64(row.get(1)).and_then(|count| usize::try_from(count).ok()) else {
            return Ok(None);
        };
        let Some(unknown_files) = as_i64(row.get(2)).and_then(|count| usize::try_from(count).ok()) else {
            return Ok(None);
        };
        if checked_files != expected_file_count || unknown_files > 0 {
            return Ok(None);
        }
        Ok(Some(compressed_files))
    }

    async fn snapshot_inventory(&self, control: &OperationControl) -> Result<Vec<DatabaseSnapshotInfo>, DriverError> {
        let result = self
            .query(
                "SELECT d.name, CONVERT(nvarchar(33), d.create_date, 126), \
                 CONVERT(bigint, SUM(CONVERT(bigint, f.size) * 8192)) \
                 FROM sys.databases d LEFT JOIN sys.master_files f ON f.database_id = d.database_id \
                 WHERE d.source_database_id = DB_ID(@P1) GROUP BY d.name, d.create_date ORDER BY d.name",
                vec![Value::Text(self.source_database.clone())],
                control,
            )
            .await?;
        result
            .rows
            .iter()
            .map(|row| {
                let name = required_text(row.first(), "snapshot name")?;
                Ok(DatabaseSnapshotInfo {
                    name,
                    kind: DatabaseSnapshotObjectKind::Snapshot,
                    created_at: as_text(row.get(1)),
                    estimated_size_bytes: as_i64(row.get(2)).and_then(|size| u64::try_from(size).ok()),
                })
            })
            .collect()
    }

    async fn source_session_count(&self, control: &OperationControl) -> Result<u32, DriverError> {
        let result = self
            .query(
                "SELECT CONVERT(bigint, COUNT_BIG(*)) FROM sys.sysprocesses \
                 WHERE dbid = DB_ID(@P1) AND spid > 50 AND spid <> @P2",
                vec![
                    Value::Text(self.source_database.clone()),
                    Value::Int(self.source_session_id.unwrap_or(0)),
                ],
                control,
            )
            .await?;
        result
            .rows
            .first()
            .and_then(|row| as_i64(row.first()))
            .and_then(|count| u32::try_from(count).ok())
            .ok_or_else(|| DriverError::Internal("SQL Server did not return the active session count".into()))
    }

    async fn acquire_snapshot_lock(&self, control: &OperationControl) -> Result<String, DriverError> {
        let database = self
            .query(
                "SELECT name FROM sys.databases WHERE database_id = DB_ID(@P1)",
                vec![Value::Text(self.source_database.clone())],
                control,
            )
            .await?
            .rows
            .first()
            .and_then(|row| as_text(row.first()))
            .ok_or_else(|| DriverError::PolicyDenied("the SQL Server source database is no longer available".into()))?;
        let resource = snapshot_lock_resource(&database);
        let result = self
            .query(
                "DECLARE @result int; EXEC @result = sys.sp_getapplock \
                 @Resource = @P1, @LockMode = N'Exclusive', @LockOwner = N'Session', \
                 @LockTimeout = @P2, @DbPrincipal = N'public'; SELECT @result",
                vec![
                    Value::Text(resource.clone()),
                    Value::Int(i64::from(SNAPSHOT_LOCK_TIMEOUT_MS)),
                ],
                control,
            )
            .await?;
        let code = result
            .rows
            .first()
            .and_then(|row| as_i64(row.first()))
            .ok_or_else(|| DriverError::Internal("SQL Server did not return the snapshot lock result".into()))?;
        if code < 0 {
            return Err(DriverError::PolicyDenied(
                "another SQL Server snapshot operation is still running for this database".into(),
            ));
        }
        Ok(resource)
    }

    async fn release_snapshot_lock(&self, resource: &str) {
        let cleanup = OperationControl::with_timeout(std::time::Duration::from_secs(5));
        let sql = "EXEC sys.sp_releaseapplock @Resource = @P1, @LockOwner = N'Session', @DbPrincipal = N'public'";
        let _release_result = self.query(sql, vec![Value::Text(resource.to_owned())], &cleanup).await;
    }

    fn validate_managed_name(&self, name: &str) -> Result<(), DriverError> {
        if name.starts_with(&self.object_prefix()) && name.encode_utf16().count() <= 128 {
            Ok(())
        } else {
            Err(DriverError::PolicyDenied(
                "the selected SQL Server snapshot is not managed by this BookiE database profile".into(),
            ))
        }
    }

    async fn create_locked(
        &mut self,
        name: &str,
        metadata: &DatabaseSnapshotMetadata,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        self.validate_managed_name(name)?;
        let owner_sid = snapshot_owner_sid(metadata)?;
        if owner_sid.is_none() {
            return Err(DriverError::PolicyDenied(
                "new SQL Server snapshots require versioned owner metadata".into(),
            ));
        }
        let preflight = self.preflight(control).await?;
        require_capability(preflight.can_create, &preflight.unavailable_reasons)?;
        let current = self.list(control).await?;
        if current.len() >= MAX_MANAGED_SNAPSHOTS_PER_DATABASE {
            return Err(DriverError::PolicyDenied(format!(
                "managed SQL Server snapshots are limited to {MAX_MANAGED_SNAPSHOTS_PER_DATABASE} per database"
            )));
        }
        if self.object_exists(name, control).await? {
            return Err(DriverError::PolicyDenied(
                "the generated SQL Server snapshot name already exists".into(),
            ));
        }
        let file_state = self.file_state(control).await?;
        require_file_state(&file_state)?;
        let statement = create_snapshot_statement(name, &self.source_database, &file_state.data_files_for_snapshot)?;
        self.execute_dispatched(statement, control, dispatch).await
    }

    async fn delete_locked(
        &mut self,
        name: &str,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        self.validate_managed_name(name)?;
        if !self.object_exists(name, control).await? {
            return Err(DriverError::PolicyDenied(
                "the selected managed snapshot is no longer available on the server".into(),
            ));
        }
        self.execute_dispatched(format!("DROP DATABASE {}", quote_identifier(name)), control, dispatch)
            .await
    }

    async fn restore_native_locked(
        &mut self,
        name: &str,
        metadata: &DatabaseSnapshotMetadata,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        self.validate_managed_name(name)?;
        let preflight = self.preflight(control).await?;
        require_capability(preflight.can_restore, &preflight.unavailable_reasons)?;
        let inventory = self.snapshot_inventory(control).await?;
        if inventory.len() != 1 || inventory.first().is_none_or(|snapshot| snapshot.name != name) {
            return Err(DriverError::PolicyDenied(
                "SQL Server can revert only when the selected snapshot is the database's only snapshot; delete other managed snapshots in BookiE and remove unmanaged snapshots in SQL Server first".into(),
            ));
        }
        let owner_principal = match snapshot_owner_sid(metadata)? {
            Some(owner_sid) => Some(self.server_principal_name_for_sid(&owner_sid, control).await?),
            None => None,
        };
        let statement = format!(
            "RESTORE DATABASE {} FROM DATABASE_SNAPSHOT = {}",
            quote_identifier(&self.source_database),
            quote_string_literal(name)
        );
        let restore_owner = owner_principal.map(|principal| {
            format!(
                "ALTER AUTHORIZATION ON DATABASE::{} TO {}",
                quote_identifier(&self.source_database),
                quote_identifier(&principal)
            )
        });
        self.execute_dispatched_then(statement, restore_owner, control, dispatch)
            .await
    }
}

#[async_trait]
impl DatabaseSnapshotSession for MssqlSnapshotSession {
    fn identity(&self) -> &DatabaseSnapshotIdentity {
        &self.identity
    }

    fn restore_mode(&self) -> DatabaseSnapshotRestoreMode {
        DatabaseSnapshotRestoreMode::NativeDestructive
    }

    fn generated_name(
        &self,
        kind: DatabaseSnapshotObjectKind,
        operation_id: Uuid,
        created_at: DateTime<Utc>,
    ) -> Result<String, DriverError> {
        if kind != DatabaseSnapshotObjectKind::Snapshot {
            return Err(DriverError::Unsupported(
                "SQL Server native snapshots do not use staging databases or safety copies".into(),
            ));
        }
        let timestamp = created_at.format("%Y%m%dT%H%M%SZ");
        let suffix = operation_id.simple().to_string();
        let name = format!("{}{timestamp}_{}", self.object_prefix(), &suffix[..8]);
        self.validate_managed_name(&name)?;
        Ok(name)
    }

    async fn preflight(&mut self, control: &OperationControl) -> Result<DatabaseSnapshotPreflight, DriverError> {
        let server_properties_result = self
            .query(
                "SELECT CONVERT(nvarchar(128), SERVERPROPERTY('Edition')), \
                 TRY_CONVERT(int, SERVERPROPERTY('ProductMajorVersion'))",
                Vec::new(),
                control,
            )
            .await?;
        let server_properties = server_properties_result.rows.first();
        let edition = server_properties
            .and_then(|row| as_text(row.first()))
            .unwrap_or_default();
        let product_major_version = server_properties.and_then(|row| as_i64(row.get(1)));
        let host_platform = self.server_platform(product_major_version, control).await?;
        let source = self.source_state(control).await?;
        let snapshots = self.snapshot_inventory(control).await?;
        let managed_count = snapshots
            .iter()
            .filter(|snapshot| snapshot.name.starts_with(&self.object_prefix()))
            .count();
        let active_session_count = match source.as_ref() {
            Some(source) if source.can_view_server_state => Some(self.source_session_count(control).await?),
            _ => None,
        };
        let file_state = if source.as_ref().is_some_and(|source| source.can_inspect) {
            Some(self.file_state(control).await?)
        } else {
            None
        };
        let mut unavailable_reasons = Vec::new();
        let edition_supported = supports_database_snapshots(&edition, host_platform.as_deref());
        if !edition_supported {
            unavailable_reasons.push(format!(
                "SQL Server edition {edition:?} on {host_platform:?} does not support database snapshots"
            ));
        }
        let Some(source) = source else {
            unavailable_reasons.push("the SQL Server source database does not exist".into());
            return Ok(DatabaseSnapshotPreflight {
                identity: self.identity.clone(),
                can_create: false,
                can_restore: false,
                can_delete: false,
                active_session_count: None,
                size_estimate_bytes: None,
                unavailable_reasons,
            });
        };
        if source.is_system_database {
            unavailable_reasons.push("SQL Server does not allow snapshots of master, model, or tempdb".into());
        }
        if !source.is_online {
            unavailable_reasons.push("the SQL Server source database must be online".into());
        }
        if source.is_read_only {
            unavailable_reasons.push("the SQL Server source database is read-only".into());
        }
        if source.in_availability_group || source.mirrored {
            unavailable_reasons.push(
                "BookiE snapshots are disabled for SQL Server databases in an availability group or mirroring session"
                    .into(),
            );
        }
        if !source.can_inspect {
            unavailable_reasons
                .push("the current SQL Server login cannot inspect all source database files and filegroups".into());
        }
        if !source.can_inspect_mirroring {
            unavailable_reasons.push(
                "SQL Server exposes database mirroring status only to sysadmin logins, so BookiE cannot safely preflight this source".into(),
            );
        }
        if let Some(files) = &file_state {
            if files.data_files == 0 {
                unavailable_reasons.push("the SQL Server source has no online ROWS data files".into());
            }
            if files.offline_files > 0 {
                unavailable_reasons.push("all SQL Server database files must be online".into());
            }
            if files.unsupported_file_types > 0 {
                unavailable_reasons.push(
                    "SQL Server snapshots with FILESTREAM, full-text, or memory-optimized files are not supported by BookiE".into(),
                );
            }
            if files.read_only_filegroups > 0 {
                unavailable_reasons.push("SQL Server cannot revert a database that has read-only filegroups".into());
            }
            if files.compressed_files > 0 {
                unavailable_reasons
                    .push("SQL Server cannot revert a database with files on compressed NTFS volumes".into());
            }
            if files.compression_state_unknown {
                unavailable_reasons.push(
                    "BookiE cannot verify server file compression; snapshot actions on Windows require SQL Server 2019 or newer and server volume-state visibility".into(),
                );
            }
            if files.non_rows_filegroups > 0 {
                unavailable_reasons.push("SQL Server snapshots require ordinary ROWS filegroups".into());
            }
            if files.full_text_catalogs > 0 {
                unavailable_reasons.push(
                    "SQL Server drops full-text catalogs during snapshot revert; remove them before using BookiE snapshots".into(),
                );
            }
        }
        if self.read_only {
            unavailable_reasons.push("this SQL Server connection is read-only".into());
        }
        if !source.can_create {
            unavailable_reasons.push("the current SQL Server login cannot create database snapshots".into());
        }
        if !source.can_restore {
            unavailable_reasons
                .push("the current SQL Server login cannot restore this database from a snapshot".into());
        }
        if !source.can_delete {
            unavailable_reasons.push("the current SQL Server login cannot delete database snapshots".into());
        }
        if active_session_count.is_none() {
            unavailable_reasons.push(
                "the current SQL Server login cannot inspect other database sessions, so snapshot revert is disabled"
                    .into(),
            );
        } else if active_session_count.is_some_and(|count| count > 0) {
            unavailable_reasons.push("close all other sessions to the SQL Server database before reverting it".into());
        }
        if snapshots.is_empty() {
            unavailable_reasons.push("there is no SQL Server database snapshot to restore".into());
        } else if snapshots.len() > 1 {
            unavailable_reasons.push(
                "SQL Server can revert only when the selected snapshot is the database's only snapshot; delete other managed snapshots in BookiE and remove unmanaged snapshots in SQL Server first".into(),
            );
        } else if managed_count == 0 {
            unavailable_reasons
                .push("the only SQL Server snapshot is not managed by this BookiE database profile".into());
        }
        let has_unmanaged_snapshots = snapshots
            .iter()
            .any(|snapshot| !snapshot.name.starts_with(&self.object_prefix()));
        if has_unmanaged_snapshots {
            unavailable_reasons.push(
                "an unmanaged SQL Server snapshot exists for this database; remove it outside BookiE before creating a managed snapshot".into(),
            );
        }
        if managed_count >= MAX_MANAGED_SNAPSHOTS_PER_DATABASE {
            unavailable_reasons.push(format!(
                "managed SQL Server snapshots are limited to {MAX_MANAGED_SNAPSHOTS_PER_DATABASE} per database"
            ));
        }
        let common_eligible = edition_supported
            && !source.is_system_database
            && source.is_online
            && !source.is_read_only
            && !source.in_availability_group
            && !source.mirrored
            && source.can_inspect
            && source.can_inspect_mirroring
            && file_state.as_ref().is_some_and(file_state_allows_snapshot);
        let can_create = !self.read_only
            && common_eligible
            && source.can_create
            && !has_unmanaged_snapshots
            && managed_count < MAX_MANAGED_SNAPSHOTS_PER_DATABASE;
        let can_restore = !self.read_only
            && common_eligible
            && source.can_restore
            && active_session_count == Some(0)
            && managed_count == 1
            && snapshots.len() == 1;
        let can_delete = !self.read_only && edition_supported && source.can_delete;
        let size_estimate_bytes = file_state.and_then(|files| files.size_estimate_bytes);
        Ok(DatabaseSnapshotPreflight {
            identity: self.identity.clone(),
            can_create,
            can_restore,
            can_delete,
            active_session_count,
            size_estimate_bytes,
            unavailable_reasons,
        })
    }

    async fn list(&mut self, control: &OperationControl) -> Result<Vec<DatabaseSnapshotInfo>, DriverError> {
        let prefix = self.object_prefix();
        Ok(self
            .snapshot_inventory(control)
            .await?
            .into_iter()
            .filter(|snapshot| snapshot.name.starts_with(&prefix))
            .collect())
    }

    async fn capture_metadata(&mut self, control: &OperationControl) -> Result<DatabaseSnapshotMetadata, DriverError> {
        let result = self
            .query(
                "SELECT CONVERT(varchar(172), owner_sid, 1) FROM sys.databases WHERE name = @P1",
                vec![Value::Text(self.source_database.clone())],
                control,
            )
            .await?;
        let owner_sid = result
            .rows
            .first()
            .and_then(|row| as_text(row.first()))
            .ok_or_else(|| DriverError::Internal("SQL Server did not return the database owner SID".into()))?;
        if !valid_owner_sid_hex(&owner_sid) {
            return Err(DriverError::PolicyDenied(
                "SQL Server returned an unsupported database owner SID; snapshot was not created".into(),
            ));
        }
        let _owner = self.server_principal_name_for_sid(&owner_sid, control).await?;
        Ok(DatabaseSnapshotMetadata {
            format_version: 2,
            engine_id: METADATA_ENGINE_ID.into(),
            payload_json: serde_json::json!({"owner_sid_hex": owner_sid}).to_string(),
        })
    }

    async fn create(
        &mut self,
        name: &str,
        metadata: &DatabaseSnapshotMetadata,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        let lock_resource = self.acquire_snapshot_lock(control).await?;
        let result = self.create_locked(name, metadata, control, dispatch).await;
        self.release_snapshot_lock(&lock_resource).await;
        result
    }

    async fn stage_restore(
        &mut self,
        _snapshot: &str,
        _staging: &str,
        _metadata: &DatabaseSnapshotMetadata,
        _control: &OperationControl,
        _dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        Err(DriverError::Unsupported(
            "SQL Server uses native database snapshot revert".into(),
        ))
    }

    async fn verify_staged_restore(
        &mut self,
        _staging: &str,
        _metadata: &DatabaseSnapshotMetadata,
        _control: &OperationControl,
    ) -> Result<(), DriverError> {
        Err(DriverError::Unsupported(
            "SQL Server uses native database snapshot revert".into(),
        ))
    }

    async fn restore_native(
        &mut self,
        snapshot: &str,
        metadata: &DatabaseSnapshotMetadata,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        let lock_resource = self.acquire_snapshot_lock(control).await?;
        let result = self.restore_native_locked(snapshot, metadata, control, dispatch).await;
        self.release_snapshot_lock(&lock_resource).await;
        result
    }

    async fn preserve_live_database(
        &mut self,
        _source: &str,
        _safety_copy: &str,
        _control: &OperationControl,
        _dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        Err(DriverError::Unsupported(
            "SQL Server native snapshot revert has no safety-copy phase".into(),
        ))
    }

    async fn promote_restore(
        &mut self,
        _source: &str,
        _staging: &str,
        _control: &OperationControl,
        _dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        Err(DriverError::Unsupported(
            "SQL Server uses native database snapshot revert".into(),
        ))
    }

    async fn object_exists(&mut self, name: &str, control: &OperationControl) -> Result<bool, DriverError> {
        if self.validate_managed_name(name).is_err() {
            return Ok(false);
        }
        Ok(self
            .snapshot_inventory(control)
            .await?
            .iter()
            .any(|snapshot| snapshot.name == name))
    }

    async fn undo_live_rename(
        &mut self,
        _source: &str,
        _safety_copy: &str,
        _control: &OperationControl,
    ) -> Result<(), DriverError> {
        Err(DriverError::Unsupported(
            "SQL Server native snapshot revert has no rename rollback".into(),
        ))
    }

    async fn discard(&mut self, name: &str, control: &OperationControl) -> Result<(), DriverError> {
        if self.object_exists(name, control).await? {
            let sql = format!("DROP DATABASE {}", quote_identifier(name));
            self.execute(sql, control).await?;
        }
        Ok(())
    }

    async fn delete(
        &mut self,
        name: &str,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        let lock_resource = self.acquire_snapshot_lock(control).await?;
        let result = self.delete_locked(name, control, dispatch).await;
        self.release_snapshot_lock(&lock_resource).await;
        result
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Box::new(self.connection).close().await
    }
}

fn file_state_allows_snapshot(files: &FileState) -> bool {
    files.data_files > 0
        && files.offline_files == 0
        && files.unsupported_file_types == 0
        && files.read_only_filegroups == 0
        && files.non_rows_filegroups == 0
        && files.full_text_catalogs == 0
        && files.compressed_files == 0
        && !files.compression_state_unknown
        && files.data_files_for_snapshot.len() == files.data_files
}

fn require_file_state(files: &FileState) -> Result<(), DriverError> {
    if file_state_allows_snapshot(files) {
        Ok(())
    } else {
        Err(DriverError::PolicyDenied(
            "SQL Server snapshots require online ROWS files and cannot use FILESTREAM, full-text, memory-optimized, non-ROWS, read-only, compressed, or unverifiable Windows file storage".into(),
        ))
    }
}

fn require_capability(allowed: bool, reasons: &[String]) -> Result<(), DriverError> {
    if allowed {
        Ok(())
    } else {
        Err(DriverError::PolicyDenied(if reasons.is_empty() {
            "SQL Server cannot perform this database snapshot operation right now".into()
        } else {
            reasons.join("; ")
        }))
    }
}

fn supports_database_snapshots(edition: &str, host_platform: Option<&str>) -> bool {
    let edition = edition.to_ascii_lowercase();
    ["enterprise", "standard", "developer", "evaluation"]
        .iter()
        .any(|supported| edition.contains(supported))
        || (host_platform.is_some_and(|platform| platform.eq_ignore_ascii_case("Windows"))
            && ["web", "express"].iter().any(|supported| edition.contains(supported)))
}

fn snapshot_lock_resource(source_database: &str) -> String {
    format!("bookie-managed-mssql-snapshots:{source_database}")
}

fn snapshot_owner_sid(metadata: &DatabaseSnapshotMetadata) -> Result<Option<String>, DriverError> {
    if metadata.format_version == 1 && metadata.engine_id == LEGACY_METADATA_ENGINE_ID && metadata.payload_json == "{}"
    {
        return Ok(None);
    }
    if metadata.format_version != 2 || metadata.engine_id != METADATA_ENGINE_ID || metadata.payload_json.len() > 1024 {
        return Err(DriverError::PolicyDenied(
            "the SQL Server snapshot metadata is missing or uses an unsupported format".into(),
        ));
    }
    let payload: serde_json::Value = serde_json::from_str(&metadata.payload_json)
        .map_err(|_| DriverError::PolicyDenied("the SQL Server snapshot owner metadata is invalid".into()))?;
    let Some(fields) = payload.as_object().filter(|fields| fields.len() == 1) else {
        return Err(DriverError::PolicyDenied(
            "the SQL Server snapshot owner metadata is invalid".into(),
        ));
    };
    let Some(owner_sid) = fields.get("owner_sid_hex").and_then(serde_json::Value::as_str) else {
        return Err(DriverError::PolicyDenied(
            "the SQL Server snapshot owner metadata is invalid".into(),
        ));
    };
    if !valid_owner_sid_hex(owner_sid) {
        return Err(DriverError::PolicyDenied(
            "the SQL Server snapshot owner SID is invalid".into(),
        ));
    }
    Ok(Some(owner_sid.to_owned()))
}

fn valid_owner_sid_hex(value: &str) -> bool {
    let Some(hex) = value.strip_prefix("0x") else {
        return false;
    };
    !hex.is_empty()
        && hex.len() <= 170
        && hex.len().is_multiple_of(2)
        && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn create_snapshot_statement(name: &str, source: &str, files: &[SnapshotDataFile]) -> Result<String, DriverError> {
    if files.is_empty() {
        return Err(DriverError::PolicyDenied(
            "the SQL Server database has no online data files for a snapshot".into(),
        ));
    }
    let mut statement = format!("CREATE DATABASE {} ON ", quote_identifier(name));
    for (index, file) in files.iter().enumerate() {
        if file.logical_name.is_empty() || file.physical_name.is_empty() {
            return Err(DriverError::PolicyDenied(
                "SQL Server returned an empty logical or physical data file name".into(),
            ));
        }
        let path = format!("{}.{}.ss", file.physical_name, name);
        if path.encode_utf16().count() > 260 {
            return Err(DriverError::PolicyDenied(
                "the generated SQL Server sparse snapshot file path is too long".into(),
            ));
        }
        if index > 0 {
            statement.push_str(", ");
        }
        statement.push_str(&format!(
            "(NAME = {}, FILENAME = {})",
            quote_identifier(&file.logical_name),
            quote_string_literal(&path)
        ));
    }
    statement.push_str(&format!(" AS SNAPSHOT OF {}", quote_identifier(source)));
    Ok(statement)
}

fn quote_identifier(identifier: &str) -> String {
    format!("[{}]", identifier.replace(']', "]]"))
}

fn quote_string_literal(value: &str) -> String {
    format!("N'{}'", value.replace('\'', "''"))
}

fn required_text(value: Option<&Value>, label: &str) -> Result<String, DriverError> {
    as_text(value).ok_or_else(|| DriverError::Internal(format!("SQL Server did not return {label}")))
}

fn required_i64(value: Option<&Value>, label: &str) -> Result<i64, DriverError> {
    as_i64(value).ok_or_else(|| DriverError::Internal(format!("SQL Server did not return {label}")))
}

fn required_bool(value: Option<&Value>, label: &str) -> Result<bool, DriverError> {
    as_bool(value).ok_or_else(|| DriverError::Internal(format!("SQL Server did not return {label}")))
}

#[cfg(test)]
mod tests {
    use bookie_core::{DatabaseDriver, DatabaseSnapshotSupport};

    use super::{
        FileState, SnapshotDataFile, create_snapshot_statement, file_state_allows_snapshot, quote_identifier,
        quote_string_literal, snapshot_lock_resource, snapshot_owner_sid, supports_database_snapshots,
        valid_owner_sid_hex,
    };
    use bookie_core::DatabaseSnapshotMetadata;

    #[test]
    fn sql_server_driver_advertises_native_snapshot_recovery_only_for_user_databases() {
        let driver = crate::MssqlDriver;

        assert_eq!(driver.snapshot_support(), DatabaseSnapshotSupport::NativeSnapshot);
        assert_eq!(driver.snapshot_recovery_maintenance_database("sales"), Some("master"));
        for system_database in ["master", "MODEL", "tempdb"] {
            assert_eq!(driver.snapshot_recovery_maintenance_database(system_database), None);
        }
    }

    #[test]
    fn sql_server_snapshot_edition_check_respects_host_platform() {
        for edition in [
            "Enterprise Edition (64-bit)",
            "Standard Edition (64-bit)",
            "Developer Edition (64-bit)",
            "Evaluation Edition (64-bit)",
            "Enterprise Developer Edition",
            "Standard Developer Edition",
        ] {
            assert!(supports_database_snapshots(edition, Some("Linux")), "{edition}");
            assert!(supports_database_snapshots(edition, Some("Windows")), "{edition}");
        }
        assert!(supports_database_snapshots("Web Edition", Some("Windows")));
        assert!(supports_database_snapshots("Express Edition", Some("Windows")));
        assert!(!supports_database_snapshots("Web Edition", Some("Linux")));
        assert!(!supports_database_snapshots("Express Edition", Some("Linux")));
        assert!(!supports_database_snapshots("unknown", Some("Windows")));
        assert!(!supports_database_snapshots("Express Edition", None));
    }

    #[test]
    fn sql_server_snapshot_lock_resource_uses_canonical_database_name() {
        assert_eq!(snapshot_lock_resource("Sales"), "bookie-managed-mssql-snapshots:Sales");
        assert_ne!(snapshot_lock_resource("Sales"), snapshot_lock_resource("Orders"));
    }

    #[test]
    fn sql_server_snapshot_metadata_preserves_owner_identity_and_reads_legacy_records() {
        let current = DatabaseSnapshotMetadata {
            format_version: 2,
            engine_id: "mssql-native-snapshot-v2".into(),
            payload_json: r#"{"owner_sid_hex":"0x0102AB"}"#.into(),
        };
        assert_eq!(snapshot_owner_sid(&current).unwrap().as_deref(), Some("0x0102AB"));

        let legacy = DatabaseSnapshotMetadata {
            format_version: 1,
            engine_id: "mssql-native-snapshot-v1".into(),
            payload_json: "{}".into(),
        };
        assert_eq!(snapshot_owner_sid(&legacy).unwrap(), None);

        for invalid in ["", "sa", "0x", "0x1", "0xGG"] {
            assert!(!valid_owner_sid_hex(invalid), "{invalid}");
        }
        assert!(!valid_owner_sid_hex(&format!("0x{}", "AA".repeat(86))));
        let invalid = DatabaseSnapshotMetadata {
            format_version: 2,
            engine_id: "mssql-native-snapshot-v2".into(),
            payload_json: r#"{"owner_sid_hex":"sa"}"#.into(),
        };
        assert!(snapshot_owner_sid(&invalid).is_err());
    }

    #[test]
    fn sql_server_snapshot_preflight_refuses_compressed_or_unverifiable_file_storage() {
        let safe = FileState {
            total_files: 2,
            data_files: 1,
            offline_files: 0,
            unsupported_file_types: 0,
            read_only_filegroups: 0,
            non_rows_filegroups: 0,
            full_text_catalogs: 0,
            compressed_files: 0,
            compression_state_unknown: false,
            size_estimate_bytes: Some(8192),
            data_files_for_snapshot: vec![SnapshotDataFile {
                logical_name: "data".into(),
                physical_name: "/var/opt/mssql/data/source.mdf".into(),
            }],
        };
        assert!(file_state_allows_snapshot(&safe));

        let mut compressed = FileState {
            compressed_files: 1,
            ..safe
        };
        assert!(!file_state_allows_snapshot(&compressed));
        compressed.compressed_files = 0;
        compressed.compression_state_unknown = true;
        assert!(!file_state_allows_snapshot(&compressed));
    }

    #[test]
    fn sql_server_snapshot_names_and_paths_are_quoted_as_distinct_sql_types() {
        let statement = create_snapshot_statement(
            "bookie_s_snap]name",
            "sales]archive",
            &[SnapshotDataFile {
                logical_name: "data]logical".into(),
                physical_name: "/var/opt/mssql/data/sales'file.mdf".into(),
            }],
        )
        .expect("snapshot statement");

        assert!(statement.contains("CREATE DATABASE [bookie_s_snap]]name]"));
        assert!(statement.contains("NAME = [data]]logical]"));
        assert!(statement.contains("N'/var/opt/mssql/data/sales''file.mdf.bookie_s_snap]name.ss'"));
        assert!(statement.ends_with("AS SNAPSHOT OF [sales]]archive]"));
        assert_eq!(quote_identifier("db]name"), "[db]]name]");
        assert_eq!(quote_string_literal("file's path"), "N'file''s path'");
    }

    #[test]
    fn sql_server_snapshot_statement_includes_each_data_file_and_refuses_empty_inventory() {
        let statement = create_snapshot_statement(
            "snapshot",
            "sales",
            &[
                SnapshotDataFile {
                    logical_name: "primary".into(),
                    physical_name: "/data/primary.mdf".into(),
                },
                SnapshotDataFile {
                    logical_name: "secondary".into(),
                    physical_name: "/data/secondary.ndf".into(),
                },
            ],
        )
        .expect("snapshot statement");
        assert!(statement.contains("NAME = [primary]"));
        assert!(statement.contains("NAME = [secondary]"));
        assert!(create_snapshot_statement("snapshot", "sales", &[]).is_err());
    }
}
