use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use async_trait::async_trait;
use bookie_core::{
    DatabaseSnapshotDispatch, DatabaseSnapshotIdentity, DatabaseSnapshotInfo, DatabaseSnapshotMetadata,
    DatabaseSnapshotObjectKind, DatabaseSnapshotPreflight, DatabaseSnapshotSession, DriverError,
    MAX_MANAGED_SNAPSHOTS_PER_DATABASE, OperationControl, check_pre_dispatch, run_controlled_setup,
    run_server_cancellable,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::pool::PoolConnection;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Pool, Postgres, Row};
use uuid::Uuid;

use super::{map_sqlx_connect_error, map_sqlx_error};

const MAX_METADATA_BYTES: usize = 128 * 1024;
const POSTGRES_IDENTIFIER_MAX_BYTES: usize = 63;
const MAINTENANCE_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct PostgresMetadata {
    version: u16,
    owner: String,
    grants: Vec<DatabaseGrant>,
    settings: Vec<ConfigurationSetting>,
    role_settings: Vec<RoleConfigurationSetting>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct DatabaseGrant {
    grantee: Option<String>,
    privilege: String,
    grantable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct ConfigurationSetting {
    name: String,
    value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct RoleConfigurationSetting {
    role: String,
    name: String,
    value: String,
}

pub(crate) struct PgSnapshotSession {
    pool: Pool<Postgres>,
    source_database: String,
    identity: DatabaseSnapshotIdentity,
    read_only: bool,
}

impl PgSnapshotSession {
    pub(crate) async fn open(
        options: PgConnectOptions,
        source_database: String,
        read_only: bool,
        control: &OperationControl,
    ) -> Result<Self, DriverError> {
        let maintenance_database = maintenance_database(&source_database);
        let options = options.database(maintenance_database);
        let pool = run_controlled_setup(
            PgPoolOptions::new()
                .max_connections(1)
                .idle_timeout(None)
                .max_lifetime(None)
                .acquire_timeout(MAINTENANCE_CONNECT_TIMEOUT)
                .connect_with(options),
            control,
        )
        .await?
        .map_err(map_sqlx_connect_error)?;
        let mut session = Self {
            pool,
            source_database,
            identity: DatabaseSnapshotIdentity {
                driver_id: "postgres".into(),
                server_identity: String::new(),
                database_name: String::new(),
            },
            read_only,
        };
        let identity = session
            .controlled(control, |connection| {
                Box::pin(async move {
                    let system_identifier = sqlx::query_scalar::<_, String>(
                        "SELECT system_identifier::text FROM pg_catalog.pg_control_system()",
                    )
                    .fetch_one(&mut **connection)
                    .await
                    .map_err(map_sqlx_error)?;
                    Ok(system_identifier)
                })
            })
            .await
            .map_err(snapshot_identity_error)?;
        session.identity = snapshot_identity(identity, &session.source_database);
        Ok(session)
    }

    async fn controlled<T, F>(&self, control: &OperationControl, work: F) -> Result<T, DriverError>
    where
        T: Send,
        F: for<'a> FnOnce(
                &'a mut PoolConnection<Postgres>,
            ) -> Pin<Box<dyn Future<Output = Result<T, DriverError>> + Send + 'a>>
            + Send,
    {
        let mut connection = super::acquire_controlled(&self.pool, control).await?;
        let cancel_token = connection.cancel_token();
        let result = run_server_cancellable(
            work(&mut connection),
            super::request_cancellation(cancel_token),
            super::confirms_cancellation,
            control,
        )
        .await;
        super::finish_connection(connection, result).await.1
    }

    async fn execute(
        &self,
        sql: String,
        control: &OperationControl,
        dispatch: Option<&dyn DatabaseSnapshotDispatch>,
    ) -> Result<(), DriverError> {
        let mut connection = super::acquire_controlled(&self.pool, control).await?;
        let cancel_token = connection.cancel_token();
        check_pre_dispatch(control)?;
        if let Some(dispatch) = dispatch {
            dispatch.mark_dispatched().await?;
        }
        let result = run_server_cancellable(
            async {
                sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
                    .execute(&mut *connection)
                    .await
                    .map(|_| ())
                    .map_err(map_sqlx_error)
            },
            super::request_cancellation(cancel_token),
            super::confirms_cancellation,
            control,
        )
        .await;
        super::finish_connection(connection, result).await.1
    }

    async fn source_active_sessions(&self, control: &OperationControl) -> Result<u32, DriverError> {
        let database = self.source_database.clone();
        let count = self
            .controlled(control, move |connection| {
                Box::pin(async move {
                    sqlx::query_scalar::<_, i64>(
                        "SELECT count(*)::bigint FROM pg_catalog.pg_stat_activity WHERE datname = $1 AND pid <> pg_catalog.pg_backend_pid() AND backend_type = 'client backend'",
                    )
                    .bind(database)
                    .fetch_one(&mut **connection)
                    .await
                    .map_err(map_sqlx_error)
                })
            })
            .await?;
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }

    async fn database_exists(&self, name: &str, control: &OperationControl) -> Result<bool, DriverError> {
        let name = name.to_owned();
        self.controlled(control, move |connection| {
            Box::pin(async move {
                sqlx::query_scalar::<_, bool>("SELECT EXISTS (SELECT 1 FROM pg_catalog.pg_database WHERE datname = $1)")
                    .bind(name)
                    .fetch_one(&mut **connection)
                    .await
                    .map_err(map_sqlx_error)
            })
        })
        .await
    }

    async fn database_has_sessions(&self, name: &str, control: &OperationControl) -> Result<bool, DriverError> {
        let name = name.to_owned();
        self.controlled(control, move |connection| {
            Box::pin(async move {
                let count = sqlx::query_scalar::<_, i64>(
                    "SELECT count(*)::bigint FROM pg_catalog.pg_stat_activity WHERE datname = $1 AND pid <> pg_catalog.pg_backend_pid() AND backend_type = 'client backend'",
                )
                .bind(name)
                .fetch_one(&mut **connection)
                .await
                .map_err(map_sqlx_error)?;
                Ok(count > 0)
            })
        })
        .await
    }

    async fn capture_metadata_for(
        &self,
        database: &str,
        control: &OperationControl,
    ) -> Result<DatabaseSnapshotMetadata, DriverError> {
        let database_name = database.to_owned();
        let owner = self
            .controlled(control, move |connection| {
                Box::pin(async move {
                    sqlx::query_scalar::<_, String>(
                        "SELECT pg_catalog.pg_get_userbyid(datdba)::text FROM pg_catalog.pg_database WHERE datname = $1",
                    )
                    .bind(database_name)
                    .fetch_optional(&mut **connection)
                    .await
                    .map_err(map_sqlx_error)?
                    .ok_or_else(|| DriverError::Unsupported("the PostgreSQL database no longer exists".into()))
                })
            })
            .await?;
        let grants = self.capture_database_grants(database, control).await?;
        let settings = self.capture_database_settings(database, control).await?;
        let role_settings = self.capture_role_settings(database, control).await?;
        let data = PostgresMetadata {
            version: 1,
            owner,
            grants,
            settings,
            role_settings,
        };
        let payload_json = serde_json::to_string(&data).map_err(|error| DriverError::Internal(error.to_string()))?;
        if payload_json.len() > MAX_METADATA_BYTES {
            return Err(DriverError::Unsupported(
                "PostgreSQL snapshot metadata exceeds the supported size".into(),
            ));
        }
        Ok(DatabaseSnapshotMetadata {
            format_version: 1,
            engine_id: "postgres".into(),
            payload_json,
        })
    }

    async fn capture_database_grants(
        &self,
        database: &str,
        control: &OperationControl,
    ) -> Result<Vec<DatabaseGrant>, DriverError> {
        let database = database.to_owned();
        let mut grants = self
            .controlled(control, move |connection| {
                Box::pin(async move {
                    let rows = sqlx::query(
                        "SELECT CASE WHEN grants.grantee = 0 THEN NULL ELSE pg_catalog.pg_get_userbyid(grants.grantee)::text END AS grantee, grants.privilege_type::text AS privilege, grants.is_grantable FROM pg_catalog.pg_database database CROSS JOIN LATERAL pg_catalog.aclexplode(COALESCE(database.datacl, pg_catalog.acldefault('d', database.datdba))) grants WHERE database.datname = $1 AND grants.grantee <> database.datdba ORDER BY grantee NULLS FIRST, privilege, grants.is_grantable",
                    )
                    .bind(database)
                    .fetch_all(&mut **connection)
                    .await
                    .map_err(map_sqlx_error)?;
                    rows.into_iter()
                        .map(|row| {
                            Ok(DatabaseGrant {
                                grantee: row.try_get("grantee").map_err(map_sqlx_error)?,
                                privilege: row.try_get("privilege").map_err(map_sqlx_error)?,
                                grantable: row.try_get("is_grantable").map_err(map_sqlx_error)?,
                            })
                        })
                        .collect::<Result<Vec<_>, DriverError>>()
                })
            })
            .await?;
        grants.sort_unstable();
        Ok(grants)
    }

    async fn capture_database_settings(
        &self,
        database: &str,
        control: &OperationControl,
    ) -> Result<Vec<ConfigurationSetting>, DriverError> {
        let database = database.to_owned();
        let mut settings = self
            .controlled(control, move |connection| {
                Box::pin(async move {
                    let rows = sqlx::query_scalar::<_, String>(
                        "SELECT setting FROM pg_catalog.pg_db_role_setting configuration CROSS JOIN LATERAL unnest(configuration.setconfig) setting WHERE configuration.setdatabase = (SELECT oid FROM pg_catalog.pg_database WHERE datname = $1) AND configuration.setrole = 0 ORDER BY setting",
                    )
                    .bind(database)
                    .fetch_all(&mut **connection)
                    .await
                    .map_err(map_sqlx_error)?;
                    rows.into_iter()
                        .map(parse_configuration_setting)
                        .collect::<Result<Vec<_>, DriverError>>()
                })
            })
            .await?;
        settings.sort_unstable();
        Ok(settings)
    }

    async fn capture_role_settings(
        &self,
        database: &str,
        control: &OperationControl,
    ) -> Result<Vec<RoleConfigurationSetting>, DriverError> {
        let database = database.to_owned();
        let mut settings = self
            .controlled(control, move |connection| {
                Box::pin(async move {
                    let rows = sqlx::query(
                        "SELECT pg_catalog.pg_get_userbyid(configuration.setrole)::text AS role, setting FROM pg_catalog.pg_db_role_setting configuration CROSS JOIN LATERAL unnest(configuration.setconfig) setting WHERE configuration.setdatabase = (SELECT oid FROM pg_catalog.pg_database WHERE datname = $1) AND configuration.setrole <> 0 ORDER BY role, setting",
                    )
                    .bind(database)
                    .fetch_all(&mut **connection)
                    .await
                    .map_err(map_sqlx_error)?;
                    rows.into_iter()
                        .map(|row| {
                            let role = row.try_get("role").map_err(map_sqlx_error)?;
                            let setting = row.try_get("setting").map_err(map_sqlx_error)?;
                            let setting = parse_configuration_setting(setting)?;
                            Ok(RoleConfigurationSetting {
                                role,
                                name: setting.name,
                                value: setting.value,
                            })
                        })
                        .collect::<Result<Vec<_>, DriverError>>()
                })
            })
            .await?;
        settings.sort_unstable();
        Ok(settings)
    }

    fn decode_metadata(metadata: &DatabaseSnapshotMetadata) -> Result<PostgresMetadata, DriverError> {
        if metadata.format_version != 1
            || metadata.engine_id != "postgres"
            || metadata.payload_json.len() > MAX_METADATA_BYTES
        {
            return Err(DriverError::Unsupported(
                "PostgreSQL snapshot metadata is invalid or unsupported".into(),
            ));
        }
        let data: PostgresMetadata = serde_json::from_str(&metadata.payload_json)
            .map_err(|_| DriverError::Unsupported("PostgreSQL snapshot metadata is invalid or unsupported".into()))?;
        if data.version != 1
            || data.owner.is_empty()
            || data
                .grants
                .iter()
                .any(|grant| !matches!(grant.privilege.as_str(), "CONNECT" | "CREATE" | "TEMP" | "TEMPORARY"))
            || data
                .settings
                .iter()
                .any(|setting| !valid_setting(&setting.name) || setting.value.contains('\0'))
            || data
                .role_settings
                .iter()
                .any(|setting| setting.role.is_empty() || !valid_setting(&setting.name) || setting.value.contains('\0'))
        {
            return Err(DriverError::Unsupported(
                "PostgreSQL snapshot metadata is invalid or unsupported".into(),
            ));
        }
        Ok(data)
    }

    async fn validate_metadata_roles(
        &self,
        metadata: &PostgresMetadata,
        control: &OperationControl,
    ) -> Result<(), DriverError> {
        let mut roles = metadata
            .grants
            .iter()
            .filter_map(|grant| grant.grantee.clone())
            .chain(std::iter::once(metadata.owner.clone()))
            .chain(metadata.role_settings.iter().map(|setting| setting.role.clone()))
            .collect::<Vec<_>>();
        roles.sort_unstable();
        roles.dedup();
        let expected = roles.len() as i64;
        let role_count = self
            .controlled(control, move |connection| {
                Box::pin(async move {
                    sqlx::query_scalar::<_, i64>(
                        "SELECT count(*)::bigint FROM pg_catalog.pg_roles WHERE rolname = ANY($1)",
                    )
                    .bind(roles)
                    .fetch_one(&mut **connection)
                    .await
                    .map_err(map_sqlx_error)
                })
            })
            .await?;
        if role_count != expected {
            return Err(DriverError::PolicyDenied(
                "restore metadata references a PostgreSQL role that no longer exists".into(),
            ));
        }
        self.validate_owner_authority(&metadata.owner, control).await?;
        self.validate_role_setting_authority(&metadata.role_settings, control)
            .await
    }

    async fn validate_owner_authority(&self, owner: &str, control: &OperationControl) -> Result<(), DriverError> {
        let owner = owner.to_owned();
        let allowed = self
            .controlled(control, move |connection| {
                Box::pin(async move {
                    sqlx::query_scalar::<_, bool>(
                        "SELECT actor.rolsuper OR (actor.rolcreatedb AND pg_catalog.pg_has_role(current_user, owner_role.oid, 'USAGE') AND pg_catalog.pg_has_role(current_user, owner_role.oid, CASE WHEN pg_catalog.current_setting('server_version_num')::integer >= 160000 THEN 'SET' ELSE 'MEMBER' END)) FROM pg_catalog.pg_roles actor CROSS JOIN pg_catalog.pg_roles owner_role WHERE actor.rolname = current_user AND owner_role.rolname = $1",
                    )
                    .bind(owner)
                    .fetch_optional(&mut **connection)
                    .await
                    .map_err(map_sqlx_error)?
                    .ok_or_else(|| DriverError::PolicyDenied("restore metadata owner cannot be restored by this role".into()))
                })
            })
            .await?;
        if allowed {
            Ok(())
        } else {
            Err(DriverError::PolicyDenied(
                "restore metadata owner cannot be restored by this role".into(),
            ))
        }
    }

    async fn validate_role_setting_authority(
        &self,
        settings: &[RoleConfigurationSetting],
        control: &OperationControl,
    ) -> Result<(), DriverError> {
        let mut roles = settings.iter().map(|setting| setting.role.clone()).collect::<Vec<_>>();
        roles.sort_unstable();
        roles.dedup();
        let expected = roles.len() as i64;
        let count = self
            .controlled(control, move |connection| {
                Box::pin(async move {
                    sqlx::query_scalar::<_, i64>(
                        "SELECT count(*)::bigint FROM pg_catalog.pg_roles target CROSS JOIN pg_catalog.pg_roles actor WHERE target.rolname = ANY($1) AND actor.rolname = current_user AND (target.rolname = current_user OR actor.rolsuper OR (actor.rolcreaterole AND NOT target.rolsuper))",
                    )
                    .bind(roles)
                    .fetch_one(&mut **connection)
                    .await
                    .map_err(map_sqlx_error)
                })
            })
            .await?;
        if count == expected {
            Ok(())
        } else {
            Err(DriverError::PolicyDenied(
                "the current PostgreSQL role cannot restore all role-specific settings".into(),
            ))
        }
    }

    async fn apply_metadata(
        &self,
        database: &str,
        metadata: &PostgresMetadata,
        control: &OperationControl,
    ) -> Result<(), DriverError> {
        let quoted_database = quote_identifier(database);
        self.execute(
            format!(
                "ALTER DATABASE {quoted_database} OWNER TO {}",
                quote_identifier(&metadata.owner)
            ),
            control,
            None,
        )
        .await?;
        self.execute(
            format!("REVOKE ALL ON DATABASE {quoted_database} FROM PUBLIC"),
            control,
            None,
        )
        .await?;
        for grant in &metadata.grants {
            let grantee = grant
                .grantee
                .as_deref()
                .map_or_else(|| "PUBLIC".into(), quote_identifier);
            let privilege = if grant.privilege == "TEMP" {
                "TEMPORARY"
            } else {
                grant.privilege.as_str()
            };
            let grant_option = if grant.grantable { " WITH GRANT OPTION" } else { "" };
            self.execute(
                format!("GRANT {privilege} ON DATABASE {quoted_database} TO {grantee}{grant_option}"),
                control,
                None,
            )
            .await?;
        }
        for setting in &metadata.settings {
            let value = self.setting_value(&setting.name, &setting.value, control).await?;
            self.execute(
                format!(
                    "ALTER DATABASE {quoted_database} SET {} TO {}",
                    quote_setting(&setting.name)?,
                    value
                ),
                control,
                None,
            )
            .await?;
        }
        for setting in &metadata.role_settings {
            let value = self.setting_value(&setting.name, &setting.value, control).await?;
            self.execute(
                format!(
                    "ALTER ROLE {} IN DATABASE {quoted_database} SET {} TO {}",
                    quote_identifier(&setting.role),
                    quote_setting(&setting.name)?,
                    value
                ),
                control,
                None,
            )
            .await?;
        }
        Ok(())
    }

    async fn setting_value(&self, name: &str, value: &str, control: &OperationControl) -> Result<String, DriverError> {
        if !LIST_SETTINGS.contains(&name.to_ascii_lowercase().as_str()) {
            return self.quote_literal(value, control).await;
        }
        let mut quoted = Vec::new();
        for element in split_list_setting(value)? {
            quoted.push(self.quote_literal(&element, control).await?);
        }
        Ok(quoted.join(", "))
    }

    async fn quote_literal(&self, value: &str, control: &OperationControl) -> Result<String, DriverError> {
        let value = value.to_owned();
        self.controlled(control, move |connection| {
            Box::pin(async move {
                sqlx::query_scalar::<_, String>("SELECT pg_catalog.quote_literal($1)")
                    .bind(value)
                    .fetch_one(&mut **connection)
                    .await
                    .map_err(map_sqlx_error)
            })
        })
        .await
    }

    async fn ensure_no_sessions(&self, database: &str, control: &OperationControl) -> Result<(), DriverError> {
        if self.database_has_sessions(database, control).await? {
            return Err(DriverError::PolicyDenied(
                "close every session to the database before continuing".into(),
            ));
        }
        Ok(())
    }

    fn mutation_lock_keys(&self) -> (i32, i32) {
        let mut digest = Sha256::new();
        digest.update(b"bookie-managed-database-snapshots-v1\0");
        digest.update(self.identity.server_identity.as_bytes());
        digest.update([0]);
        digest.update(self.identity.database_name.as_bytes());
        let digest = digest.finalize();
        let mut bytes = [0_u8; 8];
        for (destination, source) in bytes.iter_mut().zip(digest.iter()) {
            *destination = *source;
        }
        let [a, b, c, d, e, f, g, h] = bytes;
        (i32::from_be_bytes([a, b, c, d]), i32::from_be_bytes([e, f, g, h]))
    }

    async fn acquire_mutation_lock(&self, control: &OperationControl) -> Result<(), DriverError> {
        let (first, second) = self.mutation_lock_keys();
        self.controlled(control, move |connection| {
            Box::pin(async move {
                sqlx::query("SELECT pg_catalog.pg_advisory_lock($1, $2)")
                    .bind(first)
                    .bind(second)
                    .fetch_one(&mut **connection)
                    .await
                    .map_err(map_sqlx_error)?;
                Ok(())
            })
        })
        .await
    }

    async fn release_mutation_lock(&self) -> Result<(), DriverError> {
        let (first, second) = self.mutation_lock_keys();
        let cleanup = OperationControl::with_timeout(MAINTENANCE_CONNECT_TIMEOUT);
        let mut connection = super::acquire_controlled(&self.pool, &cleanup).await?;
        let cancel_token = connection.cancel_token();
        let result = run_server_cancellable(
            async {
                sqlx::query_scalar::<_, bool>("SELECT pg_catalog.pg_advisory_unlock($1, $2)")
                    .bind(first)
                    .bind(second)
                    .fetch_one(&mut *connection)
                    .await
                    .map(|_| ())
                    .map_err(map_sqlx_error)
            },
            super::request_cancellation(cancel_token),
            super::confirms_cancellation,
            &cleanup,
        )
        .await;
        if result.is_err() {
            let _ = connection.close().await;
        }
        result
    }

    async fn finish_mutation<T>(&self, operation: Result<T, DriverError>) -> Result<T, DriverError> {
        let unlock = self.release_mutation_lock().await;
        match (operation, unlock) {
            (Ok(value), _) => Ok(value),
            (Err(error), Ok(())) => Err(error),
            (Err(operation), Err(unlock)) => Err(DriverError::Internal(format!(
                "snapshot operation failed: {operation}; releasing the PostgreSQL snapshot lock also failed: {unlock}"
            ))),
        }
    }

    fn ensure_snapshot_capacity(objects: &[DatabaseSnapshotInfo], additional: usize) -> Result<(), DriverError> {
        let current = objects
            .iter()
            .filter(|object| {
                matches!(
                    object.kind,
                    DatabaseSnapshotObjectKind::Snapshot | DatabaseSnapshotObjectKind::SafetyCopy
                )
            })
            .count();
        if current.saturating_add(additional) > MAX_MANAGED_SNAPSHOTS_PER_DATABASE {
            return Err(DriverError::PolicyDenied(format!(
                "this database is limited to {MAX_MANAGED_SNAPSHOTS_PER_DATABASE} managed snapshots"
            )));
        }
        Ok(())
    }

    fn object_prefix(&self) -> String {
        let mut digest = Sha256::new();
        digest.update(self.identity.server_identity.as_bytes());
        digest.update([0]);
        digest.update(self.source_database.as_bytes());
        let digest = digest.finalize();
        let hash = digest[..6].iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        let slug = self
            .source_database
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() {
                    character.to_ascii_lowercase()
                } else {
                    '_'
                }
            })
            .take(12)
            .collect::<String>()
            .trim_matches('_')
            .to_owned();
        let slug = if slug.is_empty() { "db" } else { slug.as_str() };
        format!("{slug}__b{hash}_bookie_")
    }

    fn validate_object_name(
        &self,
        name: &str,
        expected: Option<DatabaseSnapshotObjectKind>,
    ) -> Result<(), DriverError> {
        if name.len() > POSTGRES_IDENTIFIER_MAX_BYTES || !name.starts_with(&self.object_prefix()) {
            return Err(DriverError::PolicyDenied(
                "the managed snapshot name is outside this database".into(),
            ));
        }
        let kind = name
            .strip_prefix(&self.object_prefix())
            .and_then(|suffix| suffix.chars().next())
            .and_then(kind_from_code);
        if kind.is_none() || expected.is_some_and(|expected| Some(expected) != kind) {
            return Err(DriverError::PolicyDenied(
                "the managed snapshot name has an invalid kind".into(),
            ));
        }
        if !name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
        {
            return Err(DriverError::PolicyDenied("the managed snapshot name is invalid".into()));
        }
        Ok(())
    }

    fn validate_restore_source_name(&self, name: &str) -> Result<(), DriverError> {
        self.validate_snapshot_or_safety_copy_name(name, "the restore source must be a managed snapshot or safety copy")
    }

    fn validate_delete_target_name(&self, name: &str) -> Result<(), DriverError> {
        self.validate_snapshot_or_safety_copy_name(name, "only a managed snapshot or safety copy can be deleted")
    }

    fn validate_snapshot_or_safety_copy_name(&self, name: &str, error: &str) -> Result<(), DriverError> {
        self.validate_object_name(name, None)?;
        if snapshot_or_safety_copy_kind_is_allowed(self.object_kind(name)) {
            Ok(())
        } else {
            Err(DriverError::PolicyDenied(error.into()))
        }
    }

    fn object_kind(&self, name: &str) -> Option<DatabaseSnapshotObjectKind> {
        name.strip_prefix(&self.object_prefix())
            .and_then(|suffix| suffix.chars().next())
            .and_then(kind_from_code)
    }

    async fn database_owner_authority(&self, database: &str, control: &OperationControl) -> Result<bool, DriverError> {
        let database = database.to_owned();
        self.controlled(control, move |connection| {
            Box::pin(async move {
                sqlx::query_scalar::<_, bool>(
                    "SELECT role.rolsuper OR pg_catalog.pg_has_role(role.oid, database.datdba, 'USAGE') FROM pg_catalog.pg_database database CROSS JOIN pg_catalog.pg_roles role WHERE database.datname = $1 AND role.rolname = current_user",
                )
                .bind(database)
                .fetch_optional(&mut **connection)
                .await
                .map_err(map_sqlx_error)
                .map(|authority| authority.unwrap_or(false))
            })
        })
        .await
    }
}

