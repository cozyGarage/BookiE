use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use async_trait::async_trait;
use bookie_core::{
    DatabaseSnapshotDispatch, DatabaseSnapshotIdentity, DatabaseSnapshotInfo, DatabaseSnapshotMetadata,
    DatabaseSnapshotObjectKind, DatabaseSnapshotPreflight, DatabaseSnapshotRestoreMode, DatabaseSnapshotSession,
    DriverError, OperationControl,
};
use bookie_storage::{SnapshotRecoveryPhase, SnapshotStore};
use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::{
    SnapshotRecoveryResolution, StoreDispatch, available_snapshot_slots, create_intent, create_with_intent,
    delete_database_snapshot_authorized, delete_intent, list_database_snapshots_authorized,
    recover_database_snapshots_authorized, restore_database_snapshot_authorized, restore_intent,
    review_database_snapshot_recovery_authorized,
};

struct FakeSnapshot {
    identity: DatabaseSnapshotIdentity,
    metadata: DatabaseSnapshotMetadata,
    objects: Vec<DatabaseSnapshotInfo>,
    object_metadata: HashMap<String, DatabaseSnapshotMetadata>,
    fail_before_dispatch: bool,
    fail_after_dispatch: bool,
    fail_after_delete_dispatch: bool,
    fail_promote: bool,
    fail_undo: bool,
    drift_after_promote: bool,
    live_exists: bool,
    restore_mode: DatabaseSnapshotRestoreMode,
    native_restore_count: usize,
    fail_native_restore_after_dispatch: bool,
}

impl FakeSnapshot {
    fn new() -> Self {
        Self {
            identity: DatabaseSnapshotIdentity {
                driver_id: "postgres".into(),
                server_identity: "postgres-test-server".into(),
                database_name: "app_test".into(),
            },
            metadata: DatabaseSnapshotMetadata {
                format_version: 1,
                engine_id: "postgres".into(),
                payload_json: "{}".into(),
            },
            objects: Vec::new(),
            object_metadata: HashMap::new(),
            fail_before_dispatch: false,
            fail_after_dispatch: false,
            fail_after_delete_dispatch: false,
            fail_promote: false,
            fail_undo: false,
            drift_after_promote: false,
            live_exists: true,
            restore_mode: DatabaseSnapshotRestoreMode::StagedWithSafetyCopy,
            native_restore_count: 0,
            fail_native_restore_after_dispatch: false,
        }
    }

    fn info(name: &str, kind: DatabaseSnapshotObjectKind) -> DatabaseSnapshotInfo {
        DatabaseSnapshotInfo {
            name: name.into(),
            kind,
            created_at: Some("2026-12-06T12:00:00Z".into()),
            estimated_size_bytes: Some(512),
        }
    }

    fn preflight_value(&self) -> DatabaseSnapshotPreflight {
        DatabaseSnapshotPreflight {
            identity: self.identity.clone(),
            can_create: true,
            can_restore: true,
            can_delete: true,
            active_session_count: Some(0),
            size_estimate_bytes: Some(512),
            unavailable_reasons: Vec::new(),
        }
    }
}

#[async_trait]
impl DatabaseSnapshotSession for FakeSnapshot {
    fn identity(&self) -> &DatabaseSnapshotIdentity {
        &self.identity
    }

    fn restore_mode(&self) -> DatabaseSnapshotRestoreMode {
        self.restore_mode
    }

    fn generated_name(
        &self,
        kind: DatabaseSnapshotObjectKind,
        operation_id: Uuid,
        _created_at: DateTime<Utc>,
    ) -> Result<String, DriverError> {
        let code = match kind {
            DatabaseSnapshotObjectKind::Snapshot => "s",
            DatabaseSnapshotObjectKind::SafetyCopy => "b",
            DatabaseSnapshotObjectKind::Staging => "r",
        };
        Ok(format!("bookie_{code}_{}", &operation_id.simple().to_string()[..8]))
    }

    async fn preflight(&mut self, _control: &OperationControl) -> Result<DatabaseSnapshotPreflight, DriverError> {
        Ok(self.preflight_value())
    }

    async fn list(&mut self, _control: &OperationControl) -> Result<Vec<DatabaseSnapshotInfo>, DriverError> {
        Ok(self.objects.clone())
    }

    async fn capture_metadata(&mut self, _control: &OperationControl) -> Result<DatabaseSnapshotMetadata, DriverError> {
        Ok(self.metadata.clone())
    }

    async fn create(
        &mut self,
        name: &str,
        metadata: &DatabaseSnapshotMetadata,
        _control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        if self.fail_before_dispatch {
            return Err(DriverError::Cancelled);
        }
        dispatch.mark_dispatched().await?;
        self.objects
            .push(Self::info(name, DatabaseSnapshotObjectKind::Snapshot));
        self.object_metadata.insert(name.into(), metadata.clone());
        if self.fail_after_dispatch {
            return Err(DriverError::OperationOutcomeUnknown {
                source: Box::new(DriverError::Disconnected),
            });
        }
        Ok(())
    }

