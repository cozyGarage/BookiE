use std::path::PathBuf;

use bookie_core::{DatabaseSnapshotIdentity, DatabaseSnapshotMetadata, DatabaseSnapshotObjectKind};
use tempfile::tempdir;
use uuid::Uuid;

use crate::{
    DatabaseSnapshotIntent, SnapshotIntentOperation, SnapshotRecoveryPhase, SnapshotStore, StorageError,
    StoredDatabaseSnapshot,
};

fn identity() -> DatabaseSnapshotIdentity {
    DatabaseSnapshotIdentity {
        driver_id: "postgres".into(),
        server_identity: "cluster:local-test".into(),
        database_name: "bookie_test".into(),
    }
}

fn metadata() -> DatabaseSnapshotMetadata {
    DatabaseSnapshotMetadata {
        format_version: 1,
        engine_id: "postgres".into(),
        payload_json: "{}".into(),
    }
}

fn create_intent(identity: DatabaseSnapshotIdentity, id: Uuid) -> DatabaseSnapshotIntent {
    DatabaseSnapshotIntent {
        id,
        identity,
        operation: SnapshotIntentOperation::Create,
        snapshot_name: "snapshot_1".into(),
        label: None,
        staging_name: None,
        safety_copy_name: None,
        phase: SnapshotRecoveryPhase::IntentWritten,
        metadata: Some(metadata()),
        safety_metadata: None,
    }
}