#[async_trait]
impl DatabaseSnapshotSession for PgSnapshotSession {
    fn identity(&self) -> &DatabaseSnapshotIdentity {
        &self.identity
    }

    fn restore_mode(&self) -> bookie_core::DatabaseSnapshotRestoreMode {
        bookie_core::DatabaseSnapshotRestoreMode::StagedWithSafetyCopy
    }

    fn generated_name(
        &self,
        kind: DatabaseSnapshotObjectKind,
        operation_id: Uuid,
        created_at: DateTime<Utc>,
    ) -> Result<String, DriverError> {
        let code = kind_code(kind);
        let timestamp = created_at.format("%Y%m%dt%H%M%Sz");
        let suffix = operation_id.simple().to_string();
        let name = format!("{}{}_{}_{}", self.object_prefix(), code, timestamp, &suffix[..8]);
        if name.len() > POSTGRES_IDENTIFIER_MAX_BYTES {
            return Err(DriverError::Internal(
                "generated PostgreSQL snapshot name is too long".into(),
            ));
        }
        Ok(name)
    }

    async fn preflight(&mut self, control: &OperationControl) -> Result<DatabaseSnapshotPreflight, DriverError> {
        let exists = self.database_exists(&self.source_database, control).await?;
        if !exists {
            return Err(DriverError::Unsupported(
                "the PostgreSQL source database no longer exists".into(),
            ));
        }
        let database = self.source_database.clone();
        let prefix = self.object_prefix();
        let (can_create, can_delete, estimated_size_bytes) = self
            .controlled(control, move |connection| {
                Box::pin(async move {
                    let row = sqlx::query(
                        "SELECT (role.rolsuper OR (role.rolcreatedb AND (database.datistemplate OR pg_catalog.pg_has_role(role.oid, database.datdba, 'USAGE')) AND pg_catalog.pg_has_role(role.oid, database.datdba, CASE WHEN pg_catalog.current_setting('server_version_num')::integer >= 160000 THEN 'SET' ELSE 'MEMBER' END))) AS can_create, (role.rolsuper OR EXISTS (SELECT 1 FROM pg_catalog.pg_database managed WHERE pg_catalog.left(managed.datname, pg_catalog.char_length($2)) = $2 AND pg_catalog.substr(managed.datname, pg_catalog.char_length($2) + 1, 1) IN ('s', 'b') AND pg_catalog.pg_has_role(role.oid, managed.datdba, 'USAGE'))) AS can_delete, pg_catalog.pg_database_size(database.oid)::bigint AS size_bytes FROM pg_catalog.pg_database database CROSS JOIN pg_catalog.pg_roles role WHERE database.datname = $1 AND role.rolname = current_user",
                    )
                    .bind(database)
                    .bind(prefix)
                    .fetch_one(&mut **connection)
                    .await
                    .map_err(map_sqlx_error)?;
                    Ok((
                        row.try_get("can_create").map_err(map_sqlx_error)?,
                        row.try_get("can_delete").map_err(map_sqlx_error)?,
                        u64::try_from(row.try_get::<i64, _>("size_bytes").map_err(map_sqlx_error)?).ok(),
                    ))
                })
            })
            .await?;
        let active_sessions = self.source_active_sessions(control).await?;
        let permitted = can_create && !self.read_only;
        let can_delete = can_delete && !self.read_only;
        let mut unavailable_reasons = Vec::new();
        if !permitted {
            unavailable_reasons.push(if self.read_only {
                "this connection is read-only".into()
            } else {
                "the current PostgreSQL role needs CREATEDB and authority to clone the source and restore its metadata"
                    .into()
            });
        }
        if active_sessions > 0 {
            unavailable_reasons
                .push("the source database must have no active sessions before it can be copied or replaced".into());
        }
        let source_is_idle = active_sessions == 0;
        Ok(DatabaseSnapshotPreflight {
            identity: self.identity.clone(),
            can_create: permitted && source_is_idle,
            can_restore: permitted && source_is_idle,
            can_delete,
            active_session_count: Some(active_sessions),
            size_estimate_bytes: estimated_size_bytes,
            unavailable_reasons,
        })
    }

