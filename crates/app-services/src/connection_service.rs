pub use crate::reconnect::{is_permanent_failure, was_cancelled};
use std::sync::Arc;

use bookie_core::{ConnectOptions, Connection, DriverRegistry};
use bookie_storage::SavedConnection;
use bookie_transport::{SshEnvironment, SshRoute, Tunnel};
use uuid::Uuid;

use super::database_service::{CandidateGuardFactory, ConnectionMetadata, DatabaseService, ReconnectParams};
use super::open_failure::OpenFailure;

/// A connection that has authenticated and completed its initial metadata
/// query, but has not replaced the active application connection yet.
/// Keeping preparation separate from activation makes failed switches leave
/// the existing workspace and connection untouched.
pub struct PreparedConnection {
    pub tables: Vec<bookie_core::TableInfo>,
    pub catalog_truncated: bool,
    pub views: Vec<bookie_core::TableInfo>,
    pub driver_id: String,
    id: uuid::Uuid,
    metadata: ConnectionMetadata,
    connection: Arc<dyn Connection>,
    tunnel: Option<Tunnel>,
    read_only: bool,
    params: ReconnectParams,
    dial: Option<crate::dial_identity::DialIdentity>,
}

impl std::fmt::Debug for PreparedConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedConnection")
            .field("id", &self.id)
            .field("driver_id", &self.driver_id)
            .field("table_count", &self.tables.len())
            .field("view_count", &self.views.len())
            .finish_non_exhaustive()
    }
}

pub struct ActivatedConnection {
    pub id: Uuid,
    pub tables: Vec<bookie_core::TableInfo>,
    pub catalog_truncated: bool,
    pub views: Vec<bookie_core::TableInfo>,
    pub driver_id: String,
    pub database: String,
}

pub struct SnapshotRecoveryCandidate {
    pub target_database: String,
    pub metadata: ConnectionMetadata,
    pub connection: Arc<dyn Connection>,
    tunnel: Option<Tunnel>,
}

impl SnapshotRecoveryCandidate {
    pub async fn close(self) -> Result<(), bookie_core::DriverError> {
        let result = self.connection.close_shared().await;
        drop(self.tunnel);
        result
    }
}

impl PreparedConnection {
    /// The saved connection this would activate, so a caller can check
    /// `DatabaseService::is_active(id)` before committing to
    /// the switch -- tearing down whatever it currently owns only after
    /// confirming the target isn't already open in another window.
    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn new(
        tables: Vec<bookie_core::TableInfo>,
        views: Vec<bookie_core::TableInfo>,
        driver_id: String,
        metadata: ConnectionMetadata,
        connection: Arc<dyn Connection>,
        tunnel: Option<Tunnel>,
        params: ReconnectParams,
    ) -> Self {
        Self {
            tables,
            catalog_truncated: false,
            views,
            driver_id,
            id: metadata.id,
            read_only: metadata.read_only,
            metadata,
            connection,
            tunnel,
            params,
            dial: None,
        }
    }

    pub fn with_dial_identity(mut self, dial: crate::dial_identity::DialIdentity) -> Self {
        self.dial = Some(dial);
        self
    }

    pub fn dial_identity(&self) -> Option<&crate::dial_identity::DialIdentity> {
        self.dial.as_ref()
    }

    /// Returns `None` without changing anything when `id` is already active
    /// in another window; the caller should show that error and leave
    /// whatever it currently owns untouched. Callers that must guarantee
    /// success should check [`Self::id`] against
    /// `DatabaseService::is_active` before committing to the
    /// switch (tearing down a previous connection, clearing tabs) so a
    /// refusal here never needs to be rolled back.
    pub fn activate(self, database: &DatabaseService) -> Option<ActivatedConnection> {
        self.activate_with_generation(database).map(|(activated, _)| activated)
    }

    pub(crate) fn activate_with_generation(self, database: &DatabaseService) -> Option<(ActivatedConnection, Uuid)> {
        let id = self.id;
        let database_name = self.params.opts.database.clone();
        let generation = database.activate_shared(
            id,
            self.metadata,
            self.connection,
            self.tunnel,
            self.read_only,
            self.params,
        )?;
        Some((
            ActivatedConnection {
                id,
                tables: self.tables,
                catalog_truncated: self.catalog_truncated,
                views: self.views,
                driver_id: self.driver_id,
                database: database_name,
            },
            generation,
        ))
    }
}

