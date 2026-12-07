use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use bookie_core::{DatabaseSnapshotSupport, DriverError, OperationControl, check_pre_dispatch};
use bookie_policy::AdministrativeOperation;
use bookie_storage::SnapshotStore;
use uuid::Uuid;

use crate::database_service::DatabaseSnapshotMaintenance;
use crate::database_snapshots::{
    CreatedDatabaseSnapshot, DatabaseSnapshotCatalog, DatabaseSnapshotRecoveryReport, DeletedDatabaseSnapshot,
    RestoredDatabaseSnapshot, create_database_snapshot_authorized, delete_database_snapshot_authorized,
    list_database_snapshots_authorized, recover_database_snapshots_authorized, restore_database_snapshot_authorized,
    review_database_snapshot_recovery_authorized,
};
use crate::read_session::ReadSession;

use super::{ReadSessionStore, SessionId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseSnapshotJob {
    List,
    ReviewRecovery,
    Create { label: Option<String> },
    Restore { name: String },
    Delete { name: String },
    Recover,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatabaseSnapshotJobResult {
    Listed(DatabaseSnapshotCatalog),
    RecoveryReviewed(DatabaseSnapshotRecoveryReport),
    Created(CreatedDatabaseSnapshot),
    Restored(RestoredDatabaseSnapshot),
    Deleted(DeletedDatabaseSnapshot),
    Recovered,
}

impl ReadSessionStore {
    pub async fn review_saved_snapshot_recovery(
        &self,
        id: uuid::Uuid,
        cancellation: &tokio_util::sync::CancellationToken,
        review_timeout: Duration,
    ) -> Result<DatabaseSnapshotRecoveryReport, super::ReadSessionStoreError> {
        let saved = crate::read_session::saved_connection(id)
            .await?
            .ok_or(super::ReadSessionStoreError::ConnectionNotFound(id))?;
        let store = SnapshotStore::open_default().map_err(snapshot_storage_error)?;
        let principal = bookie_policy::Principal::human_gui();
        let environment = self.database.ssh_environment_for_connection(&saved, principal.clone());
        let candidate = crate::connection_service::open_saved_snapshot_recovery_candidate(
            self.registry.clone(),
            saved,
            environment,
            cancellation.clone(),
        )
        .await
        .map_err(|failure| {
            let message = crate::driver_failure_message::open_failure_message(&failure);
            super::ReadSessionStoreError::Open { failure, message }
        })?;
        let control = OperationControl::new(cancellation.clone(), Some(tokio::time::Instant::now() + review_timeout));
        let guard = match self.database.candidate_guard_factory().guard(
            candidate.connection.clone(),
            &candidate.metadata,
            principal,
        ) {
            Ok(guard) => guard,
            Err(failure) => {
                let message = crate::driver_failure_message::open_failure_message(&failure);
                return match candidate.close().await {
                    Ok(()) => Err(super::ReadSessionStoreError::Open { failure, message }),
                    Err(error) => Err(super::ReadSessionStoreError::Snapshot(error)),
                };
            }
        };
        let target_database = candidate.target_database.clone();
        let store_result = review_snapshot_recovery_candidate(&guard, target_database, store, &control).await;
        drop(guard);
        let close = candidate.close().await;
        combine_close(store_result, close).map_err(super::ReadSessionStoreError::Snapshot)
    }

    pub async fn run_database_snapshot_job(
        &self,
        id: SessionId,
        job: DatabaseSnapshotJob,
        control: &OperationControl,
    ) -> Result<DatabaseSnapshotJobResult, DriverError> {
        let session = self.get(id).ok_or(DriverError::Disconnected)?;
        let driver = self
            .registry
            .get(&session.driver_id)
            .ok_or_else(|| DriverError::Unsupported("the database driver is not available".into()))?;
        if driver.snapshot_support() == DatabaseSnapshotSupport::Unsupported {
            return Err(DriverError::Unsupported("managed database snapshots".into()));
        }
        match job {
            DatabaseSnapshotJob::List => self.list_snapshots(session, control).await,
            DatabaseSnapshotJob::ReviewRecovery => self.review_snapshot_recovery(session, control).await,
            DatabaseSnapshotJob::Create { label } => self.create_snapshot(id, session, label, control).await,
            DatabaseSnapshotJob::Restore { name } => {
                self.restore_snapshot(id, session, Some(name), control)
                    .await
                    .map(|restored| {
                        restored.map_or(
                            DatabaseSnapshotJobResult::Recovered,
                            DatabaseSnapshotJobResult::Restored,
                        )
                    })
            }
            DatabaseSnapshotJob::Recover => self
                .restore_snapshot(id, session, None, control)
                .await
                .map(|_| DatabaseSnapshotJobResult::Recovered),
            DatabaseSnapshotJob::Delete { name } => self.delete_snapshot(session, name, control).await,
        }
    }

    async fn review_snapshot_recovery(
        &self,
        session: Arc<ReadSession>,
        control: &OperationControl,
    ) -> Result<DatabaseSnapshotJobResult, DriverError> {
        let guard = session.guard().map_err(|_| DriverError::Disconnected)?;
        let store = SnapshotStore::open_default().map_err(snapshot_storage_error)?;
        let operation_control = control.clone();
        let dispatched = Arc::new(AtomicBool::new(false));
        let report = guard
            .run_administrative_with_connection(
                AdministrativeOperation::SnapshotRecover,
                control,
                dispatched,
                move |connection| {
                    Box::pin(async move {
                        let mut backend = connection.open_database_snapshot_session(&operation_control).await?;
                        let review =
                            review_database_snapshot_recovery_authorized(&mut *backend, &store, &operation_control)
                                .await;
                        let close = backend.close().await;
                        combine_close(review, close)
                    }) as Pin<Box<dyn Future<Output = Result<_, DriverError>> + Send + '_>>
                },
            )
            .await?;
        Ok(DatabaseSnapshotJobResult::RecoveryReviewed(report))
    }

    async fn list_snapshots(
        &self,
        session: Arc<ReadSession>,
        control: &OperationControl,
    ) -> Result<DatabaseSnapshotJobResult, DriverError> {
        let guard = session.guard().map_err(|_| DriverError::Disconnected)?;
        let store = SnapshotStore::open_default().map_err(snapshot_storage_error)?;
        let admin_control = control.clone();
        let operation_control = control.clone();
        let dispatched = Arc::new(AtomicBool::new(false));
        let result = guard
            .run_administrative_with_connection(
                AdministrativeOperation::SnapshotList,
                &admin_control,
                dispatched,
                move |connection| {
                    Box::pin(async move {
                        let mut backend = connection.open_database_snapshot_session(&operation_control).await?;
                        let listing =
                            list_database_snapshots_authorized(&mut *backend, &store, &operation_control).await;
                        let close = backend.close().await;
                        combine_close(listing, close)
                    }) as Pin<Box<dyn Future<Output = Result<_, DriverError>> + Send + '_>>
                },
            )
            .await?;
        Ok(DatabaseSnapshotJobResult::Listed(result))
    }

    async fn create_snapshot(
        &self,
        id: SessionId,
        session: Arc<ReadSession>,
        label: Option<String>,
        control: &OperationControl,
    ) -> Result<DatabaseSnapshotJobResult, DriverError> {
        let (connection_id, writable) = session.backup_identity();
        if !writable
            || self
                .database
                .metadata(connection_id)
                .is_some_and(|metadata| metadata.read_only)
        {
            return Err(DriverError::ReadOnly);
        }
        let guard = session.guard().map_err(|_| DriverError::Disconnected)?;
        let store = SnapshotStore::open_default().map_err(snapshot_storage_error)?;
        let database = Arc::clone(&self.database);
        let sessions = Arc::clone(&self.sessions);
        let operation_control = control.clone();
        let policy_dispatched = Arc::new(AtomicBool::new(false));
        let created = guard
            .run_administrative_with_connection(
                AdministrativeOperation::SnapshotCreate,
                control,
                policy_dispatched.clone(),
                move |connection| {
                    Box::pin(async move {
                        let maintenance = database.begin_snapshot_maintenance(connection_id)?;
                        let backend = connection.open_database_snapshot_session(&operation_control).await?;
                        if let Err(error) = check_pre_dispatch(&operation_control) {
                            let _ = backend.close().await;
                            return Err(error);
                        }
                        create_with_reconnect(
                            SnapshotReconnect {
                                session_id: id,
                                session,
                                sessions,
                                maintenance,
                                backend,
                                store,
                                control: operation_control,
                                policy_dispatched,
                            },
                            label,
                        )
                        .await
                    }) as Pin<Box<dyn Future<Output = Result<_, DriverError>> + Send + '_>>
                },
            )
            .await?;
        Ok(DatabaseSnapshotJobResult::Created(created))
    }

    async fn restore_snapshot(
        &self,
        id: SessionId,
        session: Arc<ReadSession>,
        name: Option<String>,
        control: &OperationControl,
    ) -> Result<Option<RestoredDatabaseSnapshot>, DriverError> {
        let (connection_id, writable) = session.backup_identity();
        if !writable
            || self
                .database
                .metadata(connection_id)
                .is_some_and(|metadata| metadata.read_only)
        {
            return Err(DriverError::ReadOnly);
        }
        let guard = session.guard().map_err(|_| DriverError::Disconnected)?;
        let store = SnapshotStore::open_default().map_err(snapshot_storage_error)?;
        let database = Arc::clone(&self.database);
        let sessions = Arc::clone(&self.sessions);
        let operation_control = control.clone();
        let policy_dispatched = Arc::new(AtomicBool::new(false));
        let restored = guard
            .run_administrative_with_connection(
                AdministrativeOperation::SnapshotRestore,
                control,
                policy_dispatched.clone(),
                move |connection| {
                    Box::pin(async move {
                        let maintenance = database.begin_snapshot_maintenance(connection_id)?;
                        let backend = connection.open_database_snapshot_session(&operation_control).await?;
                        if let Err(error) = check_pre_dispatch(&operation_control) {
                            let _ = backend.close().await;
                            return Err(error);
                        }
                        restore_with_reconnect(
                            SnapshotReconnect {
                                session_id: id,
                                session,
                                sessions,
                                maintenance,
                                backend,
                                store,
                                control: operation_control,
                                policy_dispatched,
                            },
                            name.as_deref(),
                        )
                        .await
                    }) as Pin<Box<dyn Future<Output = Result<_, DriverError>> + Send + '_>>
                },
            )
            .await?;
        Ok(restored)
    }

    async fn delete_snapshot(
        &self,
        session: Arc<ReadSession>,
        name: String,
        control: &OperationControl,
    ) -> Result<DatabaseSnapshotJobResult, DriverError> {
        let (connection_id, writable) = session.backup_identity();
        if !writable
            || self
                .database
                .metadata(connection_id)
                .is_some_and(|metadata| metadata.read_only)
        {
            return Err(DriverError::ReadOnly);
        }
        let guard = session.guard().map_err(|_| DriverError::Disconnected)?;
        let store = SnapshotStore::open_default().map_err(snapshot_storage_error)?;
        let operation_control = control.clone();
        let policy_dispatched = Arc::new(AtomicBool::new(false));
        let deleted = guard
            .run_administrative_with_connection(
                AdministrativeOperation::SnapshotDelete,
                control,
                policy_dispatched.clone(),
                move |connection| {
                    Box::pin(async move {
                        let mut backend = connection.open_database_snapshot_session(&operation_control).await?;
                        let deletion = delete_database_snapshot_authorized(
                            &mut *backend,
                            &store,
                            &name,
                            &operation_control,
                            policy_dispatched,
                        )
                        .await;
                        let close = backend.close().await;
                        combine_close(deletion, close)
                    }) as Pin<Box<dyn Future<Output = Result<_, DriverError>> + Send + '_>>
                },
            )
            .await?;
        Ok(DatabaseSnapshotJobResult::Deleted(deleted))
    }
}

async fn review_snapshot_recovery_candidate(
    guard: &bookie_policy::PolicyGuard,
    target_database: String,
    store: SnapshotStore,
    control: &OperationControl,
) -> Result<DatabaseSnapshotRecoveryReport, DriverError> {
    let operation_control = control.clone();
    let dispatched = Arc::new(AtomicBool::new(false));
    guard
        .run_administrative_with_connection(
            AdministrativeOperation::SnapshotRecover,
            control,
            dispatched,
            move |connection| {
                Box::pin(async move {
                    let mut backend = connection
                        .open_database_snapshot_recovery_session(&target_database, &operation_control)
                        .await?;
                    let review =
                        review_database_snapshot_recovery_authorized(&mut *backend, &store, &operation_control).await;
                    let close = backend.close().await;
                    combine_close(review, close)
                }) as Pin<Box<dyn Future<Output = Result<_, DriverError>> + Send + '_>>
            },
        )
        .await
}

struct SnapshotReconnect<'service> {
    session_id: SessionId,
    session: Arc<ReadSession>,
    sessions: Arc<std::sync::RwLock<std::collections::HashMap<SessionId, Arc<ReadSession>>>>,
    maintenance: DatabaseSnapshotMaintenance<'service>,
    backend: Box<dyn bookie_core::DatabaseSnapshotSession>,
    store: SnapshotStore,
    control: OperationControl,
    policy_dispatched: Arc<AtomicBool>,
}

async fn create_with_reconnect(
    mut reconnect: SnapshotReconnect<'_>,
    label: Option<String>,
) -> Result<CreatedDatabaseSnapshot, DriverError> {
    let closed = reconnect.maintenance.close_connection().await;
    let operation = match closed {
        Ok(()) => {
            create_database_snapshot_authorized(
                &mut *reconnect.backend,
                &reconnect.store,
                label,
                &reconnect.control,
                Arc::clone(&reconnect.policy_dispatched),
            )
            .await
        }
        Err(error) => Err(error),
    };
    let close_backend = reconnect.backend.close().await;
    let cleanup = OperationControl::with_timeout(Duration::from_secs(30));
    let uncertain = operation.is_err() && reconnect.policy_dispatched.load(std::sync::atomic::Ordering::Acquire);
    let generation = reconnect.maintenance.reconnect(&cleanup, uncertain).await;
    let generation = generation.and_then(|generation| {
        replace_snapshot_generation(
            &reconnect.sessions,
            reconnect.session_id,
            &reconnect.session,
            generation,
        )
        .map(|()| generation)
    });
    combine_snapshot_finish(operation, close_backend, generation)
}

async fn restore_with_reconnect(
    mut reconnect: SnapshotReconnect<'_>,
    name: Option<&str>,
) -> Result<Option<RestoredDatabaseSnapshot>, DriverError> {
    let closed = reconnect.maintenance.close_connection().await;
    let operation = match (closed, name) {
        (Ok(()), Some(name)) => restore_database_snapshot_authorized(
            &mut *reconnect.backend,
            &reconnect.store,
            name,
            &reconnect.control,
            Arc::clone(&reconnect.policy_dispatched),
        )
        .await
        .map(Some),
        (Ok(()), None) => {
            reconnect
                .policy_dispatched
                .store(true, std::sync::atomic::Ordering::Release);
            recover_database_snapshots_authorized(&mut *reconnect.backend, &reconnect.store, &reconnect.control)
                .await
                .map(|()| None)
        }
        (Err(error), _) => Err(error),
    };
    let close_backend = reconnect.backend.close().await;
    let cleanup = OperationControl::with_timeout(Duration::from_secs(30));
    let uncertain = operation.is_err() && reconnect.policy_dispatched.load(std::sync::atomic::Ordering::Acquire);
    let generation = reconnect.maintenance.reconnect(&cleanup, uncertain).await;
    let generation = match generation {
        Ok(generation) => replace_snapshot_generation_after_restore(
            &reconnect.sessions,
            reconnect.session_id,
            &reconnect.session,
            generation,
            &cleanup,
        )
        .await
        .map(|()| generation),
        Err(error) => Err(error),
    };
    combine_snapshot_finish(operation, close_backend, generation)
}

async fn replace_snapshot_generation_after_restore(
    sessions: &std::sync::RwLock<std::collections::HashMap<SessionId, Arc<ReadSession>>>,
    id: SessionId,
    previous: &Arc<ReadSession>,
    generation: Uuid,
    control: &OperationControl,
) -> Result<(), DriverError> {
    let mut replacement = previous.with_generation(generation);
    let refresh_error = replacement.refresh_catalog(control).await.err();
    if refresh_error.is_some() {
        replacement.invalidate_catalog();
    }
    {
        let mut sessions = sessions.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = sessions.get_mut(&id).ok_or(DriverError::Disconnected)?;
        if !Arc::ptr_eq(current, previous) {
            return Err(DriverError::PolicyDenied(
                "the active read session changed during database snapshot maintenance".into(),
            ));
        }
        *current = Arc::new(replacement);
    }
    refresh_error.map_or(Ok(()), |error| {
        Err(DriverError::Internal(format!(
            "the database restored, but its catalog refresh failed: {error}"
        )))
    })
}

fn replace_snapshot_generation(
    sessions: &std::sync::RwLock<std::collections::HashMap<SessionId, Arc<ReadSession>>>,
    id: SessionId,
    previous: &Arc<ReadSession>,
    generation: Uuid,
) -> Result<(), DriverError> {
    let mut sessions = sessions.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    let current = sessions.get_mut(&id).ok_or(DriverError::Disconnected)?;
    if !Arc::ptr_eq(current, previous) {
        return Err(DriverError::PolicyDenied(
            "the active read session changed during database snapshot maintenance".into(),
        ));
    }
    *current = Arc::new(previous.with_generation(generation));
    Ok(())
}

fn combine_close<T>(operation: Result<T, DriverError>, close: Result<(), DriverError>) -> Result<T, DriverError> {
    match (operation, close) {
        (Err(error), _) => Err(error),
        (Ok(_), Err(error)) => Err(error),
        (Ok(value), Ok(())) => Ok(value),
    }
}

fn combine_snapshot_finish<T>(
    operation: Result<T, DriverError>,
    close: Result<(), DriverError>,
    reconnect: Result<Uuid, DriverError>,
) -> Result<T, DriverError> {
    match (operation, close, reconnect) {
        (Err(operation), _, Err(reconnect)) => Err(DriverError::Internal(format!(
            "snapshot operation failed: {operation}; reconnect also failed: {reconnect}"
        ))),
        (Err(operation), _, _) => Err(operation),
        (Ok(_), Err(close), Err(reconnect)) => Err(DriverError::Internal(format!(
            "snapshot backend close failed: {close}; reconnect also failed: {reconnect}"
        ))),
        (Ok(_), Err(close), _) => Err(close),
        (Ok(_), _, Err(reconnect)) => Err(reconnect),
        (Ok(value), Ok(()), Ok(_)) => Ok(value),
    }
}

fn snapshot_storage_error(error: bookie_storage::StorageError) -> DriverError {
    DriverError::Internal(format!("database snapshot metadata could not be opened: {error}"))
}