    async fn list(&mut self, control: &OperationControl) -> Result<Vec<DatabaseSnapshotInfo>, DriverError> {
        let prefix = self.object_prefix();
        self.controlled(control, move |connection| {
            Box::pin(async move {
                let rows = sqlx::query(
                    "SELECT datname::text AS name, pg_catalog.pg_database_size(oid)::bigint AS size_bytes FROM pg_catalog.pg_database WHERE pg_catalog.left(datname, pg_catalog.char_length($1)) = $1 ORDER BY datname",
                )
                .bind(&prefix)
                .fetch_all(&mut **connection)
                .await
                .map_err(map_sqlx_error)?;
                Ok(rows.into_iter()
                    .filter_map(|row| {
                        let name = row.try_get::<String, _>("name").ok()?;
                        let kind = name
                            .strip_prefix(&prefix)
                            .and_then(|suffix| suffix.chars().next())
                            .and_then(kind_from_code)?;
                        let size = row.try_get::<i64, _>("size_bytes").ok()?;
                        Some(DatabaseSnapshotInfo {
                            created_at: created_at_from_name(&name, &prefix),
                            name,
                            kind,
                            estimated_size_bytes: u64::try_from(size).ok(),
                        })
                    })
                    .collect::<Vec<_>>())
            })
        })
        .await
    }

