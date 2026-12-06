use std::path::PathBuf;

use bookie_core::{DatabaseSnapshotIdentity, DatabaseSnapshotMetadata, DatabaseSnapshotObjectKind};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{StorageError, data_path, file_access};

pub use bookie_core::MAX_MANAGED_SNAPSHOTS_PER_DATABASE as MAX_SNAPSHOTS_PER_DATABASE;
pub const MAX_SNAPSHOT_ENGINE_METADATA_BYTES: usize = 128 * 1024;
const STORE_VERSION: u16 = 1;
const MAX_SNAPSHOT_FILE_BYTES: usize = 8 * 1024 * 1024;
const MAX_SNAPSHOT_RECORDS: usize = 4096;
const MAX_SNAPSHOT_INTENTS: usize = 128;
const MAX_SNAPSHOT_NAME_BYTES: usize = 128;
const MAX_SNAPSHOT_LABEL_BYTES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotIntentOperation {
    Create,
    Restore,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnapshotRecoveryPhase {
    IntentWritten,
    CreateDispatched,
    SnapshotCreated,
    StageDispatched,
    StageCreated,
    StageVerified,
    SafetyCopyDispatched,
    PromotionDispatched,
    LiveDatabaseRenamed,
    TargetPromoted,
    NativeRestoreDispatched,
    NativeRestoreCompleted,
    DeleteDispatched,
    ServerObjectDeleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredDatabaseSnapshot {
    pub identity: DatabaseSnapshotIdentity,
    pub name: String,
    pub label: Option<String>,
    pub kind: DatabaseSnapshotObjectKind,
    pub created_at: Option<String>,
    pub estimated_size_bytes: Option<u64>,
    pub metadata: DatabaseSnapshotMetadata,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatabaseSnapshotIntent {
    pub id: Uuid,
    pub identity: DatabaseSnapshotIdentity,
    pub operation: SnapshotIntentOperation,
    pub snapshot_name: String,
    pub label: Option<String>,
    pub staging_name: Option<String>,
    pub safety_copy_name: Option<String>,
    pub phase: SnapshotRecoveryPhase,
    pub metadata: Option<DatabaseSnapshotMetadata>,
    pub safety_metadata: Option<DatabaseSnapshotMetadata>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SnapshotCatalog {
    pub records: Vec<StoredDatabaseSnapshot>,
    pub intents: Vec<DatabaseSnapshotIntent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SnapshotFile {
    version: u16,
    records: Vec<StoredDatabaseSnapshot>,
    intents: Vec<DatabaseSnapshotIntent>,
}

impl Default for SnapshotFile {
    fn default() -> Self {
        Self {
            version: STORE_VERSION,
            records: Vec::new(),
            intents: Vec::new(),
        }
    }
}

#[derive(Clone)]
pub struct SnapshotStore {
    path: PathBuf,
}

impl SnapshotStore {
    pub fn open_default() -> Result<Self, StorageError> {
        Ok(Self::open(data_path("database-snapshots.json")?))
    }

    pub fn open(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub async fn catalog(&self) -> Result<SnapshotCatalog, StorageError> {
        let _lock = file_access::lock_path(&self.path).await?;
        let file = self.read_unlocked().await?;
        Ok(SnapshotCatalog {
            records: file.records,
            intents: file.intents,
        })
    }

    pub async fn begin_intent(&self, mut intent: DatabaseSnapshotIntent) -> Result<(), StorageError> {
        intent.phase = SnapshotRecoveryPhase::IntentWritten;
        validate_intent(&intent)?;
        self.mutate(|file| {
            if file.intents.iter().any(|existing| existing.identity == intent.identity) {
                return Err(StorageError::Schema(
                    "an unresolved snapshot operation blocks this database".into(),
                ));
            }
            if (intent.operation == SnapshotIntentOperation::Create
                || intent.operation == SnapshotIntentOperation::Restore && intent.safety_copy_name.is_some())
                && snapshot_count(file, &intent.identity) >= MAX_SNAPSHOTS_PER_DATABASE
            {
                return Err(StorageError::Schema(
                    "the database snapshot limit has been reached".into(),
                ));
            }
            file.intents.push(intent);
            Ok(())
        })
        .await
    }

    pub async fn advance_intent(
        &self,
        identity: &DatabaseSnapshotIdentity,
        id: Uuid,
        phase: SnapshotRecoveryPhase,
    ) -> Result<(), StorageError> {
        self.mutate(|file| {
            let intent = find_intent_mut(file, identity, id)?;
            if !snapshot_transition_allowed(intent, phase) {
                return Err(StorageError::Schema(
                    "snapshot recovery phase transition is invalid".into(),
                ));
            }
            intent.phase = phase;
            Ok(())
        })
        .await
    }

    pub async fn abandon_before_dispatch(
        &self,
        identity: &DatabaseSnapshotIdentity,
        id: Uuid,
    ) -> Result<(), StorageError> {
        self.mutate(|file| {
            let index = find_intent_index(file, identity, id)?;
            let intent = &file.intents[index];
            if intent.phase != SnapshotRecoveryPhase::IntentWritten {
                return Err(StorageError::Schema(
                    "a dispatched snapshot operation must be reconciled, not discarded".into(),
                ));
            }
            file.intents.remove(index);
            Ok(())
        })
        .await
    }

    pub async fn complete_create(
        &self,
        identity: &DatabaseSnapshotIdentity,
        id: Uuid,
        record: StoredDatabaseSnapshot,
    ) -> Result<(), StorageError> {
        validate_record(&record)?;
        self.mutate(|file| {
            let index = find_intent_index(file, identity, id)?;
            let intent = &file.intents[index];
            if intent.operation != SnapshotIntentOperation::Create
                || intent.phase != SnapshotRecoveryPhase::SnapshotCreated
                || record.identity != intent.identity
                || record.name != intent.snapshot_name
                || record.label != intent.label
                || record.kind != DatabaseSnapshotObjectKind::Snapshot
                || Some(record.metadata.clone()) != intent.metadata
            {
                return Err(StorageError::Schema(
                    "snapshot create result does not match its durable intent".into(),
                ));
            }
            ensure_unique_record(file, &record.identity, &record.name)?;
            file.records.push(record);
            file.intents.remove(index);
            Ok(())
        })
        .await
    }

    pub async fn complete_restore(
        &self,
        identity: &DatabaseSnapshotIdentity,
        id: Uuid,
        safety_copy: Option<StoredDatabaseSnapshot>,
    ) -> Result<(), StorageError> {
        if let Some(record) = &safety_copy {
            validate_record(record)?;
        }
        self.mutate(|file| {
            let index = find_intent_index(file, identity, id)?;
            let intent = &file.intents[index];
            let completed_phase = match intent.staging_name {
                Some(_) => SnapshotRecoveryPhase::TargetPromoted,
                None => SnapshotRecoveryPhase::NativeRestoreCompleted,
            };
            if intent.operation != SnapshotIntentOperation::Restore || intent.phase != completed_phase {
                return Err(StorageError::Schema(
                    "restore result does not match its durable intent".into(),
                ));
            }
            match (
                intent.safety_copy_name.as_deref(),
                intent.safety_metadata.as_ref(),
                safety_copy,
            ) {
                (Some(name), Some(metadata), Some(record))
                    if record.identity == intent.identity
                        && record.name == name
                        && record.kind == DatabaseSnapshotObjectKind::SafetyCopy
                        && record.metadata == *metadata =>
                {
                    ensure_unique_record(file, &record.identity, &record.name)?;
                    file.records.push(record);
                }
                (None, None, None) => {}
                _ => {
                    return Err(StorageError::Schema(
                        "restore safety copy does not match its durable intent".into(),
                    ));
                }
            }
            file.intents.remove(index);
            Ok(())
        })
        .await
    }

    pub async fn complete_delete(&self, identity: &DatabaseSnapshotIdentity, id: Uuid) -> Result<(), StorageError> {
        self.mutate(|file| {
            let index = find_intent_index(file, identity, id)?;
            let intent = &file.intents[index];
            if intent.operation != SnapshotIntentOperation::Delete
                || intent.phase != SnapshotRecoveryPhase::ServerObjectDeleted
            {
                return Err(StorageError::Schema(
                    "snapshot delete result does not match its durable intent".into(),
                ));
            }
            file.records
                .retain(|record| record.identity != intent.identity || record.name != intent.snapshot_name);
            file.intents.remove(index);
            Ok(())
        })
        .await
    }

    async fn mutate<T>(
        &self,
        update: impl FnOnce(&mut SnapshotFile) -> Result<T, StorageError>,
    ) -> Result<T, StorageError> {
        let _lock = file_access::lock_path(&self.path).await?;
        let mut file = self.read_unlocked().await?;
        let value = update(&mut file)?;
        validate_file(&file)?;
        let bytes = serde_json::to_vec(&file)?;
        if bytes.len() > MAX_SNAPSHOT_FILE_BYTES {
            return Err(StorageError::TooLarge {
                got: bytes.len(),
                limit: MAX_SNAPSHOT_FILE_BYTES,
            });
        }
        file_access::write_atomically(&self.path, &bytes).await?;
        Ok(value)
    }

    async fn read_unlocked(&self) -> Result<SnapshotFile, StorageError> {
        let Some(bytes) = file_access::read_private_bounded(&self.path, MAX_SNAPSHOT_FILE_BYTES).await? else {
            return Ok(SnapshotFile::default());
        };
        let file: SnapshotFile = serde_json::from_slice(&bytes)?;
        if file.version != STORE_VERSION {
            return Err(StorageError::Schema(
                "snapshot metadata has an unsupported version".into(),
            ));
        }
        validate_file(&file)?;
        Ok(file)
    }
}

fn validate_file(file: &SnapshotFile) -> Result<(), StorageError> {
    if file.version != STORE_VERSION {
        return Err(StorageError::Schema(
            "snapshot metadata has an unsupported version".into(),
        ));
    }
    if file.records.len() > MAX_SNAPSHOT_RECORDS || file.intents.len() > MAX_SNAPSHOT_INTENTS {
        return Err(StorageError::TooLarge {
            got: file.records.len().saturating_add(file.intents.len()),
            limit: MAX_SNAPSHOT_RECORDS,
        });
    }
    let mut names = std::collections::HashSet::new();
    for record in &file.records {
        validate_record(record)?;
        if !names.insert((
            record.identity.driver_id.clone(),
            record.identity.server_identity.clone(),
            record.identity.database_name.clone(),
            record.name.clone(),
        )) {
            return Err(StorageError::Schema(
                "snapshot metadata contains a duplicate name".into(),
            ));
        }
    }
    let mut intent_ids = std::collections::HashSet::new();
    for intent in &file.intents {
        validate_intent(intent)?;
        if !intent_ids.insert(intent.id) {
            return Err(StorageError::Schema(
                "snapshot metadata contains a duplicate intent id".into(),
            ));
        }
    }
    for identity in file.intents.iter().map(|intent| &intent.identity) {
        if file
            .intents
            .iter()
            .filter(|intent| intent.identity == *identity)
            .count()
            > 1
        {
            return Err(StorageError::Schema(
                "snapshot metadata contains concurrent intents for one database".into(),
            ));
        }
    }
    Ok(())
}

fn validate_intent(intent: &DatabaseSnapshotIntent) -> Result<(), StorageError> {
    validate_identity(&intent.identity)?;
    validate_name(&intent.snapshot_name)?;
    validate_label(intent.label.as_deref())?;
    if let Some(name) = intent.staging_name.as_deref() {
        validate_name(name)?;
    }
    if let Some(name) = intent.safety_copy_name.as_deref() {
        validate_name(name)?;
    }
    match intent.operation {
        SnapshotIntentOperation::Create => {
            let metadata = intent
                .metadata
                .as_ref()
                .ok_or_else(|| StorageError::Schema("snapshot intent is missing engine metadata".into()))?;
            validate_metadata(metadata)?;
            if intent.staging_name.is_some() || intent.safety_copy_name.is_some() || intent.safety_metadata.is_some() {
                return Err(StorageError::Schema(
                    "create intent contains restore-only metadata".into(),
                ));
            }
        }
        SnapshotIntentOperation::Restore => {
            if intent.label.is_some() {
                return Err(StorageError::Schema("restore intent cannot rename a snapshot".into()));
            }
            let metadata = intent
                .metadata
                .as_ref()
                .ok_or_else(|| StorageError::Schema("snapshot intent is missing engine metadata".into()))?;
            validate_metadata(metadata)?;
            if intent.staging_name.is_some() != intent.safety_copy_name.is_some() {
                return Err(StorageError::Schema(
                    "staged restore and safety copy must be recorded together".into(),
                ));
            }
        }
        SnapshotIntentOperation::Delete => {
            if intent.label.is_some()
                || intent.metadata.is_some()
                || intent.safety_metadata.is_some()
                || intent.staging_name.is_some()
                || intent.safety_copy_name.is_some()
            {
                return Err(StorageError::Schema(
                    "delete intent contains unrelated snapshot metadata".into(),
                ));
            }
        }
    }
    if let Some(metadata) = &intent.safety_metadata {
        validate_metadata(metadata)?;
    }
    if intent.safety_copy_name.is_some() != intent.safety_metadata.is_some() {
        return Err(StorageError::Schema(
            "safety copy name and metadata must be stored together".into(),
        ));
    }
    if !phase_belongs_to_intent(intent) {
        return Err(StorageError::Schema(
            "snapshot recovery phase does not match its operation".into(),
        ));
    }
    Ok(())
}

fn phase_belongs_to_intent(intent: &DatabaseSnapshotIntent) -> bool {
    matches!(
        (intent.operation, intent.staging_name.is_some(), intent.phase),
        (
            SnapshotIntentOperation::Create,
            false,
            SnapshotRecoveryPhase::IntentWritten
                | SnapshotRecoveryPhase::CreateDispatched
                | SnapshotRecoveryPhase::SnapshotCreated,
        ) | (
            SnapshotIntentOperation::Restore,
            true,
            SnapshotRecoveryPhase::IntentWritten
                | SnapshotRecoveryPhase::StageDispatched
                | SnapshotRecoveryPhase::StageCreated
                | SnapshotRecoveryPhase::StageVerified
                | SnapshotRecoveryPhase::SafetyCopyDispatched
                | SnapshotRecoveryPhase::LiveDatabaseRenamed
                | SnapshotRecoveryPhase::PromotionDispatched
                | SnapshotRecoveryPhase::TargetPromoted,
        ) | (
            SnapshotIntentOperation::Restore,
            false,
            SnapshotRecoveryPhase::IntentWritten
                | SnapshotRecoveryPhase::NativeRestoreDispatched
                | SnapshotRecoveryPhase::NativeRestoreCompleted,
        ) | (
            SnapshotIntentOperation::Delete,
            false,
            SnapshotRecoveryPhase::IntentWritten
                | SnapshotRecoveryPhase::DeleteDispatched
                | SnapshotRecoveryPhase::ServerObjectDeleted,
        )
    )
}

fn snapshot_transition_allowed(intent: &DatabaseSnapshotIntent, next: SnapshotRecoveryPhase) -> bool {
    if intent.phase == next {
        return true;
    }
    matches!(
        (intent.operation, intent.staging_name.is_some(), intent.phase, next),
        (
            SnapshotIntentOperation::Create,
            false,
            SnapshotRecoveryPhase::IntentWritten,
            SnapshotRecoveryPhase::CreateDispatched,
        ) | (
            SnapshotIntentOperation::Create,
            false,
            SnapshotRecoveryPhase::CreateDispatched,
            SnapshotRecoveryPhase::SnapshotCreated,
        ) | (
            SnapshotIntentOperation::Delete,
            false,
            SnapshotRecoveryPhase::IntentWritten,
            SnapshotRecoveryPhase::DeleteDispatched,
        ) | (
            SnapshotIntentOperation::Delete,
            false,
            SnapshotRecoveryPhase::DeleteDispatched,
            SnapshotRecoveryPhase::ServerObjectDeleted,
        ) | (
            SnapshotIntentOperation::Restore,
            false,
            SnapshotRecoveryPhase::IntentWritten,
            SnapshotRecoveryPhase::NativeRestoreDispatched,
        ) | (
            SnapshotIntentOperation::Restore,
            false,
            SnapshotRecoveryPhase::NativeRestoreDispatched,
            SnapshotRecoveryPhase::NativeRestoreCompleted,
        ) | (
            SnapshotIntentOperation::Restore,
            true,
            SnapshotRecoveryPhase::IntentWritten,
            SnapshotRecoveryPhase::StageDispatched,
        ) | (
            SnapshotIntentOperation::Restore,
            true,
            SnapshotRecoveryPhase::StageDispatched,
            SnapshotRecoveryPhase::StageCreated,
        ) | (
            SnapshotIntentOperation::Restore,
            true,
            SnapshotRecoveryPhase::StageCreated,
            SnapshotRecoveryPhase::StageVerified,
        ) | (
            SnapshotIntentOperation::Restore,
            true,
            SnapshotRecoveryPhase::StageVerified,
            SnapshotRecoveryPhase::SafetyCopyDispatched,
        ) | (
            SnapshotIntentOperation::Restore,
            true,
            SnapshotRecoveryPhase::SafetyCopyDispatched,
            SnapshotRecoveryPhase::LiveDatabaseRenamed,
        ) | (
            SnapshotIntentOperation::Restore,
            true,
            SnapshotRecoveryPhase::LiveDatabaseRenamed,
            SnapshotRecoveryPhase::PromotionDispatched,
        ) | (
            SnapshotIntentOperation::Restore,
            true,
            SnapshotRecoveryPhase::PromotionDispatched,
            SnapshotRecoveryPhase::TargetPromoted,
        )
    )
}

fn validate_record(record: &StoredDatabaseSnapshot) -> Result<(), StorageError> {
    validate_identity(&record.identity)?;
    validate_name(&record.name)?;
    validate_label(record.label.as_deref())?;
    if record.kind != DatabaseSnapshotObjectKind::Snapshot && record.label.is_some() {
        return Err(StorageError::Schema("only user snapshots may have a label".into()));
    }
    validate_metadata(&record.metadata)
}

fn validate_label(label: Option<&str>) -> Result<(), StorageError> {
    if label.is_some_and(|label| {
        label.is_empty()
            || label.len() > MAX_SNAPSHOT_LABEL_BYTES
            || label.trim() != label
            || label.chars().any(char::is_control)
    }) {
        return Err(StorageError::Schema("snapshot label is invalid".into()));
    }
    Ok(())
}

fn validate_identity(identity: &DatabaseSnapshotIdentity) -> Result<(), StorageError> {
    if identity.driver_id.is_empty()
        || identity.driver_id.len() > 64
        || identity.server_identity.is_empty()
        || identity.server_identity.len() > 4096
        || identity.database_name.is_empty()
        || identity.database_name.len() > 512
        || [
            identity.driver_id.as_str(),
            identity.server_identity.as_str(),
            identity.database_name.as_str(),
        ]
        .iter()
        .any(|value| value.chars().any(char::is_control))
    {
        return Err(StorageError::Schema("snapshot identity is invalid".into()));
    }
    Ok(())
}

fn validate_name(name: &str) -> Result<(), StorageError> {
    if name.is_empty()
        || name.len() > MAX_SNAPSHOT_NAME_BYTES
        || name.trim() != name
        || name
            .chars()
            .any(|character| character.is_control() || matches!(character, '/' | '\\' | '\0'))
    {
        return Err(StorageError::Schema("snapshot name is invalid".into()));
    }
    Ok(())
}

fn validate_metadata(metadata: &DatabaseSnapshotMetadata) -> Result<(), StorageError> {
    if metadata.format_version == 0
        || metadata.engine_id.is_empty()
        || metadata.engine_id.len() > 64
        || metadata.engine_id.chars().any(char::is_control)
        || metadata.payload_json.len() > MAX_SNAPSHOT_ENGINE_METADATA_BYTES
    {
        return Err(StorageError::Schema(
            "snapshot engine metadata is invalid or too large".into(),
        ));
    }
    serde_json::from_str::<serde_json::Value>(&metadata.payload_json)?;
    Ok(())
}

fn snapshot_count(file: &SnapshotFile, identity: &DatabaseSnapshotIdentity) -> usize {
    file.records
        .iter()
        .filter(|record| record.identity == *identity && record.kind != DatabaseSnapshotObjectKind::Staging)
        .count()
}

fn ensure_unique_record(
    file: &SnapshotFile,
    identity: &DatabaseSnapshotIdentity,
    name: &str,
) -> Result<(), StorageError> {
    if file
        .records
        .iter()
        .any(|record| record.identity == *identity && record.name == name)
    {
        return Err(StorageError::Schema("snapshot metadata name already exists".into()));
    }
    Ok(())
}

fn find_intent_index(
    file: &SnapshotFile,
    identity: &DatabaseSnapshotIdentity,
    id: Uuid,
) -> Result<usize, StorageError> {
    file.intents
        .iter()
        .position(|intent| intent.id == id && intent.identity == *identity)
        .ok_or_else(|| StorageError::Schema("snapshot intent is missing or belongs to another database".into()))
}

fn find_intent_mut<'a>(
    file: &'a mut SnapshotFile,
    identity: &DatabaseSnapshotIdentity,
    id: Uuid,
) -> Result<&'a mut DatabaseSnapshotIntent, StorageError> {
    let index = find_intent_index(file, identity, id)?;
    Ok(&mut file.intents[index])
}
