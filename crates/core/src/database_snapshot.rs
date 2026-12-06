use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::{DriverError, OperationControl};

pub const MAX_MANAGED_SNAPSHOTS_PER_DATABASE: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DatabaseSnapshotObjectKind {
    Snapshot,
    SafetyCopy,
    Staging,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseSnapshotRestoreMode {
    StagedWithSafetyCopy,
    NativeDestructive,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatabaseSnapshotIdentity {
    pub driver_id: String,
    pub server_identity: String,
    pub database_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseSnapshotPreflight {
    pub identity: DatabaseSnapshotIdentity,
    pub can_create: bool,
    pub can_restore: bool,
    pub can_delete: bool,
    pub active_session_count: Option<u32>,
    pub size_estimate_bytes: Option<u64>,
    pub unavailable_reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseSnapshotInfo {
    pub name: String,
    pub kind: DatabaseSnapshotObjectKind,
    pub created_at: Option<String>,
    pub estimated_size_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatabaseSnapshotMetadata {
    pub format_version: u16,
    pub engine_id: String,
    pub payload_json: String,
}

#[async_trait]
pub trait DatabaseSnapshotDispatch: Send + Sync {
    async fn mark_dispatched(&self) -> Result<(), DriverError>;
}

#[async_trait]
pub trait DatabaseSnapshotSession: Send {
    fn identity(&self) -> &DatabaseSnapshotIdentity;
    fn restore_mode(&self) -> DatabaseSnapshotRestoreMode;
    fn generated_name(
        &self,
        kind: DatabaseSnapshotObjectKind,
        operation_id: Uuid,
        created_at: DateTime<Utc>,
    ) -> Result<String, DriverError>;
    async fn preflight(&mut self, control: &OperationControl) -> Result<DatabaseSnapshotPreflight, DriverError>;
    async fn list(&mut self, control: &OperationControl) -> Result<Vec<DatabaseSnapshotInfo>, DriverError>;
    async fn capture_metadata(&mut self, control: &OperationControl) -> Result<DatabaseSnapshotMetadata, DriverError>;
    async fn create(
        &mut self,
        name: &str,
        metadata: &DatabaseSnapshotMetadata,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError>;
    async fn stage_restore(
        &mut self,
        snapshot: &str,
        staging: &str,
        metadata: &DatabaseSnapshotMetadata,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError>;
    async fn verify_staged_restore(
        &mut self,
        staging: &str,
        metadata: &DatabaseSnapshotMetadata,
        control: &OperationControl,
    ) -> Result<(), DriverError>;
    async fn restore_native(
        &mut self,
        _snapshot: &str,
        _metadata: &DatabaseSnapshotMetadata,
        _control: &OperationControl,
        _dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError> {
        Err(DriverError::Unsupported("native database snapshot restore".into()))
    }
    async fn preserve_live_database(
        &mut self,
        source: &str,
        safety_copy: &str,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError>;
    async fn promote_restore(
        &mut self,
        source: &str,
        staging: &str,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError>;
    async fn object_exists(&mut self, name: &str, control: &OperationControl) -> Result<bool, DriverError>;
    async fn undo_live_rename(
        &mut self,
        source: &str,
        safety_copy: &str,
        control: &OperationControl,
    ) -> Result<(), DriverError>;
    async fn discard(&mut self, name: &str, control: &OperationControl) -> Result<(), DriverError>;
    async fn delete(
        &mut self,
        name: &str,
        control: &OperationControl,
        dispatch: &dyn DatabaseSnapshotDispatch,
    ) -> Result<(), DriverError>;
    async fn close(self: Box<Self>) -> Result<(), DriverError>;
}