    async fn capture_metadata(&mut self, control: &OperationControl) -> Result<DatabaseSnapshotMetadata, DriverError> {
        self.capture_metadata_for(&self.source_database, control).await
    }

    async fn create(
        &mut self,
        name: &str,
        metadata: &DatabaseSnapshotMetadata,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        if self.read_only {
            return Err(DriverError::ReadOnly);
        }
        self.validate_object_name(name, Some(DatabaseSnapshotObjectKind::Snapshot))?;
        let metadata = Self::decode_metadata(metadata)?;
        self.acquire_mutation_lock(control).await?;
        let operation = async {
            Self::ensure_snapshot_capacity(&self.list(control).await?, 1)?;
            self.validate_metadata_roles(&metadata, control).await?;
            let source_metadata = self.capture_metadata_for(&self.source_database, control).await?;
            if Self::decode_metadata(&source_metadata)? != metadata {
                return Err(DriverError::PolicyDenied(
                    "the PostgreSQL source metadata changed before snapshot creation".into(),
                ));
            }
            self.ensure_no_sessions(&self.source_database, control).await?;
            if self.database_exists(name, control).await? {
                return Err(DriverError::PolicyDenied(
                    "the generated snapshot name already exists".into(),
                ));
            }
            self.execute(
                format!(
                    "CREATE DATABASE {} WITH TEMPLATE {}",
                    quote_identifier(name),
                    quote_identifier(&self.source_database)
                ),
                control,
                Some(dispatch),
            )
            .await?;
            self.apply_metadata(name, &metadata, control).await?;
            let actual = self.capture_metadata_for(name, control).await?;
            if Self::decode_metadata(&actual)? == metadata {
                Ok(())
            } else {
                Err(DriverError::PolicyDenied(
                    "the PostgreSQL snapshot metadata did not match the source".into(),
                ))
            }
        }
        .await;
        self.finish_mutation(operation).await
    }