    async fn stage_restore(
        &mut self,
        snapshot: &str,
        staging: &str,
        metadata: &DatabaseSnapshotMetadata,
        _control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        if self.fail_before_dispatch {
            return Err(DriverError::Cancelled);
        }
        let source = self
            .object_metadata
            .get(snapshot)
            .cloned()
            .ok_or_else(|| DriverError::PolicyDenied("restore source metadata is missing".into()))?;
        if &source != metadata {
            return Err(DriverError::PolicyDenied("restore metadata does not match".into()));
        }
        dispatch.mark_dispatched().await?;
        self.objects
            .push(Self::info(staging, DatabaseSnapshotObjectKind::Staging));
        self.object_metadata.insert(staging.into(), source);
        if self.fail_after_dispatch {
            return Err(DriverError::OperationOutcomeUnknown {
                source: Box::new(DriverError::Disconnected),
            });
        }
        Ok(())
    }

    async fn verify_staged_restore(
        &mut self,
        staging: &str,
        metadata: &DatabaseSnapshotMetadata,
        _control: &OperationControl,
    ) -> Result<(), DriverError> {
        if self.object_metadata.get(staging) == Some(metadata) {
            Ok(())
        } else {
            Err(DriverError::PolicyDenied("staged metadata differs".into()))
        }
    }

    async fn preserve_live_database(
        &mut self,
        source: &str,
        safety_copy: &str,
        _control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        if self.fail_before_dispatch {
            return Err(DriverError::Cancelled);
        }
        dispatch.mark_dispatched().await?;
        self.objects
            .push(Self::info(safety_copy, DatabaseSnapshotObjectKind::SafetyCopy));
        self.object_metadata.insert(safety_copy.into(), self.metadata.clone());
        if source != self.identity.database_name {
            return Err(DriverError::PolicyDenied("wrong live database".into()));
        }
        self.live_exists = false;
        Ok(())
    }

    async fn restore_native(
        &mut self,
        snapshot: &str,
        metadata: &DatabaseSnapshotMetadata,
        _control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        if self.object_metadata.get(snapshot) != Some(metadata) {
            return Err(DriverError::PolicyDenied("restore metadata does not match".into()));
        }
        dispatch.mark_dispatched().await?;
        self.native_restore_count += 1;
        self.metadata.clone_from(metadata);
        if self.fail_native_restore_after_dispatch {
            return Err(DriverError::Disconnected);
        }
        Ok(())
    }

    async fn promote_restore(
        &mut self,
        source: &str,
        staging: &str,
        _control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        if source != self.identity.database_name {
            return Err(DriverError::PolicyDenied("wrong live database".into()));
        }
        dispatch.mark_dispatched().await?;
        if self.fail_promote {
            return Err(DriverError::Disconnected);
        }
        self.live_exists = true;
        self.metadata = self
            .object_metadata
            .remove(staging)
            .ok_or_else(|| DriverError::PolicyDenied("staged metadata is missing".into()))?;
        self.objects.retain(|object| object.name != staging);
        if self.drift_after_promote {
            self.metadata.payload_json = "{\"drifted\":true}".into();
        }
        Ok(())
    }

    async fn object_exists(&mut self, name: &str, _control: &OperationControl) -> Result<bool, DriverError> {
        if name == self.identity.database_name {
            return Ok(self.live_exists);
        }
        Ok(self.objects.iter().any(|object| object.name == name))
    }

    async fn undo_live_rename(
        &mut self,
        source: &str,
        safety_copy: &str,
        _control: &OperationControl,
    ) -> Result<(), DriverError> {
        if self.fail_undo || source != self.identity.database_name || self.live_exists {
            return Err(DriverError::Disconnected);
        }
        self.objects.retain(|object| object.name != safety_copy);
        self.metadata = self
            .object_metadata
            .remove(safety_copy)
            .ok_or_else(|| DriverError::PolicyDenied("safety copy metadata is missing".into()))?;
        self.live_exists = true;
        Ok(())
    }

    async fn discard(&mut self, name: &str, _control: &OperationControl) -> Result<(), DriverError> {
        self.objects.retain(|object| object.name != name);
        self.object_metadata.remove(name);
        Ok(())
    }

