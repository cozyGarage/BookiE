use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bookie_core::{
    DatabaseSnapshotDispatch, DatabaseSnapshotInfo, DatabaseSnapshotMetadata, DatabaseSnapshotObjectKind,
    DatabaseSnapshotPreflight, DatabaseSnapshotRestoreMode, DatabaseSnapshotSession, DriverError, OperationControl,
};
pub use bookie_storage::{DatabaseSnapshotIntent, SnapshotIntentOperation, SnapshotRecoveryPhase};
use bookie_storage::{MAX_SNAPSHOTS_PER_DATABASE, SnapshotCatalog, SnapshotStore, StoredDatabaseSnapshot};
use chrono::Utc;
use uuid::Uuid;

#[path = "database_snapshot_recovery.rs"]
mod recovery;
type StoredIntent = DatabaseSnapshotIntent;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseSnapshotCatalog {
    pub local: SnapshotCatalog,
    pub server_objects: Vec<DatabaseSnapshotInfo>,
    pub preflight: DatabaseSnapshotPreflight,
    pub restore_mode: DatabaseSnapshotRestoreMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedDatabaseSnapshot {
    pub record: StoredDatabaseSnapshot,
    pub preflight: DatabaseSnapshotPreflight,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredDatabaseSnapshot {
    pub snapshot_name: String,
    pub safety_copy: Option<StoredDatabaseSnapshot>,
    pub preflight: DatabaseSnapshotPreflight,
    pub restore_mode: DatabaseSnapshotRestoreMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeletedDatabaseSnapshot {
    pub object: DatabaseSnapshotInfo,
    pub local_record: Option<StoredDatabaseSnapshot>,
    pub preflight: DatabaseSnapshotPreflight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotRecoveryResolution {
    ClearedBeforeDispatch,
    RecordedCreatedSnapshot,
    RecordedDeletedSnapshot,
    RecordedRestoredSnapshot,
    NeedsManualReview,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRecoveryItem {
    pub intent: bookie_storage::DatabaseSnapshotIntent,
    pub server_objects: Vec<DatabaseSnapshotInfo>,
    pub resolution: SnapshotRecoveryResolution,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DatabaseSnapshotRecoveryReport {
    pub items: Vec<SnapshotRecoveryItem>,
}

pub async fn list_database_snapshots_authorized(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    control: &OperationControl,
) -> Result<DatabaseSnapshotCatalog, DriverError> {
    let identity = session.identity().clone();
    let preflight = session.preflight(control).await?;
    let server_objects = session.list(control).await?;
    let local = local_catalog_for_identity(store.catalog().await.map_err(storage_error)?, &identity);
    Ok(DatabaseSnapshotCatalog {
        local,
        server_objects,
        preflight,
        restore_mode: session.restore_mode(),
    })
}

pub async fn recover_database_snapshots_authorized(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    control: &OperationControl,
) -> Result<(), DriverError> {
    recovery::recover_unfinished(session, store, control).await
}

pub async fn review_database_snapshot_recovery_authorized(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    control: &OperationControl,
) -> Result<DatabaseSnapshotRecoveryReport, DriverError> {
    let identity = session.identity().clone();
    let server_objects = session.list(control).await?;
    let local = store.catalog().await.map_err(storage_error)?;
    let mut items = Vec::new();
    for intent in local.intents.into_iter().filter(|intent| intent.identity == identity) {
        let names = [
            Some(intent.snapshot_name.as_str()),
            intent.staging_name.as_deref(),
            intent.safety_copy_name.as_deref(),
        ];
        let observed: Vec<_> = server_objects
            .iter()
            .filter(|object| names.contains(&Some(object.name.as_str())))
            .cloned()
            .collect();
        let resolution = match (intent.operation, intent.phase) {
            (_, SnapshotRecoveryPhase::IntentWritten) => {
                store
                    .abandon_before_dispatch(&identity, intent.id)
                    .await
                    .map_err(storage_error)?;
                SnapshotRecoveryResolution::ClearedBeforeDispatch
            }
            (SnapshotIntentOperation::Create, SnapshotRecoveryPhase::SnapshotCreated) => {
                let record = intent.metadata.clone().and_then(|metadata| {
                    server_objects
                        .iter()
                        .find(|object| {
                            object.name == intent.snapshot_name && object.kind == DatabaseSnapshotObjectKind::Snapshot
                        })
                        .cloned()
                        .map(|object| snapshot_record(&identity, object, intent.label.clone(), metadata))
                });
                if let Some(record) = record {
                    store
                        .complete_create(&identity, intent.id, record)
                        .await
                        .map_err(storage_error)?;
                    SnapshotRecoveryResolution::RecordedCreatedSnapshot
                } else {
                    SnapshotRecoveryResolution::NeedsManualReview
                }
            }
            (SnapshotIntentOperation::Delete, SnapshotRecoveryPhase::ServerObjectDeleted)
                if !server_objects.iter().any(|object| object.name == intent.snapshot_name) =>
            {
                store
                    .complete_delete(&identity, intent.id)
                    .await
                    .map_err(storage_error)?;
                SnapshotRecoveryResolution::RecordedDeletedSnapshot
            }
            (SnapshotIntentOperation::Restore, SnapshotRecoveryPhase::NativeRestoreCompleted)
                if intent.staging_name.is_none() && intent.safety_copy_name.is_none() =>
            {
                store
                    .complete_restore(&identity, intent.id, None)
                    .await
                    .map_err(storage_error)?;
                SnapshotRecoveryResolution::RecordedRestoredSnapshot
            }
            (SnapshotIntentOperation::Restore, SnapshotRecoveryPhase::TargetPromoted) => {
                let staging_absent = intent
                    .staging_name
                    .as_deref()
                    .is_some_and(|staging| !server_objects.iter().any(|object| object.name == staging));
                let safety_copy = intent.safety_copy_name.as_deref().and_then(|name| {
                    server_objects
                        .iter()
                        .find(|object| object.name == name && object.kind == DatabaseSnapshotObjectKind::SafetyCopy)
                        .cloned()
                });
                let actual_metadata = if staging_absent && safety_copy.is_some() {
                    session.capture_metadata(control).await.ok()
                } else {
                    None
                };
                let safety_record = match (
                    actual_metadata.as_ref(),
                    intent.metadata.as_ref(),
                    safety_copy,
                    intent.safety_metadata.clone(),
                ) {
                    (Some(actual), Some(expected), Some(info), Some(metadata)) if actual == expected => {
                        Some(snapshot_record(&identity, info, None, metadata))
                    }
                    _ => None,
                };
                if let Some(record) = safety_record {
                    store
                        .complete_restore(&identity, intent.id, Some(record))
                        .await
                        .map_err(storage_error)?;
                    SnapshotRecoveryResolution::RecordedRestoredSnapshot
                } else {
                    SnapshotRecoveryResolution::NeedsManualReview
                }
            }
            _ => SnapshotRecoveryResolution::NeedsManualReview,
        };
        items.push(SnapshotRecoveryItem {
            intent,
            server_objects: observed,
            resolution,
        });
    }
    Ok(DatabaseSnapshotRecoveryReport { items })
}

pub async fn create_database_snapshot_authorized(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    label: Option<String>,
    control: &OperationControl,
    policy_dispatched: Arc<AtomicBool>,
) -> Result<CreatedDatabaseSnapshot, DriverError> {
    create_with_intent(session, store, label, control, policy_dispatched).await
}

async fn create_with_intent(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    label: Option<String>,
    control: &OperationControl,
    policy_dispatched: Arc<AtomicBool>,
) -> Result<CreatedDatabaseSnapshot, DriverError> {
    let identity = session.identity().clone();
    let preflight = session.preflight(control).await?;
    require_capability(preflight.can_create, &preflight.unavailable_reasons)?;
    ensure_snapshot_capacity(&session.list(control).await?, 1)?;
    let metadata = session.capture_metadata(control).await?;
    let id = Uuid::new_v4();
    let created_at = Utc::now();
    let name = session.generated_name(DatabaseSnapshotObjectKind::Snapshot, id, created_at)?;
    let intent = create_intent(identity.clone(), id, name.clone(), label.clone(), metadata.clone());
    store.begin_intent(intent).await.map_err(storage_error)?;
    let dispatch = StoreDispatch::new(
        store.clone(),
        identity.clone(),
        id,
        SnapshotRecoveryPhase::CreateDispatched,
        policy_dispatched,
    );
    let result = create_object(
        session,
        store,
        CreateSnapshotPlan {
            identity: &identity,
            id,
            name,
            label,
            metadata,
        },
        control,
        &dispatch,
    )
    .await;
    let record = match result {
        Ok(record) => record,
        Err(error) if dispatch.is_dispatched() => {
            return recovery::recover_after_failure(session, store, id, error).await;
        }
        Err(error) => {
            store
                .abandon_before_dispatch(&identity, id)
                .await
                .map_err(storage_error)?;
            return Err(error);
        }
    };
    Ok(CreatedDatabaseSnapshot { record, preflight })
}

pub async fn restore_database_snapshot_authorized(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    name: &str,
    control: &OperationControl,
    policy_dispatched: Arc<AtomicBool>,
) -> Result<RestoredDatabaseSnapshot, DriverError> {
    let identity = session.identity().clone();
    let restore_mode = session.restore_mode();
    let preflight = session.preflight(control).await?;
    require_capability(preflight.can_restore, &preflight.unavailable_reasons)?;
    let catalog = store.catalog().await.map_err(storage_error)?;
    let record = find_local_record(&catalog, &identity, name)?;
    if record.kind == DatabaseSnapshotObjectKind::Staging {
        return Err(DriverError::PolicyDenied(
            "a restore staging database cannot be selected as a snapshot".into(),
        ));
    }
    let server_objects = session.list(control).await?;
    if !server_objects
        .iter()
        .any(|object| object.name == record.name && object.kind == record.kind)
    {
        return Err(DriverError::PolicyDenied(
            "the selected managed snapshot is no longer available on the server".into(),
        ));
    }
    if restore_mode == DatabaseSnapshotRestoreMode::NativeDestructive {
        if record.kind != DatabaseSnapshotObjectKind::Snapshot {
            return Err(DriverError::PolicyDenied(
                "the native database restore can use only a server snapshot, not a BookiE safety copy".into(),
            ));
        }
        return restore_native_snapshot(session, store, record, preflight, control, policy_dispatched).await;
    }
    ensure_snapshot_capacity(&server_objects, 1)?;
    let safety_metadata = session.capture_metadata(control).await?;
    let id = Uuid::new_v4();
    let created_at = Utc::now();
    let staging_name = session.generated_name(DatabaseSnapshotObjectKind::Staging, id, created_at)?;
    let safety_copy_name = session.generated_name(DatabaseSnapshotObjectKind::SafetyCopy, id, created_at)?;
    let intent = restore_intent(
        identity.clone(),
        id,
        &record,
        staging_name,
        safety_copy_name,
        safety_metadata,
    );
    store.begin_intent(intent.clone()).await.map_err(storage_error)?;
    let result = restore_template_copy(session, store, &intent, control, Arc::clone(&policy_dispatched)).await;
    let safety_copy = match result {
        Ok(safety_copy) => safety_copy,
        Err(error) if policy_dispatched.load(Ordering::Acquire) => {
            return recovery::recover_after_failure(session, store, id, error).await;
        }
        Err(error) => {
            store
                .abandon_before_dispatch(&identity, id)
                .await
                .map_err(storage_error)?;
            return Err(error);
        }
    };
    Ok(RestoredDatabaseSnapshot {
        snapshot_name: record.name,
        safety_copy: Some(safety_copy),
        preflight,
        restore_mode,
    })
}

async fn restore_native_snapshot(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    record: StoredDatabaseSnapshot,
    preflight: DatabaseSnapshotPreflight,
    control: &OperationControl,
    policy_dispatched: Arc<AtomicBool>,
) -> Result<RestoredDatabaseSnapshot, DriverError> {
    let identity = session.identity().clone();
    let id = Uuid::new_v4();
    store
        .begin_intent(native_restore_intent(identity.clone(), id, &record))
        .await
        .map_err(storage_error)?;
    let dispatch = StoreDispatch::new(
        store.clone(),
        identity.clone(),
        id,
        SnapshotRecoveryPhase::NativeRestoreDispatched,
        policy_dispatched,
    );
    if let Err(error) = session
        .restore_native(&record.name, &record.metadata, control, &dispatch)
        .await
    {
        if dispatch.is_dispatched() {
            return Err(unknown_native_restore(error));
        }
        store
            .abandon_before_dispatch(&identity, id)
            .await
            .map_err(storage_error)?;
        return Err(error);
    }
    store
        .advance_intent(&identity, id, SnapshotRecoveryPhase::NativeRestoreCompleted)
        .await
        .map_err(|error| DriverError::OperationOutcomeUnknown {
            source: Box::new(storage_error(error)),
        })?;
    store.complete_restore(&identity, id, None).await.map_err(|error| {
        DriverError::Internal(format!(
            "the database was restored, but the completed operation could not be finalized locally: {}",
            storage_error(error)
        ))
    })?;
    Ok(RestoredDatabaseSnapshot {
        snapshot_name: record.name,
        safety_copy: None,
        preflight,
        restore_mode: DatabaseSnapshotRestoreMode::NativeDestructive,
    })
}

fn native_restore_intent(
    identity: bookie_core::DatabaseSnapshotIdentity,
    id: Uuid,
    record: &StoredDatabaseSnapshot,
) -> StoredIntent {
    StoredIntent {
        id,
        identity,
        operation: SnapshotIntentOperation::Restore,
        snapshot_name: record.name.clone(),
        label: None,
        staging_name: None,
        safety_copy_name: None,
        phase: SnapshotRecoveryPhase::IntentWritten,
        metadata: Some(record.metadata.clone()),
        safety_metadata: None,
    }
}

fn unknown_native_restore(error: DriverError) -> DriverError {
    if matches!(error, DriverError::OperationOutcomeUnknown { .. }) {
        error
    } else {
        DriverError::OperationOutcomeUnknown {
            source: Box::new(error),
        }
    }
}

pub async fn delete_database_snapshot_authorized(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    name: &str,
    control: &OperationControl,
    policy_dispatched: Arc<AtomicBool>,
) -> Result<DeletedDatabaseSnapshot, DriverError> {
    let identity = session.identity().clone();
    let preflight = session.preflight(control).await?;
    require_capability(preflight.can_delete, &preflight.unavailable_reasons)?;
    let catalog = store.catalog().await.map_err(storage_error)?;
    let server_objects = session.list(control).await?;
    let object = server_objects
        .iter()
        .find(|object| {
            object.name == name
                && matches!(
                    object.kind,
                    DatabaseSnapshotObjectKind::Snapshot | DatabaseSnapshotObjectKind::SafetyCopy
                )
        })
        .cloned()
        .ok_or_else(|| {
            DriverError::PolicyDenied("the selected managed snapshot is no longer available on the server".into())
        })?;
    let local_record = catalog
        .records
        .iter()
        .find(|record| record.identity == identity && record.name == name && record.kind == object.kind)
        .cloned();
    let id = Uuid::new_v4();
    store
        .begin_intent(delete_intent(identity.clone(), id, &object.name))
        .await
        .map_err(storage_error)?;
    let result = delete_server_object(
        session,
        store,
        &identity,
        id,
        &object.name,
        control,
        Arc::clone(&policy_dispatched),
    )
    .await;
    match result {
        Ok(()) => {}
        Err(error) if policy_dispatched.load(Ordering::Acquire) => {
            return recovery::recover_after_failure(session, store, id, error).await;
        }
        Err(error) => {
            store
                .abandon_before_dispatch(&identity, id)
                .await
                .map_err(storage_error)?;
            return Err(error);
        }
    }
    Ok(DeletedDatabaseSnapshot {
        object,
        local_record,
        preflight,
    })
}

fn find_local_record(
    catalog: &SnapshotCatalog,
    identity: &bookie_core::DatabaseSnapshotIdentity,
    name: &str,
) -> Result<StoredDatabaseSnapshot, DriverError> {
    catalog
        .records
        .iter()
        .find(|record| {
            record.identity == *identity
                && record.name == name
                && matches!(
                    record.kind,
                    DatabaseSnapshotObjectKind::Snapshot | DatabaseSnapshotObjectKind::SafetyCopy
                )
        })
        .cloned()
        .ok_or_else(|| {
            DriverError::PolicyDenied("the selected managed snapshot is not in this database's catalog".into())
        })
}

fn restore_intent(
    identity: bookie_core::DatabaseSnapshotIdentity,
    id: Uuid,
    record: &StoredDatabaseSnapshot,
    staging_name: String,
    safety_copy_name: String,
    safety_metadata: DatabaseSnapshotMetadata,
) -> StoredIntent {
    StoredIntent {
        id,
        identity,
        operation: SnapshotIntentOperation::Restore,
        snapshot_name: record.name.clone(),
        label: None,
        staging_name: Some(staging_name),
        safety_copy_name: Some(safety_copy_name),
        phase: SnapshotRecoveryPhase::IntentWritten,
        metadata: Some(record.metadata.clone()),
        safety_metadata: Some(safety_metadata),
    }
}

fn delete_intent(identity: bookie_core::DatabaseSnapshotIdentity, id: Uuid, name: &str) -> StoredIntent {
    StoredIntent {
        id,
        identity,
        operation: SnapshotIntentOperation::Delete,
        snapshot_name: name.into(),
        label: None,
        staging_name: None,
        safety_copy_name: None,
        phase: SnapshotRecoveryPhase::IntentWritten,
        metadata: None,
        safety_metadata: None,
    }
}

async fn restore_template_copy(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    intent: &StoredIntent,
    control: &OperationControl,
    policy_dispatched: Arc<AtomicBool>,
) -> Result<StoredDatabaseSnapshot, DriverError> {
    let staging = intent
        .staging_name
        .as_deref()
        .ok_or_else(|| DriverError::Internal("the staged restore intent has no staging database".into()))?;
    let safety_copy = intent
        .safety_copy_name
        .as_deref()
        .ok_or_else(|| DriverError::Internal("the staged restore intent has no safety copy".into()))?;
    let metadata = intent
        .metadata
        .as_ref()
        .ok_or_else(|| DriverError::Internal("the restore intent has no snapshot metadata".into()))?;
    stage_and_verify(
        session,
        store,
        intent,
        staging,
        metadata,
        control,
        Arc::clone(&policy_dispatched),
    )
    .await?;
    preserve_and_promote(session, store, intent, staging, safety_copy, control, policy_dispatched).await?;
    let actual_metadata = session.capture_metadata(control).await?;
    if Some(&actual_metadata) != intent.metadata.as_ref() {
        return Err(DriverError::OperationOutcomeUnknown {
            source: Box::new(DriverError::PolicyDenied(
                "the restored database metadata does not match the selected snapshot".into(),
            )),
        });
    }
    complete_staged_restore(session, store, intent, staging, safety_copy, control).await
}

async fn stage_and_verify(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    intent: &StoredIntent,
    staging: &str,
    metadata: &DatabaseSnapshotMetadata,
    control: &OperationControl,
    policy_dispatched: Arc<AtomicBool>,
) -> Result<(), DriverError> {
    session
        .stage_restore(
            &intent.snapshot_name,
            staging,
            metadata,
            control,
            &snapshot_dispatch(
                store,
                intent,
                SnapshotRecoveryPhase::StageDispatched,
                Arc::clone(&policy_dispatched),
            ),
        )
        .await?;
    store
        .advance_intent(&intent.identity, intent.id, SnapshotRecoveryPhase::StageCreated)
        .await
        .map_err(storage_error)?;
    session.verify_staged_restore(staging, metadata, control).await?;
    store
        .advance_intent(&intent.identity, intent.id, SnapshotRecoveryPhase::StageVerified)
        .await
        .map_err(storage_error)
}

async fn preserve_and_promote(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    intent: &StoredIntent,
    staging: &str,
    safety_copy: &str,
    control: &OperationControl,
    policy_dispatched: Arc<AtomicBool>,
) -> Result<(), DriverError> {
    session
        .preserve_live_database(
            &intent.identity.database_name,
            safety_copy,
            control,
            &snapshot_dispatch(
                store,
                intent,
                SnapshotRecoveryPhase::SafetyCopyDispatched,
                Arc::clone(&policy_dispatched),
            ),
        )
        .await?;
    store
        .advance_intent(&intent.identity, intent.id, SnapshotRecoveryPhase::LiveDatabaseRenamed)
        .await
        .map_err(storage_error)?;
    session
        .promote_restore(
            &intent.identity.database_name,
            staging,
            &recovery::cleanup_control(),
            &snapshot_dispatch(
                store,
                intent,
                SnapshotRecoveryPhase::PromotionDispatched,
                policy_dispatched,
            ),
        )
        .await?;
    store
        .advance_intent(&intent.identity, intent.id, SnapshotRecoveryPhase::TargetPromoted)
        .await
        .map_err(storage_error)
}

async fn complete_staged_restore(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    intent: &StoredIntent,
    staging: &str,
    safety_copy_name: &str,
    control: &OperationControl,
) -> Result<StoredDatabaseSnapshot, DriverError> {
    let objects = session.list(control).await?;
    if objects.iter().any(|object| object.name == staging) {
        return Err(DriverError::OperationOutcomeUnknown {
            source: Box::new(DriverError::Internal(
                "the staging database still exists after restore promotion".into(),
            )),
        });
    }
    let info = objects
        .into_iter()
        .find(|object| object.name == safety_copy_name && object.kind == DatabaseSnapshotObjectKind::SafetyCopy)
        .ok_or_else(|| DriverError::OperationOutcomeUnknown {
            source: Box::new(DriverError::Internal(
                "the server did not list the restore safety copy".into(),
            )),
        })?;
    let metadata = intent
        .safety_metadata
        .clone()
        .ok_or_else(|| DriverError::Internal("the restore intent has no safety copy metadata".into()))?;
    let record = snapshot_record(&intent.identity, info, None, metadata);
    store
        .complete_restore(&intent.identity, intent.id, Some(record.clone()))
        .await
        .map_err(storage_error)?;
    Ok(record)
}

async fn delete_server_object(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    identity: &bookie_core::DatabaseSnapshotIdentity,
    id: Uuid,
    name: &str,
    control: &OperationControl,
    policy_dispatched: Arc<AtomicBool>,
) -> Result<(), DriverError> {
    session
        .delete(
            name,
            control,
            &StoreDispatch::new(
                store.clone(),
                identity.clone(),
                id,
                SnapshotRecoveryPhase::DeleteDispatched,
                Arc::clone(&policy_dispatched),
            ),
        )
        .await?;
    if session.list(control).await?.iter().any(|object| object.name == name) {
        return Err(DriverError::OperationOutcomeUnknown {
            source: Box::new(DriverError::Internal(
                "the server still lists the deleted snapshot".into(),
            )),
        });
    }
    store
        .advance_intent(identity, id, SnapshotRecoveryPhase::ServerObjectDeleted)
        .await
        .map_err(storage_error)?;
    store.complete_delete(identity, id).await.map_err(storage_error)?;
    Ok(())
}

struct CreateSnapshotPlan<'a> {
    identity: &'a bookie_core::DatabaseSnapshotIdentity,
    id: Uuid,
    name: String,
    label: Option<String>,
    metadata: DatabaseSnapshotMetadata,
}

async fn create_object(
    session: &mut dyn DatabaseSnapshotSession,
    store: &SnapshotStore,
    plan: CreateSnapshotPlan<'_>,
    control: &OperationControl,
    dispatch: &StoreDispatch,
) -> Result<StoredDatabaseSnapshot, DriverError> {
    session.create(&plan.name, &plan.metadata, control, dispatch).await?;
    store
        .advance_intent(plan.identity, plan.id, SnapshotRecoveryPhase::SnapshotCreated)
        .await
        .map_err(storage_error)?;
    let info = session
        .list(control)
        .await?
        .into_iter()
        .find(|item| item.name == plan.name && item.kind == DatabaseSnapshotObjectKind::Snapshot)
        .ok_or_else(|| DriverError::OperationOutcomeUnknown {
            source: Box::new(DriverError::Internal(
                "the server did not list the snapshot after creation".into(),
            )),
        })?;
    let record = snapshot_record(plan.identity, info, plan.label, plan.metadata);
    store
        .complete_create(plan.identity, plan.id, record.clone())
        .await
        .map_err(storage_error)?;
    Ok(record)
}

fn create_intent(
    identity: bookie_core::DatabaseSnapshotIdentity,
    id: Uuid,
    name: String,
    label: Option<String>,
    metadata: DatabaseSnapshotMetadata,
) -> StoredIntent {
    StoredIntent {
        id,
        identity,
        operation: SnapshotIntentOperation::Create,
        snapshot_name: name,
        label,
        staging_name: None,
        safety_copy_name: None,
        phase: SnapshotRecoveryPhase::IntentWritten,
        metadata: Some(metadata),
        safety_metadata: None,
    }
}

fn snapshot_record(
    identity: &bookie_core::DatabaseSnapshotIdentity,
    info: DatabaseSnapshotInfo,
    label: Option<String>,
    metadata: DatabaseSnapshotMetadata,
) -> StoredDatabaseSnapshot {
    StoredDatabaseSnapshot {
        identity: identity.clone(),
        name: info.name,
        label,
        kind: info.kind,
        created_at: info.created_at,
        estimated_size_bytes: info.estimated_size_bytes,
        metadata,
    }
}

fn local_catalog_for_identity(
    mut catalog: SnapshotCatalog,
    identity: &bookie_core::DatabaseSnapshotIdentity,
) -> SnapshotCatalog {
    catalog.records.retain(|record| record.identity == *identity);
    catalog.intents.retain(|intent| intent.identity == *identity);
    catalog
}

fn require_capability(can_run: bool, reasons: &[String]) -> Result<(), DriverError> {
    if can_run {
        return Ok(());
    }
    Err(DriverError::Unsupported(if reasons.is_empty() {
        "the database server does not allow this snapshot operation".into()
    } else {
        reasons.join("; ")
    }))
}

pub fn available_snapshot_slots(objects: &[DatabaseSnapshotInfo]) -> usize {
    MAX_SNAPSHOTS_PER_DATABASE.saturating_sub(managed_snapshot_count(objects))
}

fn ensure_snapshot_capacity(objects: &[DatabaseSnapshotInfo], additional: usize) -> Result<(), DriverError> {
    if managed_snapshot_count(objects).saturating_add(additional) > MAX_SNAPSHOTS_PER_DATABASE {
        return Err(DriverError::PolicyDenied(format!(
            "this database is limited to {MAX_SNAPSHOTS_PER_DATABASE} managed snapshots"
        )));
    }
    Ok(())
}

fn managed_snapshot_count(objects: &[DatabaseSnapshotInfo]) -> usize {
    objects
        .iter()
        .filter(|object| {
            matches!(
                object.kind,
                DatabaseSnapshotObjectKind::Snapshot | DatabaseSnapshotObjectKind::SafetyCopy
            )
        })
        .count()
}

fn storage_error(error: bookie_storage::StorageError) -> DriverError {
    DriverError::Internal(format!("database snapshot metadata could not be saved: {error}"))
}

struct StoreDispatch {
    store: SnapshotStore,
    identity: bookie_core::DatabaseSnapshotIdentity,
    id: Uuid,
    phase: SnapshotRecoveryPhase,
    policy_dispatched: Arc<AtomicBool>,
    phase_marked: AtomicBool,
}

impl StoreDispatch {
    fn new(
        store: SnapshotStore,
        identity: bookie_core::DatabaseSnapshotIdentity,
        id: Uuid,
        phase: SnapshotRecoveryPhase,
        policy_dispatched: Arc<AtomicBool>,
    ) -> Self {
        Self {
            store,
            identity,
            id,
            phase,
            policy_dispatched,
            phase_marked: AtomicBool::new(false),
        }
    }

    fn is_dispatched(&self) -> bool {
        self.phase_marked.load(Ordering::Acquire)
    }
}

fn snapshot_dispatch(
    store: &SnapshotStore,
    intent: &StoredIntent,
    phase: SnapshotRecoveryPhase,
    policy_dispatched: Arc<AtomicBool>,
) -> StoreDispatch {
    StoreDispatch::new(
        store.clone(),
        intent.identity.clone(),
        intent.id,
        phase,
        policy_dispatched,
    )
}

#[async_trait::async_trait]
impl DatabaseSnapshotDispatch for StoreDispatch {
    async fn mark_dispatched(&self) -> Result<(), DriverError> {
        if self.phase_marked.load(Ordering::Acquire) {
            return Ok(());
        }
        self.store
            .advance_intent(&self.identity, self.id, self.phase)
            .await
            .map_err(storage_error)?;
        self.policy_dispatched.store(true, Ordering::Release);
        self.phase_marked.store(true, Ordering::Release);
        Ok(())
    }
}

#[cfg(test)]
#[path = "database_snapshots_tests.rs"]
mod tests;