    async fn stage_restore(
        &mut self,
        snapshot: &str,
        staging: &str,
        metadata: &DatabaseSnapshotMetadata,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        if self.read_only {
            return Err(DriverError::ReadOnly);
        }
        self.validate_restore_source_name(snapshot)?;
        self.validate_object_name(staging, Some(DatabaseSnapshotObjectKind::Staging))?;
        let metadata = Self::decode_metadata(metadata)?;
        self.validate_metadata_roles(&metadata, control).await?;
        self.ensure_no_sessions(snapshot, control).await?;
        if self.database_exists(staging, control).await? {
            return Err(DriverError::PolicyDenied(
                "the generated restore staging name already exists".into(),
            ));
        }
        self.execute(
            format!(
                "CREATE DATABASE {} WITH TEMPLATE {}",
                quote_identifier(staging),
                quote_identifier(snapshot)
            ),
            control,
            Some(dispatch),
        )
        .await?;
        self.apply_metadata(staging, &metadata, control).await
    }

    async fn verify_staged_restore(
        &mut self,
        staging: &str,
        metadata: &DatabaseSnapshotMetadata,
        control: &OperationControl,
    ) -> Result<(), DriverError> {
        self.validate_object_name(staging, Some(DatabaseSnapshotObjectKind::Staging))?;
        let expected = Self::decode_metadata(metadata)?;
        let actual = self.capture_metadata_for(staging, control).await?;
        let actual = Self::decode_metadata(&actual)?;
        if actual == expected {
            Ok(())
        } else {
            Err(DriverError::PolicyDenied(
                "the staged database metadata does not match the snapshot".into(),
            ))
        }
    }