fn delete_intent(identity: DatabaseSnapshotIdentity, name: &str, id: Uuid) -> DatabaseSnapshotIntent {
    DatabaseSnapshotIntent {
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

fn restore_intent(identity: DatabaseSnapshotIdentity, id: Uuid) -> DatabaseSnapshotIntent {
    DatabaseSnapshotIntent {
        id,
        identity,
        operation: SnapshotIntentOperation::Restore,
        snapshot_name: "snapshot_1".into(),
        label: None,
        staging_name: Some("bookie_stage_1".into()),
        safety_copy_name: Some("bookie_safety_1".into()),
        phase: SnapshotRecoveryPhase::IntentWritten,
        metadata: Some(metadata()),
        safety_metadata: Some(metadata()),
    }
}

fn native_restore_intent(identity: DatabaseSnapshotIdentity, id: Uuid) -> DatabaseSnapshotIntent {
    DatabaseSnapshotIntent {
        id,
        identity,
        operation: SnapshotIntentOperation::Restore,
        snapshot_name: "snapshot_1".into(),
        label: None,
        staging_name: None,
        safety_copy_name: None,
        phase: SnapshotRecoveryPhase::IntentWritten,
        metadata: Some(metadata()),
        safety_metadata: None,
    }
}

fn stored_snapshot(
    identity: DatabaseSnapshotIdentity,
    name: &str,
    kind: DatabaseSnapshotObjectKind,
    metadata: DatabaseSnapshotMetadata,
) -> StoredDatabaseSnapshot {
    StoredDatabaseSnapshot {
        identity,
        name: name.into(),
        label: None,
        kind,
        created_at: None,
        estimated_size_bytes: None,
        metadata,
    }
}

fn test_store() -> (tempfile::TempDir, SnapshotStore) {
    let directory = tempdir().expect("temporary snapshot store directory");
    let path: PathBuf = directory.path().join("database-snapshots.json");
    (directory, SnapshotStore::open(path))
}

#[tokio::test]
async fn create_intent_rejects_skipping_the_dispatch_phase() {
    let (_directory, store) = test_store();
    let identity = identity();
    let id = Uuid::new_v4();
    store
        .begin_intent(create_intent(identity.clone(), id))
        .await
        .expect("persist create intent");

    let result = store
        .advance_intent(&identity, id, SnapshotRecoveryPhase::SnapshotCreated)
        .await;

    assert!(matches!(result, Err(StorageError::Schema(_))));
    let catalog = store.catalog().await.expect("read snapshot catalog");
    assert_eq!(catalog.intents.len(), 1);
    assert_eq!(catalog.intents[0].phase, SnapshotRecoveryPhase::IntentWritten);
}

#[tokio::test]
async fn snapshot_metadata_is_private_and_create_delete_are_server_confirmed() {
    use std::os::unix::fs::PermissionsExt;

    let (_directory, store) = test_store();
    let identity = identity();
    let create_id = Uuid::new_v4();
    let mut intent = create_intent(identity.clone(), create_id);
    intent.label = Some("release candidate".into());
    store.begin_intent(intent).await.expect("persist create intent");
    store
        .advance_intent(&identity, create_id, SnapshotRecoveryPhase::CreateDispatched)
        .await
        .expect("record dispatch");
    store
        .advance_intent(&identity, create_id, SnapshotRecoveryPhase::SnapshotCreated)
        .await
        .expect("record server creation");
    let mut record = stored_snapshot(
        identity.clone(),
        "snapshot_1",
        DatabaseSnapshotObjectKind::Snapshot,
        metadata(),
    );
    record.label = Some("release candidate".into());
    store
        .complete_create(&identity, create_id, record)
        .await
        .expect("complete snapshot creation");
    assert_eq!(
        store.catalog().await.expect("read created snapshot").records[0]
            .label
            .as_deref(),
        Some("release candidate")
    );

    let file_mode = std::fs::metadata(store.path())
        .expect("snapshot catalog exists")
        .permissions()
        .mode();
    assert_eq!(file_mode & 0o077, 0);

    let delete_id = Uuid::new_v4();
    store
        .begin_intent(delete_intent(identity.clone(), "snapshot_1", delete_id))
        .await
        .expect("persist delete intent");
    store
        .advance_intent(&identity, delete_id, SnapshotRecoveryPhase::DeleteDispatched)
        .await
        .expect("record delete dispatch");

    assert!(matches!(
        store.complete_delete(&identity, delete_id).await,
        Err(StorageError::Schema(_))
    ));
    let pending = store.catalog().await.expect("read pending deletion");
    assert_eq!(pending.records.len(), 1);
    assert_eq!(pending.intents.len(), 1);

    store
        .advance_intent(&identity, delete_id, SnapshotRecoveryPhase::ServerObjectDeleted)
        .await
        .expect("record server deletion");
    store
        .complete_delete(&identity, delete_id)
        .await
        .expect("complete server-confirmed deletion");
    assert!(store.catalog().await.expect("read empty catalog").records.is_empty());
}

#[tokio::test]
async fn staged_restore_requires_and_records_the_safety_copy() {
    let (_directory, store) = test_store();
    let identity = identity();
    let id = Uuid::new_v4();
    store
        .begin_intent(restore_intent(identity.clone(), id))
        .await
        .expect("persist restore intent");
    let phases = [
        SnapshotRecoveryPhase::StageDispatched,
        SnapshotRecoveryPhase::StageCreated,
        SnapshotRecoveryPhase::StageVerified,
        SnapshotRecoveryPhase::SafetyCopyDispatched,
        SnapshotRecoveryPhase::LiveDatabaseRenamed,
        SnapshotRecoveryPhase::PromotionDispatched,
        SnapshotRecoveryPhase::TargetPromoted,
    ];
    for phase in phases {
        store
            .advance_intent(&identity, id, phase)
            .await
            .expect("advance staged restore");
    }

    store
        .complete_restore(
            &identity,
            id,
            Some(stored_snapshot(
                identity.clone(),
                "bookie_safety_1",
                DatabaseSnapshotObjectKind::SafetyCopy,
                metadata(),
            )),
        )
        .await
        .expect("record retained safety copy");

    let catalog = store.catalog().await.expect("read restored catalog");
    assert!(catalog.intents.is_empty());
    assert_eq!(catalog.records.len(), 1);
    assert_eq!(catalog.records[0].kind, DatabaseSnapshotObjectKind::SafetyCopy);
}

#[tokio::test]
async fn native_restore_does_not_record_a_safety_copy_that_the_engine_cannot_make() {
    let (_directory, store) = test_store();
    let identity = identity();
    let id = Uuid::new_v4();
    store
        .begin_intent(native_restore_intent(identity.clone(), id))
        .await
        .expect("persist native restore intent");
    store
        .advance_intent(&identity, id, SnapshotRecoveryPhase::NativeRestoreDispatched)
        .await
        .expect("record native restore dispatch");
    store
        .advance_intent(&identity, id, SnapshotRecoveryPhase::NativeRestoreCompleted)
        .await
        .expect("record native restore completion");
    store
        .complete_restore(&identity, id, None)
        .await
        .expect("complete native restore without an extra database object");

    let catalog = store.catalog().await.expect("read native restore catalog");
    assert!(catalog.intents.is_empty());
    assert!(catalog.records.is_empty());
}

#[tokio::test]
async fn local_catalog_does_not_enforce_the_server_snapshot_limit() {
    let (_directory, store) = test_store();
    let identity = identity();
    for index in 0..crate::MAX_SNAPSHOTS_PER_DATABASE {
        let name = format!("snapshot_{index}");
        let id = Uuid::new_v4();
        let mut intent = create_intent(identity.clone(), id);
        intent.snapshot_name.clone_from(&name);
        store.begin_intent(intent).await.expect("start allowed snapshot");
        store
            .advance_intent(&identity, id, SnapshotRecoveryPhase::CreateDispatched)
            .await
            .expect("record dispatch");
        store
            .advance_intent(&identity, id, SnapshotRecoveryPhase::SnapshotCreated)
            .await
            .expect("record server creation");
        store
            .complete_create(
                &identity,
                id,
                stored_snapshot(
                    identity.clone(),
                    &name,
                    DatabaseSnapshotObjectKind::Snapshot,
                    metadata(),
                ),
            )
            .await
            .expect("complete allowed snapshot");
    }

    let create_id = Uuid::new_v4();
    store
        .begin_intent(create_intent(identity.clone(), create_id))
        .await
        .expect("the server checks capacity while holding its mutation lock");
    store
        .abandon_before_dispatch(&identity, create_id)
        .await
        .expect("abandon the unissued create");
    let restore_id = Uuid::new_v4();
    store
        .begin_intent(restore_intent(identity.clone(), restore_id))
        .await
        .expect("the server checks safety-copy capacity while holding its mutation lock");
    store
        .abandon_before_dispatch(&identity, restore_id)
        .await
        .expect("abandon the unissued restore");
    let id = Uuid::new_v4();
    store
        .begin_intent(native_restore_intent(identity.clone(), id))
        .await
        .expect("a native restore does not add another managed object");
    store
        .advance_intent(&identity, id, SnapshotRecoveryPhase::NativeRestoreDispatched)
        .await
        .expect("record native restore dispatch");
    store
        .advance_intent(&identity, id, SnapshotRecoveryPhase::NativeRestoreCompleted)
        .await
        .expect("record native restore completion");
    store
        .complete_restore(&identity, id, None)
        .await
        .expect("complete native restore at the retained-snapshot limit");
}

#[tokio::test]
async fn restore_and_delete_intents_cannot_relabel_a_snapshot() {
    let (_directory, store) = test_store();
    let identity = identity();
    let mut restore = restore_intent(identity.clone(), Uuid::new_v4());
    restore.label = Some("new name".into());
    let mut delete = delete_intent(identity, "snapshot_1", Uuid::new_v4());
    delete.label = Some("new name".into());

    assert!(matches!(
        store.begin_intent(restore).await,
        Err(StorageError::Schema(_))
    ));
    assert!(matches!(store.begin_intent(delete).await, Err(StorageError::Schema(_))));
}