pub async fn open_saved(
    registry: Arc<DriverRegistry>,
    saved: SavedConnection,
    hidden_schemas: Vec<String>,
    timeout_secs: u32,
    ssh_environment: SshEnvironment,
    cancellation: tokio_util::sync::CancellationToken,
    guard_factory: CandidateGuardFactory,
) -> Result<PreparedConnection, OpenFailure> {
    let driver = registry
        .get(&saved.driver_id)
        .ok_or_else(|| OpenFailure::Other(format!("driver {} not registered", saved.driver_id)))?;
    let id = saved.id;
    let environment = saved.environment;
    let read_only = saved.read_only;

    let ssh_hops = bookie_transport::saved_ssh_route(&saved)
        .await
        .map_err(OpenFailure::from)?;
    let mut opts = bookie_transport::connect_options_for(&saved)
        .await
        .map_err(OpenFailure::from)?;
    opts.application_name = Some("BookiE".into());

    let (conn, tunnel) = bookie_transport::establish_with_cancellation(
        &*driver,
        opts.clone(),
        ssh_hops.clone(),
        &ssh_environment,
        cancellation.clone(),
    )
    .await
    .map_err(OpenFailure::from)?;
    let connection: Arc<dyn Connection> = Arc::from(conn);
    let metadata = ConnectionMetadata {
        id,
        name: saved.name.clone(),
        driver_id: saved.driver_id.clone(),
        environment,
        read_only,
        server_version: None,
        query_timeout_secs: saved.query_timeout_secs,
    };
    let guarded = guard_factory.guard(connection.clone(), &metadata, bookie_policy::Principal::human_gui())?;
    let control = crate::operation_control::bounded_with(timeout_secs, cancellation);
    let server_version = match guarded.server_version_controlled(&control).await {
        Ok(version) => version,
        Err(
            error @ (bookie_core::DriverError::PolicyDenied(_)
            | bookie_core::DriverError::Cancelled
            | bookie_core::DriverError::TimedOut
            | bookie_core::DriverError::OperationOutcomeUnknown { .. }),
        ) => return Err(OpenFailure::from_driver(&error)),
        Err(_) => None,
    };
    let tables = guarded
        .list_tables_excluding_bounded_controlled(&hidden_schemas, &control)
        .await
        .map_err(|error| OpenFailure::from_driver(&error))?;
    let views = guarded
        .list_views_excluding_bounded_controlled(&hidden_schemas, &control)
        .await
        .map_err(|error| OpenFailure::from_driver(&error))?;
    let metadata = ConnectionMetadata {
        server_version,
        ..metadata
    };
    let dial = crate::dial_identity::DialIdentity::new(&saved, &opts.password);
    let params = ReconnectParams {
        driver,
        opts,
        ssh: ssh_hops,
        environment: ssh_environment,
    };
    Ok({
        let mut prepared = PreparedConnection::new(
            tables.items,
            views.items,
            saved.driver_id,
            metadata,
            connection,
            tunnel,
            params,
        )
        .with_dial_identity(dial);
        prepared.catalog_truncated = tables.truncated || views.truncated;
        prepared
    })
}

pub async fn open_saved_snapshot_recovery_candidate(
    registry: Arc<DriverRegistry>,
    saved: SavedConnection,
    ssh_environment: SshEnvironment,
    cancellation: tokio_util::sync::CancellationToken,
) -> Result<SnapshotRecoveryCandidate, OpenFailure> {
    let driver = registry
        .get(&saved.driver_id)
        .ok_or_else(|| OpenFailure::Other(format!("driver {} not registered", saved.driver_id)))?;
    if driver.snapshot_support() == bookie_core::DatabaseSnapshotSupport::Unsupported {
        return Err(OpenFailure::Other(
            "managed database snapshots are not supported".into(),
        ));
    }

    let ssh_hops = bookie_transport::saved_ssh_route(&saved)
        .await
        .map_err(OpenFailure::from)?;
    let mut opts = bookie_transport::connect_options_for(&saved)
        .await
        .map_err(OpenFailure::from)?;
    let target_database = opts.database.clone();
    let maintenance_database = driver
        .snapshot_recovery_maintenance_database(&target_database)
        .ok_or_else(|| OpenFailure::Other("snapshot recovery is not supported for this connection".into()))?;
    opts.database = maintenance_database.into();
    opts.read_only = true;
    opts.application_name = Some("BookiE snapshot recovery".into());

    let (connection, tunnel) =
        bookie_transport::establish_with_cancellation(driver.as_ref(), opts, ssh_hops, &ssh_environment, cancellation)
            .await
            .map_err(OpenFailure::from)?;
    let metadata = ConnectionMetadata {
        id: saved.id,
        name: saved.name,
        driver_id: saved.driver_id,
        environment: saved.environment,
        read_only: true,
        server_version: None,
        query_timeout_secs: saved.query_timeout_secs,
    };
    Ok(SnapshotRecoveryCandidate {
        target_database,
        metadata,
        connection: Arc::from(connection),
        tunnel,
    })
}

pub struct EstablishFailure {
    pub error: OpenFailure,
    pub permanent: bool,
}

pub async fn establish_classified_with_cancellation(
    driver: &dyn bookie_core::DatabaseDriver,
    opts: ConnectOptions,
    ssh: Option<SshRoute>,
    environment: &SshEnvironment,
    cancellation: tokio_util::sync::CancellationToken,
) -> Result<(Box<dyn Connection>, Option<Tunnel>), EstablishFailure> {
    bookie_transport::establish_with_cancellation(driver, opts, ssh, environment, cancellation)
        .await
        .map_err(|error| EstablishFailure {
            permanent: is_permanent_failure(&error),
            error: OpenFailure::from(error),
        })
}