    async fn preserve_live_database(
        &mut self,
        source: &str,
        safety_copy: &str,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        if self.read_only {
            return Err(DriverError::ReadOnly);
        }
        self.validate_object_name(safety_copy, Some(DatabaseSnapshotObjectKind::SafetyCopy))?;
        self.acquire_mutation_lock(control).await?;
        let operation = async {
            if source != self.source_database || self.database_exists(safety_copy, control).await? {
                return Err(DriverError::PolicyDenied(
                    "the PostgreSQL restore target changed".into(),
                ));
            }
            Self::ensure_snapshot_capacity(&self.list(control).await?, 1)?;
            self.ensure_no_sessions(source, control).await?;
            self.execute(
                format!(
                    "ALTER DATABASE {} RENAME TO {}",
                    quote_identifier(source),
                    quote_identifier(safety_copy)
                ),
                control,
                Some(dispatch),
            )
            .await
        }
        .await;
        self.finish_mutation(operation).await
    }

    async fn promote_restore(
        &mut self,
        source: &str,
        staging: &str,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        if self.read_only {
            return Err(DriverError::ReadOnly);
        }
        self.validate_object_name(staging, Some(DatabaseSnapshotObjectKind::Staging))?;
        if source != self.source_database
            || self.database_exists(source, control).await?
            || !self.database_exists(staging, control).await?
        {
            return Err(DriverError::PolicyDenied(
                "the PostgreSQL restore staging state changed".into(),
            ));
        }
        self.execute(
            format!(
                "ALTER DATABASE {} RENAME TO {}",
                quote_identifier(staging),
                quote_identifier(source)
            ),
            control,
            Some(dispatch),
        )
        .await
    }