    async fn delete(
        &mut self,
        name: &str,
        _control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        if self.fail_before_dispatch {
            return Err(DriverError::Cancelled);
        }
        dispatch.mark_dispatched().await?;
        self.objects.retain(|object| object.name != name);
        self.object_metadata.remove(name);
        if self.fail_after_delete_dispatch {
            return Err(DriverError::OperationOutcomeUnknown {
                source: Box::new(DriverError::Disconnected),
            });
        }
        Ok(())
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

fn store() -> (tempfile::TempDir, SnapshotStore) {
    let directory = tempfile::tempdir().expect("temporary directory");
    let path: PathBuf = directory.path().join("snapshots.json");
    (directory, SnapshotStore::open(path))
}

#[test]
fn available_snapshot_slots_count_safety_copies_but_not_staging_databases() {
    let objects = vec![
        FakeSnapshot::info("snapshot-a", DatabaseSnapshotObjectKind::Snapshot),
        FakeSnapshot::info("snapshot-b", DatabaseSnapshotObjectKind::Snapshot),
        FakeSnapshot::info("safety-a", DatabaseSnapshotObjectKind::SafetyCopy),
        FakeSnapshot::info("safety-b", DatabaseSnapshotObjectKind::SafetyCopy),
        FakeSnapshot::info("staging", DatabaseSnapshotObjectKind::Staging),
    ];

    assert_eq!(available_snapshot_slots(&objects), 1);
}

#[tokio::test]
async fn create_records_the_server_object_only_after_it_is_listed() {
    let (_directory, store) = store();
    let mut session = FakeSnapshot::new();
    let dispatched = Arc::new(AtomicBool::new(false));
    let result = create_with_intent(
        &mut session,
        &store,
        Some("before migration".into()),
        &OperationControl::with_timeout(std::time::Duration::from_secs(5)),
        dispatched.clone(),
    )
    .await
    .expect("snapshot creation");
    let catalog = store.catalog().await.expect("snapshot catalog");
    assert_eq!(catalog.records, vec![result.record]);
    assert!(catalog.intents.is_empty());
    assert!(dispatched.load(std::sync::atomic::Ordering::Acquire));
}

#[tokio::test]
async fn failure_before_dispatch_removes_the_intent() {
    let (_directory, store) = store();
    let mut session = FakeSnapshot::new();
    session.fail_before_dispatch = true;
    let error = create_with_intent(
        &mut session,
        &store,
        None,
        &OperationControl::with_timeout(std::time::Duration::from_secs(5)),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect_err("pre-dispatch failure");
    assert!(matches!(error, DriverError::Cancelled));
    assert!(store.catalog().await.expect("snapshot catalog").intents.is_empty());
}

#[tokio::test]
async fn a_failed_create_drops_the_partial_snapshot_and_clears_the_intent() {
    let (_directory, store) = store();
    let mut session = FakeSnapshot::new();
    session.fail_after_dispatch = true;
    let error = create_with_intent(
        &mut session,
        &store,
        None,
        &OperationControl::with_timeout(std::time::Duration::from_secs(5)),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect_err("unknown result");
    assert!(matches!(error, DriverError::Disconnected));
    let catalog = store.catalog().await.expect("snapshot catalog");
    assert!(catalog.intents.is_empty());
    assert!(catalog.records.is_empty());
    assert!(session.objects.is_empty());
}

#[tokio::test]
async fn the_dispatch_record_is_written_before_the_policy_marker() {
    let (_directory, store) = store();
    let session = FakeSnapshot::new();
    let identity = session.identity.clone();
    let id = Uuid::new_v4();
    store
        .begin_intent(super::create_intent(
            identity.clone(),
            id,
            "bookie_s_20261206t120000z_abcdef12".into(),
            None,
            session.metadata.clone(),
        ))
        .await
        .expect("durable operation intent");
    let policy = Arc::new(AtomicBool::new(false));
    let dispatch = StoreDispatch::new(
        store.clone(),
        identity,
        id,
        SnapshotRecoveryPhase::CreateDispatched,
        policy.clone(),
    );
    dispatch.mark_dispatched().await.expect("dispatch marker");
    assert!(policy.load(std::sync::atomic::Ordering::Acquire));
    assert_eq!(
        store.catalog().await.expect("snapshot catalog").intents[0].phase,
        SnapshotRecoveryPhase::CreateDispatched
    );
}

#[tokio::test]
async fn listing_only_includes_local_metadata_for_the_connected_identity() {
    let (_directory, store) = store();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let mut connected = FakeSnapshot::new();
    let connected_record = create_with_intent(
        &mut connected,
        &store,
        Some("connected database".into()),
        &control,
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect("connected database snapshot");

    let mut other = FakeSnapshot::new();
    other.identity.database_name = "another_database".into();
    create_with_intent(
        &mut other,
        &store,
        Some("another database".into()),
        &control,
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect("other database snapshot");

    let catalog = list_database_snapshots_authorized(&mut connected, &store, &control)
        .await
        .expect("list connected database snapshots");

    assert_eq!(catalog.local.records, vec![connected_record.record]);
    assert!(catalog.local.intents.is_empty());
}

#[tokio::test]
async fn server_owned_objects_count_toward_the_five_snapshot_limit() {
    let (_directory, store) = store();
    let mut session = FakeSnapshot::new();
    session.objects.extend((0..5).map(|index| {
        FakeSnapshot::info(
            &format!("bookie_s_existing_{index}"),
            DatabaseSnapshotObjectKind::Snapshot,
        )
    }));

    let error = create_with_intent(
        &mut session,
        &store,
        None,
        &OperationControl::with_timeout(std::time::Duration::from_secs(5)),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect_err("server-side snapshot limit");

    assert!(matches!(error, DriverError::PolicyDenied(message) if message.contains("limited to 5")));
    assert!(store.catalog().await.expect("snapshot catalog").intents.is_empty());
}

#[tokio::test]
async fn server_inventory_allows_creation_after_an_external_snapshot_deletion() {
    let (_directory, store) = store();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let mut session = FakeSnapshot::new();
    for _ in 0..bookie_core::MAX_MANAGED_SNAPSHOTS_PER_DATABASE {
        create_with_intent(&mut session, &store, None, &control, Arc::new(AtomicBool::new(false)))
            .await
            .expect("fill the server and local snapshot catalogs");
    }

    session.objects.pop().expect("server snapshot object");
    let created = create_with_intent(&mut session, &store, None, &control, Arc::new(AtomicBool::new(false)))
        .await
        .expect("server inventory has one available slot");

    assert_eq!(created.record.kind, DatabaseSnapshotObjectKind::Snapshot);
    assert_eq!(session.objects.len(), bookie_core::MAX_MANAGED_SNAPSHOTS_PER_DATABASE);
    assert_eq!(
        store.catalog().await.expect("snapshot catalog").records.len(),
        bookie_core::MAX_MANAGED_SNAPSHOTS_PER_DATABASE + 1
    );
}

#[tokio::test]
async fn restore_preserves_the_live_database_as_a_recoverable_safety_copy() {
    let (_directory, store) = store();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let mut session = FakeSnapshot::new();
    let snapshot = create_with_intent(
        &mut session,
        &store,
        Some("before migration".into()),
        &control,
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect("snapshot creation");
    let snapshot_metadata = snapshot.record.metadata.clone();
    session.metadata.payload_json = "{\"current\":true}".into();

    let restored = restore_database_snapshot_authorized(
        &mut session,
        &store,
        &snapshot.record.name,
        &control,
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect("restore");

    assert_eq!(session.metadata, snapshot_metadata);
    let safety_copy = restored.safety_copy.expect("safety copy record");
    assert_eq!(safety_copy.kind, DatabaseSnapshotObjectKind::SafetyCopy);
    assert_eq!(safety_copy.metadata.payload_json, "{\"current\":true}");
    let catalog = store.catalog().await.expect("snapshot catalog");
    assert!(catalog.intents.is_empty());
    assert!(catalog.records.iter().any(|record| record == &snapshot.record));
    assert!(catalog.records.iter().any(|record| record == &safety_copy));
    assert!(
        !session
            .objects
            .iter()
            .any(|object| object.kind == DatabaseSnapshotObjectKind::Staging)
    );
}

#[tokio::test]
async fn native_restore_completes_without_creating_a_safety_copy() {
    let (_directory, store) = store();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let mut session = FakeSnapshot::new();
    let snapshot = create_with_intent(&mut session, &store, None, &control, Arc::new(AtomicBool::new(false)))
        .await
        .expect("snapshot creation");
    session.metadata.payload_json = "{\"current\":true}".into();
    session.restore_mode = DatabaseSnapshotRestoreMode::NativeDestructive;

    let restored = restore_database_snapshot_authorized(
        &mut session,
        &store,
        &snapshot.record.name,
        &control,
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect("native restore");

    assert_eq!(restored.restore_mode, DatabaseSnapshotRestoreMode::NativeDestructive);
    assert!(restored.safety_copy.is_none());
    assert_eq!(session.metadata, snapshot.record.metadata);
    assert_eq!(session.native_restore_count, 1);
    let catalog = store.catalog().await.expect("snapshot catalog");
    assert!(catalog.intents.is_empty());
    assert_eq!(catalog.records, vec![snapshot.record]);
}

#[tokio::test]
async fn uncertain_native_restore_stays_dispatched_for_manual_review_without_retry() {
    let (_directory, store) = store();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let mut session = FakeSnapshot::new();
    let snapshot = create_with_intent(&mut session, &store, None, &control, Arc::new(AtomicBool::new(false)))
        .await
        .expect("snapshot creation");
    session.restore_mode = DatabaseSnapshotRestoreMode::NativeDestructive;
    session.fail_native_restore_after_dispatch = true;

    let error = restore_database_snapshot_authorized(
        &mut session,
        &store,
        &snapshot.record.name,
        &control,
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect_err("uncertain native restore");

    assert!(matches!(error, DriverError::OperationOutcomeUnknown { .. }));
    assert_eq!(
        session.native_restore_count, 1,
        "native restore must never be retried automatically"
    );
    let catalog = store.catalog().await.expect("snapshot catalog");
    assert_eq!(catalog.records, vec![snapshot.record]);
    assert_eq!(catalog.intents.len(), 1);
    assert_eq!(catalog.intents[0].phase, SnapshotRecoveryPhase::NativeRestoreDispatched);
    assert!(catalog.intents[0].staging_name.is_none());
    assert!(catalog.intents[0].safety_copy_name.is_none());
}

#[tokio::test]
async fn recovery_review_finalizes_a_completed_native_restore_without_a_safety_copy() {
    let (_directory, store) = store();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let mut session = FakeSnapshot::new();
    let snapshot = create_with_intent(&mut session, &store, None, &control, Arc::new(AtomicBool::new(false)))
        .await
        .expect("snapshot creation");
    let id = Uuid::new_v4();
    store
        .begin_intent(bookie_storage::DatabaseSnapshotIntent {
            id,
            identity: session.identity.clone(),
            operation: bookie_storage::SnapshotIntentOperation::Restore,
            snapshot_name: snapshot.record.name.clone(),
            label: None,
            staging_name: None,
            safety_copy_name: None,
            phase: SnapshotRecoveryPhase::IntentWritten,
            metadata: Some(snapshot.record.metadata.clone()),
            safety_metadata: None,
        })
        .await
        .expect("native restore intent");
    store
        .advance_intent(&session.identity, id, SnapshotRecoveryPhase::NativeRestoreDispatched)
        .await
        .expect("native restore dispatch phase");
    store
        .advance_intent(&session.identity, id, SnapshotRecoveryPhase::NativeRestoreCompleted)
        .await
        .expect("native restore completion phase");

    let report = review_database_snapshot_recovery_authorized(&mut session, &store, &control)
        .await
        .expect("recovery review");

    assert_eq!(
        report.items[0].resolution,
        SnapshotRecoveryResolution::RecordedRestoredSnapshot
    );
    let catalog = store.catalog().await.expect("snapshot catalog");
    assert!(catalog.intents.is_empty());
    assert_eq!(catalog.records, vec![snapshot.record]);
}

#[tokio::test]
async fn restore_clears_an_intent_only_when_no_restore_step_was_dispatched() {
    let (_directory, store) = store();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let mut session = FakeSnapshot::new();
    let snapshot = create_with_intent(&mut session, &store, None, &control, Arc::new(AtomicBool::new(false)))
        .await
        .expect("snapshot creation");
    session.fail_before_dispatch = true;

    let error = restore_database_snapshot_authorized(
        &mut session,
        &store,
        &snapshot.record.name,
        &control,
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect_err("pre-dispatch restore failure");

    assert!(matches!(error, DriverError::Cancelled));
    let catalog = store.catalog().await.expect("snapshot catalog");
    assert!(catalog.intents.is_empty());
    assert_eq!(catalog.records, vec![snapshot.record]);
}

#[tokio::test]
async fn a_failed_staging_drops_the_staging_copy_and_clears_the_intent() {
    let (_directory, store) = store();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let mut session = FakeSnapshot::new();
    let snapshot = create_with_intent(&mut session, &store, None, &control, Arc::new(AtomicBool::new(false)))
        .await
        .expect("snapshot creation");
    session.fail_after_dispatch = true;

    let error = restore_database_snapshot_authorized(
        &mut session,
        &store,
        &snapshot.record.name,
        &control,
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect_err("uncertain staging result");

    assert!(matches!(error, DriverError::Disconnected));
    let catalog = store.catalog().await.expect("snapshot catalog");
    assert_eq!(catalog.records, vec![snapshot.record]);
    assert!(catalog.intents.is_empty());
    assert!(
        !session
            .objects
            .iter()
            .any(|object| object.kind == DatabaseSnapshotObjectKind::Staging)
    );
}

#[tokio::test]
async fn safety_copy_can_be_restored_to_undo_a_previous_restore() {
    let (_directory, store) = store();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let mut session = FakeSnapshot::new();
    let snapshot = create_with_intent(&mut session, &store, None, &control, Arc::new(AtomicBool::new(false)))
        .await
        .expect("snapshot creation");
    session.metadata.payload_json = "{\"edited\":true}".into();
    let first = restore_database_snapshot_authorized(
        &mut session,
        &store,
        &snapshot.record.name,
        &control,
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect("first restore");
    let safety_copy = first.safety_copy.expect("first restore safety copy");
    session.metadata.payload_json = "{\"later\":true}".into();

    let second = restore_database_snapshot_authorized(
        &mut session,
        &store,
        &safety_copy.name,
        &control,
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect("restore from safety copy");

    assert_eq!(session.metadata.payload_json, "{\"edited\":true}");
    assert_eq!(second.snapshot_name, safety_copy.name);
    assert_eq!(
        second.safety_copy.expect("second safety copy").metadata.payload_json,
        "{\"later\":true}"
    );
}

#[tokio::test]
async fn restore_refuses_when_the_required_safety_copy_would_exceed_the_limit() {
    let (_directory, store) = store();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let mut session = FakeSnapshot::new();
    let snapshot = create_with_intent(&mut session, &store, None, &control, Arc::new(AtomicBool::new(false)))
        .await
        .expect("snapshot creation");
    session.objects.extend((0..4).map(|index| {
        FakeSnapshot::info(
            &format!("bookie_b_existing_{index}"),
            DatabaseSnapshotObjectKind::SafetyCopy,
        )
    }));

    let error = restore_database_snapshot_authorized(
        &mut session,
        &store,
        &snapshot.record.name,
        &control,
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect_err("restore must reserve one slot for its safety copy");

    assert!(matches!(error, DriverError::PolicyDenied(message) if message.contains("limited to 5")));
    assert!(store.catalog().await.expect("snapshot catalog").intents.is_empty());
}

#[tokio::test]
async fn delete_can_remove_a_managed_server_snapshot_without_local_metadata() {
    let (_directory, store) = store();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let mut session = FakeSnapshot::new();
    let object = FakeSnapshot::info("bookie_s_orphan", DatabaseSnapshotObjectKind::Snapshot);
    session.objects.push(object.clone());

    let deleted = delete_database_snapshot_authorized(
        &mut session,
        &store,
        &object.name,
        &control,
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect("delete orphaned managed server snapshot");

    assert_eq!(deleted.object, object);
    assert!(deleted.local_record.is_none());
    assert!(session.objects.is_empty());
    let catalog = store.catalog().await.expect("snapshot catalog");
    assert!(catalog.intents.is_empty());
    assert!(catalog.records.is_empty());
}

#[tokio::test]
async fn an_uncertain_delete_that_removed_the_object_drops_its_record() {
    let (_directory, store) = store();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let mut session = FakeSnapshot::new();
    let snapshot = create_with_intent(&mut session, &store, None, &control, Arc::new(AtomicBool::new(false)))
        .await
        .expect("snapshot creation");
    session.fail_after_delete_dispatch = true;

    let error = delete_database_snapshot_authorized(
        &mut session,
        &store,
        &snapshot.record.name,
        &control,
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect_err("uncertain delete");

    assert!(matches!(error, DriverError::Internal(message) if message.contains("was deleted")));
    let catalog = store.catalog().await.expect("snapshot catalog");
    assert!(catalog.records.is_empty());
    assert!(catalog.intents.is_empty());
}

#[tokio::test]
async fn a_failed_promotion_puts_the_live_database_back() {
    let (_directory, store) = store();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let mut session = FakeSnapshot::new();
    let snapshot = create_with_intent(&mut session, &store, None, &control, Arc::new(AtomicBool::new(false)))
        .await
        .expect("snapshot creation");
    session.metadata.payload_json = "{\"live\":true}".into();
    session.fail_promote = true;

    let error = restore_database_snapshot_authorized(
        &mut session,
        &store,
        &snapshot.record.name,
        &control,
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect_err("promotion failure");

    assert!(matches!(error, DriverError::Disconnected));
    assert!(session.live_exists);
    assert_eq!(session.metadata.payload_json, "{\"live\":true}");
    assert_eq!(
        session
            .objects
            .iter()
            .map(|object| object.name.clone())
            .collect::<Vec<_>>(),
        vec![snapshot.record.name.clone()]
    );
    let catalog = store.catalog().await.expect("snapshot catalog");
    assert!(catalog.intents.is_empty());
    assert_eq!(catalog.records, vec![snapshot.record]);
}

#[tokio::test]
async fn an_unfinished_restore_can_be_recovered_later() {
    let (_directory, store) = store();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let mut session = FakeSnapshot::new();
    let snapshot = create_with_intent(&mut session, &store, None, &control, Arc::new(AtomicBool::new(false)))
        .await
        .expect("snapshot creation");
    session.fail_promote = true;
    session.fail_undo = true;

    let error = restore_database_snapshot_authorized(
        &mut session,
        &store,
        &snapshot.record.name,
        &control,
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect_err("promotion and rollback failure");

    assert!(matches!(error, DriverError::OperationOutcomeUnknown { .. }));
    assert!(!session.live_exists);
    let pending = store.catalog().await.expect("snapshot catalog").intents;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].phase, SnapshotRecoveryPhase::PromotionDispatched);

    session.fail_promote = false;
    session.fail_undo = false;
    recover_database_snapshots_authorized(&mut session, &store, &control)
        .await
        .expect("recover the unfinished restore");
    let created = create_with_intent(&mut session, &store, None, &control, Arc::new(AtomicBool::new(false)))
        .await
        .expect("snapshot after recovery");

    assert!(session.live_exists);
    let catalog = store.catalog().await.expect("snapshot catalog");
    assert!(catalog.intents.is_empty());
    assert_eq!(catalog.records, vec![snapshot.record, created.record]);
    assert!(
        session
            .objects
            .iter()
            .all(|object| object.kind == DatabaseSnapshotObjectKind::Snapshot)
    );
}

#[tokio::test]
async fn recovery_keeps_an_in_place_restore_pending_when_staging_remains_after_dispatch() {
    let (_directory, store) = store();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let mut session = FakeSnapshot::new();
    let snapshot = create_with_intent(&mut session, &store, None, &control, Arc::new(AtomicBool::new(false)))
        .await
        .expect("snapshot creation");
    let staging = "bookie_r_20261206t120000z_33333333";
    let safety = "bookie_b_20261206t120000z_33333333";
    session.metadata.payload_json = "{\"later\":true}".into();
    let safety_metadata = session.metadata.clone();
    let id = Uuid::new_v4();
    store
        .begin_intent(restore_intent(
            session.identity.clone(),
            id,
            &snapshot.record,
            staging.into(),
            safety.into(),
            safety_metadata.clone(),
        ))
        .await
        .expect("restore intent");
    for phase in [
        SnapshotRecoveryPhase::StageDispatched,
        SnapshotRecoveryPhase::StageCreated,
        SnapshotRecoveryPhase::StageVerified,
        SnapshotRecoveryPhase::SafetyCopyDispatched,
        SnapshotRecoveryPhase::LiveDatabaseRenamed,
        SnapshotRecoveryPhase::PromotionDispatched,
    ] {
        store
            .advance_intent(&session.identity, id, phase)
            .await
            .expect("restore phase");
    }
    session
        .objects
        .push(FakeSnapshot::info(staging, DatabaseSnapshotObjectKind::Staging));
    session
        .object_metadata
        .insert(staging.into(), snapshot.record.metadata.clone());
    session
        .objects
        .push(FakeSnapshot::info(safety, DatabaseSnapshotObjectKind::SafetyCopy));
    session.object_metadata.insert(safety.into(), safety_metadata);
    session.live_exists = true;
    session.metadata = snapshot.record.metadata.clone();

    let error = recover_database_snapshots_authorized(&mut session, &store, &control)
        .await
        .expect_err("an in-place promotion may already have changed the live database");

    assert!(matches!(error, DriverError::OperationOutcomeUnknown { .. }));
    let pending = store.catalog().await.expect("snapshot catalog").intents;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].phase, SnapshotRecoveryPhase::PromotionDispatched);
    assert!(session.objects.iter().any(|object| object.name == staging));
    assert!(session.objects.iter().any(|object| object.name == safety));
    assert_eq!(session.metadata, snapshot.record.metadata);
}

#[tokio::test]
async fn a_restore_that_promoted_but_failed_its_check_is_recorded_and_reported_as_restored() {
    let (_directory, store) = store();
    let control = OperationControl::with_timeout(std::time::Duration::from_secs(5));
    let mut session = FakeSnapshot::new();
    let snapshot = create_with_intent(&mut session, &store, None, &control, Arc::new(AtomicBool::new(false)))
        .await
        .expect("snapshot creation");
    session.drift_after_promote = true;

    let error = restore_database_snapshot_authorized(
        &mut session,
        &store,
        &snapshot.record.name,
        &control,
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect_err("post-promotion metadata check failure");

    assert!(matches!(error, DriverError::Internal(message) if message.contains("was restored")));
    let catalog = store.catalog().await.expect("snapshot catalog");
    assert!(catalog.intents.is_empty());
    assert!(
        catalog
            .records
            .iter()
            .any(|record| record.kind == DatabaseSnapshotObjectKind::SafetyCopy)
    );
}

#[tokio::test]
async fn recovery_clears_an_intent_only_when_no_server_action_was_dispatched() {
    let (_directory, store) = store();
    let mut session = FakeSnapshot::new();
    let name = "bookie_s_20261206t120000z_abcdef12";
    let id = Uuid::new_v4();
    store
        .begin_intent(create_intent(
            session.identity.clone(),
            id,
            name.into(),
            Some("before migration".into()),
            session.metadata.clone(),
        ))
        .await
        .expect("snapshot intent");

    let report = review_database_snapshot_recovery_authorized(
        &mut session,
        &store,
        &OperationControl::with_timeout(std::time::Duration::from_secs(5)),
    )
    .await
    .expect("recovery review");

    assert_eq!(report.items.len(), 1);
    assert_eq!(report.items[0].intent.snapshot_name, name);
    assert_eq!(report.items[0].server_objects, Vec::new());
    assert_eq!(
        report.items[0].resolution,
        SnapshotRecoveryResolution::ClearedBeforeDispatch
    );
    assert!(store.catalog().await.expect("snapshot catalog").intents.is_empty());
}

#[tokio::test]
async fn recovery_records_a_created_snapshot_only_when_its_exact_server_object_exists() {
    let (_directory, store) = store();
    let mut session = FakeSnapshot::new();
    let name = "bookie_s_20261206t120000z_abcdef12";
    let id = Uuid::new_v4();
    store
        .begin_intent(create_intent(
            session.identity.clone(),
            id,
            name.into(),
            Some("before migration".into()),
            session.metadata.clone(),
        ))
        .await
        .expect("snapshot intent");
    store
        .advance_intent(&session.identity, id, SnapshotRecoveryPhase::CreateDispatched)
        .await
        .expect("create dispatch phase");
    store
        .advance_intent(&session.identity, id, SnapshotRecoveryPhase::SnapshotCreated)
        .await
        .expect("create completion phase");
    session
        .objects
        .push(FakeSnapshot::info(name, DatabaseSnapshotObjectKind::Snapshot));

    let report = review_database_snapshot_recovery_authorized(
        &mut session,
        &store,
        &OperationControl::with_timeout(std::time::Duration::from_secs(5)),
    )
    .await
    .expect("recovery review");

    assert_eq!(
        report.items[0].resolution,
        SnapshotRecoveryResolution::RecordedCreatedSnapshot
    );
    let catalog = store.catalog().await.expect("snapshot catalog");
    assert!(catalog.intents.is_empty());
    assert_eq!(catalog.records.len(), 1);
    assert_eq!(catalog.records[0].name, name);
    assert_eq!(catalog.records[0].label.as_deref(), Some("before migration"));
}

#[tokio::test]
async fn recovery_keeps_a_created_intent_when_the_exact_server_object_is_missing() {
    let (_directory, store) = store();
    let mut session = FakeSnapshot::new();
    let id = Uuid::new_v4();
    store
        .begin_intent(create_intent(
            session.identity.clone(),
            id,
            "bookie_s_20261206t120000z_abcdef12".into(),
            None,
            session.metadata.clone(),
        ))
        .await
        .expect("snapshot intent");
    store
        .advance_intent(&session.identity, id, SnapshotRecoveryPhase::CreateDispatched)
        .await
        .expect("create dispatch phase");
    store
        .advance_intent(&session.identity, id, SnapshotRecoveryPhase::SnapshotCreated)
        .await
        .expect("create completion phase");

    let report = review_database_snapshot_recovery_authorized(
        &mut session,
        &store,
        &OperationControl::with_timeout(std::time::Duration::from_secs(5)),
    )
    .await
    .expect("recovery review");

    assert_eq!(
        report.items[0].resolution,
        SnapshotRecoveryResolution::NeedsManualReview
    );
    assert_eq!(store.catalog().await.expect("snapshot catalog").intents.len(), 1);
}

#[tokio::test]
async fn recovery_records_a_deleted_snapshot_only_after_the_server_confirms_absence() {
    let (_directory, store) = store();
    let mut session = FakeSnapshot::new();
    let snapshot = create_with_intent(
        &mut session,
        &store,
        None,
        &OperationControl::with_timeout(std::time::Duration::from_secs(5)),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect("snapshot creation");
    let id = Uuid::new_v4();
    store
        .begin_intent(delete_intent(session.identity.clone(), id, &snapshot.record.name))
        .await
        .expect("delete intent");
    store
        .advance_intent(&session.identity, id, SnapshotRecoveryPhase::DeleteDispatched)
        .await
        .expect("delete dispatch phase");
    session.objects.clear();
    store
        .advance_intent(&session.identity, id, SnapshotRecoveryPhase::ServerObjectDeleted)
        .await
        .expect("delete completion phase");

    let report = review_database_snapshot_recovery_authorized(
        &mut session,
        &store,
        &OperationControl::with_timeout(std::time::Duration::from_secs(5)),
    )
    .await
    .expect("recovery review");

    assert_eq!(
        report.items[0].resolution,
        SnapshotRecoveryResolution::RecordedDeletedSnapshot
    );
    let catalog = store.catalog().await.expect("snapshot catalog");
    assert!(catalog.intents.is_empty());
    assert!(catalog.records.is_empty());
}

#[tokio::test]
async fn recovery_records_a_promoted_restore_only_after_live_and_safety_states_match() {
    let (_directory, store) = store();
    let mut session = FakeSnapshot::new();
    let snapshot = create_with_intent(
        &mut session,
        &store,
        None,
        &OperationControl::with_timeout(std::time::Duration::from_secs(5)),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect("snapshot creation");
    let safety_metadata = session.metadata.clone();
    let id = Uuid::new_v4();
    let staging = "bookie_r_20261206t120000z_11111111";
    let safety = "bookie_b_20261206t120000z_11111111";
    store
        .begin_intent(restore_intent(
            session.identity.clone(),
            id,
            &snapshot.record,
            staging.into(),
            safety.into(),
            safety_metadata.clone(),
        ))
        .await
        .expect("restore intent");
    for phase in [
        SnapshotRecoveryPhase::StageDispatched,
        SnapshotRecoveryPhase::StageCreated,
        SnapshotRecoveryPhase::StageVerified,
        SnapshotRecoveryPhase::SafetyCopyDispatched,
        SnapshotRecoveryPhase::LiveDatabaseRenamed,
        SnapshotRecoveryPhase::PromotionDispatched,
        SnapshotRecoveryPhase::TargetPromoted,
    ] {
        store
            .advance_intent(&session.identity, id, phase)
            .await
            .expect("restore phase");
    }
    session.metadata = snapshot.record.metadata.clone();
    session
        .objects
        .push(FakeSnapshot::info(safety, DatabaseSnapshotObjectKind::SafetyCopy));

    let report = review_database_snapshot_recovery_authorized(
        &mut session,
        &store,
        &OperationControl::with_timeout(std::time::Duration::from_secs(5)),
    )
    .await
    .expect("recovery review");

    assert_eq!(
        report.items[0].resolution,
        SnapshotRecoveryResolution::RecordedRestoredSnapshot
    );
    let catalog = store.catalog().await.expect("snapshot catalog");
    assert!(catalog.intents.is_empty());
    assert!(catalog.records.iter().any(|record| record.name == safety));
}

#[tokio::test]
async fn recovery_reports_but_does_not_resume_an_intermediate_restore() {
    let (_directory, store) = store();
    let mut session = FakeSnapshot::new();
    let snapshot = create_with_intent(
        &mut session,
        &store,
        None,
        &OperationControl::with_timeout(std::time::Duration::from_secs(5)),
        Arc::new(AtomicBool::new(false)),
    )
    .await
    .expect("snapshot creation");
    let live_metadata = session.metadata.clone();
    let id = Uuid::new_v4();
    let staging = "bookie_r_20261206t120000z_22222222";
    let safety = "bookie_b_20261206t120000z_22222222";
    store
        .begin_intent(restore_intent(
            session.identity.clone(),
            id,
            &snapshot.record,
            staging.into(),
            safety.into(),
            live_metadata,
        ))
        .await
        .expect("restore intent");
    for phase in [
        SnapshotRecoveryPhase::StageDispatched,
        SnapshotRecoveryPhase::StageCreated,
        SnapshotRecoveryPhase::StageVerified,
        SnapshotRecoveryPhase::SafetyCopyDispatched,
        SnapshotRecoveryPhase::LiveDatabaseRenamed,
    ] {
        store
            .advance_intent(&session.identity, id, phase)
            .await
            .expect("restore phase");
    }
    session
        .objects
        .push(FakeSnapshot::info(staging, DatabaseSnapshotObjectKind::Staging));
    session
        .objects
        .push(FakeSnapshot::info(safety, DatabaseSnapshotObjectKind::SafetyCopy));
    let original_metadata = session.metadata.clone();

    let report = review_database_snapshot_recovery_authorized(
        &mut session,
        &store,
        &OperationControl::with_timeout(std::time::Duration::from_secs(5)),
    )
    .await
    .expect("recovery review");

    assert_eq!(
        report.items[0].resolution,
        SnapshotRecoveryResolution::NeedsManualReview
    );
    assert_eq!(report.items[0].server_objects.len(), 3);
    assert_eq!(session.metadata, original_metadata);
    let catalog = store.catalog().await.expect("snapshot catalog");
    assert_eq!(catalog.intents.len(), 1);
    assert_eq!(catalog.intents[0].phase, SnapshotRecoveryPhase::LiveDatabaseRenamed);
}