    async fn object_exists(&mut self, name: &str, control: &OperationControl) -> Result<bool, DriverError> {
        if name != self.source_database {
            self.validate_object_name(name, None)?;
        }
        self.database_exists(name, control).await
    }

    async fn undo_live_rename(
        &mut self,
        source: &str,
        safety_copy: &str,
        control: &OperationControl,
    ) -> Result<(), DriverError> {
        if self.read_only {
            return Err(DriverError::ReadOnly);
        }
        self.validate_object_name(safety_copy, Some(DatabaseSnapshotObjectKind::SafetyCopy))?;
        if source != self.source_database
            || self.database_exists(source, control).await?
            || !self.database_exists(safety_copy, control).await?
        {
            return Err(DriverError::PolicyDenied(
                "the PostgreSQL restore target cannot be put back automatically".into(),
            ));
        }
        self.ensure_no_sessions(safety_copy, control).await?;
        self.execute(
            format!(
                "ALTER DATABASE {} RENAME TO {}",
                quote_identifier(safety_copy),
                quote_identifier(source)
            ),
            control,
            None,
        )
        .await
    }

    async fn discard(&mut self, name: &str, control: &OperationControl) -> Result<(), DriverError> {
        if self.read_only {
            return Err(DriverError::ReadOnly);
        }
        self.validate_object_name(name, None)?;
        if name == self.source_database || !self.database_exists(name, control).await? {
            return Ok(());
        }
        if !self.database_owner_authority(name, control).await? {
            return Err(DriverError::PolicyDenied(
                "the current PostgreSQL role does not own this managed snapshot".into(),
            ));
        }
        self.ensure_no_sessions(name, control).await?;
        self.execute(format!("DROP DATABASE {}", quote_identifier(name)), control, None)
            .await
    }

    async fn delete(
        &mut self,
        name: &str,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        if self.read_only {
            return Err(DriverError::ReadOnly);
        }
        self.validate_delete_target_name(name)?;
        if name == self.source_database || !self.database_exists(name, control).await? {
            return Err(DriverError::PolicyDenied(
                "the managed snapshot no longer exists".into(),
            ));
        }
        if !self.database_owner_authority(name, control).await? {
            return Err(DriverError::PolicyDenied(
                "the current PostgreSQL role does not own this managed snapshot".into(),
            ));
        }
        self.ensure_no_sessions(name, control).await?;
        self.execute(
            format!("DROP DATABASE {}", quote_identifier(name)),
            control,
            Some(dispatch),
        )
        .await
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        self.pool.close().await;
        Ok(())
    }
}

fn snapshot_identity(server_identity: String, source_database: &str) -> DatabaseSnapshotIdentity {
    DatabaseSnapshotIdentity {
        driver_id: "postgres".into(),
        server_identity,
        database_name: source_database.into(),
    }
}

fn maintenance_database(source: &str) -> &'static str {
    if source == "postgres" { "template1" } else { "postgres" }
}

fn snapshot_identity_error(error: DriverError) -> DriverError {
    match error {
        DriverError::Cancelled
        | DriverError::TimedOut
        | DriverError::Disconnected
        | DriverError::SessionEndedByServer { .. }
        | DriverError::TransactionRolledBackByServer { .. }
        | DriverError::OperationOutcomeUnknown { .. } => error,
        _ => DriverError::Unsupported(
            "PostgreSQL managed snapshots require access to the cluster system identifier".into(),
        ),
    }
}

fn kind_code(kind: DatabaseSnapshotObjectKind) -> &'static str {
    match kind {
        DatabaseSnapshotObjectKind::Snapshot => "s",
        DatabaseSnapshotObjectKind::SafetyCopy => "b",
        DatabaseSnapshotObjectKind::Staging => "r",
    }
}

fn kind_from_code(code: char) -> Option<DatabaseSnapshotObjectKind> {
    match code {
        's' => Some(DatabaseSnapshotObjectKind::Snapshot),
        'b' => Some(DatabaseSnapshotObjectKind::SafetyCopy),
        'r' => Some(DatabaseSnapshotObjectKind::Staging),
        _ => None,
    }
}

fn snapshot_or_safety_copy_kind_is_allowed(kind: Option<DatabaseSnapshotObjectKind>) -> bool {
    matches!(
        kind,
        Some(DatabaseSnapshotObjectKind::Snapshot | DatabaseSnapshotObjectKind::SafetyCopy)
    )
}

fn created_at_from_name(name: &str, prefix: &str) -> Option<String> {
    let tail = name.strip_prefix(prefix)?.get(2..)?;
    tail.get(..16).map(str::to_owned)
}

fn parse_configuration_setting(setting: String) -> Result<ConfigurationSetting, DriverError> {
    let Some((name, value)) = setting.split_once('=') else {
        return Err(DriverError::Unsupported(
            "PostgreSQL snapshot metadata contains an invalid setting".into(),
        ));
    };
    if !valid_setting(name) || value.contains('\0') {
        return Err(DriverError::Unsupported(
            "PostgreSQL snapshot metadata contains an invalid setting".into(),
        ));
    }
    Ok(ConfigurationSetting {
        name: name.into(),
        value: value.into(),
    })
}

const LIST_SETTINGS: &[&str] = &[
    "local_preload_libraries",
    "search_path",
    "session_preload_libraries",
    "shared_preload_libraries",
    "temp_tablespaces",
    "unix_socket_directories",
];

fn split_list_setting(value: &str) -> Result<Vec<String>, DriverError> {
    let invalid = || DriverError::Unsupported("PostgreSQL snapshot metadata contains an invalid list setting".into());
    let mut elements = Vec::new();
    let mut characters = value.chars().peekable();
    loop {
        while characters.next_if(|character| character.is_whitespace()).is_some() {}
        let mut element = String::new();
        if characters.next_if_eq(&'"').is_some() {
            loop {
                match characters.next().ok_or_else(invalid)? {
                    '"' if characters.next_if_eq(&'"').is_some() => element.push('"'),
                    '"' => break,
                    character => element.push(character),
                }
            }
        } else {
            while let Some(character) = characters.next_if(|character| *character != ',') {
                element.push(character);
            }
            element.truncate(element.trim_end().len());
        }
        while characters.next_if(|character| character.is_whitespace()).is_some() {}
        elements.push(element);
        match characters.next() {
            None => return Ok(elements),
            Some(',') => {}
            Some(_) => return Err(invalid()),
        }
    }
}

fn valid_setting(name: &str) -> bool {
    !name.is_empty() && !name.split('.').any(str::is_empty) && !name.chars().any(char::is_control)
}

fn quote_identifier(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn quote_setting(value: &str) -> Result<String, DriverError> {
    if !valid_setting(value) {
        return Err(DriverError::Unsupported(
            "PostgreSQL snapshot metadata contains an invalid setting".into(),
        ));
    }
    Ok(value.split('.').map(quote_identifier).collect::<Vec<_>>().join("."))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_lookup_preserves_uncertain_operation_outcomes() {
        let error = DriverError::OperationOutcomeUnknown {
            source: Box::new(DriverError::TimedOut),
        };

        assert!(matches!(
            snapshot_identity_error(error),
            DriverError::OperationOutcomeUnknown { .. }
        ));
    }

    #[test]
    fn identity_lookup_preserves_server_confirmed_idle_timeout_rollback() {
        let error = DriverError::TransactionRolledBackByServer {
            reason: "25P03: idle-in-transaction timeout".into(),
        };

        assert!(matches!(
            snapshot_identity_error(error),
            DriverError::TransactionRolledBackByServer { reason }
                if reason == "25P03: idle-in-transaction timeout"
        ));
    }

    #[test]
    fn recovery_identity_keeps_the_original_target_database_name() {
        let identity = snapshot_identity("cluster-1".into(), "orders");

        assert_eq!(identity.driver_id, "postgres");
        assert_eq!(identity.server_identity, "cluster-1");
        assert_eq!(identity.database_name, "orders");
    }

    #[test]
    fn list_settings_split_like_the_server_stores_them() {
        assert_eq!(
            split_list_setting("\"$user\", public").expect("search path"),
            vec!["$user".to_owned(), "public".to_owned()]
        );
        assert_eq!(
            split_list_setting("a, \"b,\"\"c\"").expect("quoted element"),
            vec!["a".to_owned(), "b,\"c".to_owned()]
        );
        assert_eq!(
            split_list_setting("public").expect("one element"),
            vec!["public".to_owned()]
        );
        assert!(split_list_setting("\"open").is_err());
    }

    #[test]
    fn snapshot_and_safety_copy_kinds_exclude_staging_databases() {
        assert!(snapshot_or_safety_copy_kind_is_allowed(Some(
            DatabaseSnapshotObjectKind::Snapshot
        )));
        assert!(snapshot_or_safety_copy_kind_is_allowed(Some(
            DatabaseSnapshotObjectKind::SafetyCopy
        )));
        assert!(!snapshot_or_safety_copy_kind_is_allowed(Some(
            DatabaseSnapshotObjectKind::Staging
        )));
        assert!(!snapshot_or_safety_copy_kind_is_allowed(None));
    }
}
