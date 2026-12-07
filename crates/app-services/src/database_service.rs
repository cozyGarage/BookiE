use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use bookie_core::{ConnectOptions, Connection, DatabaseDriver, DriverError, Environment};
use bookie_policy::{
    AuditAdministrativeAction, AuditEvent, AuditRecordPhase, AuditState, AuditTerminalStatus, DenyApprovalSink,
    GuardContext, NullAuditSink, PolicyConfig, PolicyGuard, Principal,
};
use bookie_storage::AuditJournal;
use bookie_transport::{OpenSshEnvironment, SshEnvironment, SshRoute, Tunnel};

use super::connection_monitor;
use super::open_failure::OpenFailure;
use crate::config_io::xdg_config_path;

mod policy_loading;
use policy_loading::{load_policy, load_policy_file};

pub use crate::connection_identity::ConnectionIdentity;

pub(super) struct EntryInner {
    pub(super) connection: Arc<dyn Connection>,
    pub(super) tunnel: Option<Tunnel>,
    pub(super) health: ConnectionHealth,
    pub(super) audit_state: Arc<AuditState>,
}

#[derive(Debug, Clone)]
pub struct ConnectionMetadata {
    pub id: Uuid,
    pub name: String,
    pub driver_id: String,
    pub environment: Environment,
    pub read_only: bool,
    pub server_version: Option<String>,
    pub query_timeout_secs: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionOverview {
    pub name: String,
    pub driver_id: String,
    pub environment: Environment,
    pub health: ConnectionHealth,
    pub tunnel: TunnelState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TunnelState {
    Direct,
    Open,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionHealth {
    Healthy,
    Reconnecting { attempt: u32 },
    Failed { reason: OpenFailure },
}

#[derive(Clone)]
pub struct ReconnectParams {
    pub driver: Arc<dyn DatabaseDriver>,
    pub opts: ConnectOptions,
    pub ssh: Option<SshRoute>,
    pub environment: SshEnvironment,
}

/// Builds the same audited policy wrapper used by active connections for
/// connection bootstrap reads. A candidate is not registered yet, but its
/// metadata reads still belong to the durable audit journal.
#[derive(Clone)]
pub struct CandidateGuardFactory {
    policy: Option<Arc<PolicyConfig>>,
    approval: Arc<dyn bookie_policy::ApprovalSink>,
    audit: Arc<dyn bookie_policy::AuditSink>,
    audit_state: Arc<AuditState>,
    unresolved_connection_ids: Arc<HashSet<Uuid>>,
}

impl CandidateGuardFactory {
    pub fn guard(
        &self,
        connection: Arc<dyn Connection>,
        metadata: &ConnectionMetadata,
        principal: Principal,
    ) -> Result<PolicyGuard, OpenFailure> {
        let policy = self.policy.clone().ok_or(OpenFailure::PolicyUnavailable)?;
        Ok(PolicyGuard::new(
            connection,
            GuardContext {
                connection_id: metadata.id,
                connection_name: metadata.name.clone(),
                driver_id: metadata.driver_id.clone(),
                environment: metadata.environment,
                read_only: metadata.read_only,
                principal,
                policy,
                approval: self.approval.clone(),
                audit: self.audit.clone(),
                audit_state: Arc::new(self.connection_audit_state(metadata.id)),
            },
        ))
    }
}

impl CandidateGuardFactory {
    fn connection_audit_state(&self, id: Uuid) -> AuditState {
        self.audit_state
            .new_connection_generation_with_writes_disabled(self.unresolved_connection_ids.contains(&id))
    }
}

struct Entry {
    generation: Uuid,
    inner: Arc<Mutex<EntryInner>>,
    metadata: ConnectionMetadata,
    reconnect: ReconnectParams,
    read_only: bool,
    environment: Environment,
    cancel: CancellationToken,
    fault: Arc<Notify>,
    _monitor: tokio::task::JoinHandle<()>,
}

struct ConnectionActivation {
    id: Uuid,
    metadata: ConnectionMetadata,
    connection: Arc<dyn Connection>,
    tunnel: Option<Tunnel>,
    read_only: bool,
    params: ReconnectParams,
    snapshot_reconnection: bool,
    outcome_uncertain: bool,
}

pub struct DatabaseSnapshotMaintenance<'a> {
    service: &'a DatabaseService,
    connection_id: Uuid,
    metadata: ConnectionMetadata,
    reconnect: ReconnectParams,
}

impl DatabaseSnapshotMaintenance<'_> {
    pub async fn close_connection(&self) -> Result<(), DriverError> {
        self.service.close_and_wait_inner(self.connection_id, true).await
    }

    pub async fn reconnect(
        &self,
        control: &bookie_core::OperationControl,
        outcome_uncertain: bool,
    ) -> Result<Uuid, DriverError> {
        let token = control.cancellation_token().clone();
        let (connection, tunnel) = bookie_transport::establish_with_cancellation(
            &*self.reconnect.driver,
            self.reconnect.opts.clone(),
            self.reconnect.ssh.clone(),
            &self.reconnect.environment,
            token,
        )
        .await
        .map_err(|error| DriverError::Internal(error.to_string()))?;
        self.service
            .activate_snapshot_reconnection(
                self.connection_id,
                self.metadata.clone(),
                Arc::from(connection),
                tunnel,
                self.reconnect.clone(),
                outcome_uncertain,
            )
            .ok_or(DriverError::Disconnected)
    }
}

impl Drop for DatabaseSnapshotMaintenance<'_> {
    fn drop(&mut self) {
        self.service
            .snapshot_maintenance
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.connection_id);
    }
}

/// A driver that panicked left the connection's protocol state
/// unverified, so the next statement on it cannot be trusted. Waking the
/// monitor replaces it instead of waiting for the ping interval to
/// notice, which it may not: a desynchronised connection can still
/// answer a ping.
struct EntryFaultSink {
    connection_id: Uuid,
    fault: Arc<Notify>,
}

impl bookie_policy::ConnectionFaultSink for EntryFaultSink {
    fn connection_became_unusable(&self, operation: &str) {
        tracing::warn!(
            connection_id = %self.connection_id,
            operation,
            "driver stopped mid-operation; replacing the connection"
        );
        self.fault.notify_one();
    }
}

struct AuditRuntime {
    sink: Arc<dyn bookie_policy::AuditSink>,
    journal: Option<Arc<AuditJournal>>,
    available: bool,
    state: Arc<AuditState>,
    unresolved_connection_ids: Arc<HashSet<Uuid>>,
}

impl AuditRuntime {
    fn open_default() -> Self {
        Self::from_journal(AuditJournal::open_default())
    }

    #[cfg(any(test, feature = "test-support"))]
    fn open_path(path: std::path::PathBuf) -> Self {
        Self::from_journal(AuditJournal::open_validated(path))
    }

    fn from_journal(result: Result<AuditJournal, bookie_storage::StorageError>) -> Self {
        match result {
            Ok(journal) => {
                let recovery = journal.recovery();
                let has_unresolved_writes = recovery.has_unresolved_writes();
                let unresolved_connection_ids: HashSet<Uuid> =
                    recovery.unresolved_connection_ids().iter().copied().collect();
                let has_unresolved_global_writes = recovery.has_unresolved_global_writes();
                if has_unresolved_writes {
                    tracing::error!(
                        operations = journal.recovery().unresolved_operation_ids().len(),
                        "unresolved audit write outcomes detected; affected connections remain blocked"
                    );
                }
                let state = if has_unresolved_global_writes {
                    AuditState::with_governed_writes_disabled()
                } else {
                    AuditState::new()
                };
                let journal = Arc::new(journal);
                Self {
                    sink: journal.clone(),
                    journal: Some(journal),
                    available: true,
                    state: Arc::new(state),
                    unresolved_connection_ids: Arc::new(unresolved_connection_ids),
                }
            }
            Err(error) => {
                tracing::error!(%error, "audit journal unavailable; MCP and governed writes are disabled");
                Self::unavailable()
            }
        }
    }

    fn unavailable() -> Self {
        Self {
            sink: Arc::new(NullAuditSink),
            journal: None,
            available: false,
            state: Arc::new(AuditState::with_governed_writes_disabled()),
            unresolved_connection_ids: Arc::new(HashSet::new()),
        }
    }
}

pub struct DatabaseService {
    connections: Mutex<HashMap<Uuid, Entry>>,
    snapshot_maintenance: Mutex<HashSet<Uuid>>,
    policy: Mutex<Option<Arc<PolicyConfig>>>,
    policy_revision: std::sync::atomic::AtomicU64,
    audit: Arc<dyn bookie_policy::AuditSink>,
    audit_journal: Option<Arc<AuditJournal>>,
    audit_available: bool,
    audit_state: Arc<AuditState>,
    unresolved_connection_ids: Arc<HashSet<Uuid>>,
    approval: Mutex<Arc<dyn bookie_policy::ApprovalSink>>,
    ssh_environment: Mutex<SshEnvironment>,
    #[cfg(any(test, feature = "test-support"))]
    _audit_temp_dir: Option<tempfile::TempDir>,
}

impl Default for DatabaseService {
    fn default() -> Self {
        Self::new()
    }
}

impl DatabaseService {
    pub async fn recent_audit(&self, limit: usize) -> Result<Vec<bookie_policy::AuditEvent>, String> {
        let journal = self
            .audit_journal
            .clone()
            .ok_or_else(|| "the audit journal is unavailable".to_string())?;
        journal.recent(limit).await.map_err(|error| error.to_string())
    }

    pub fn new() -> Self {
        let audit = AuditRuntime::open_default();
        Self::with_audit(
            audit,
            #[cfg(any(test, feature = "test-support"))]
            None,
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn new_isolated() -> Self {
        let audit_temp_dir = tempfile::tempdir().unwrap_or_else(|error| {
            tracing::error!(%error, "cannot create the isolated audit directory");
            std::process::abort()
        });
        let audit = AuditRuntime::open_path(audit_temp_dir.path().join("audit.jsonl"));
        Self::with_audit(audit, Some(audit_temp_dir))
    }

    fn with_audit(
        audit: AuditRuntime,
        #[cfg(any(test, feature = "test-support"))] audit_temp_dir: Option<tempfile::TempDir>,
    ) -> Self {
        Self::with_loaded_policy(
            audit,
            load_policy(),
            #[cfg(any(test, feature = "test-support"))]
            audit_temp_dir,
        )
    }

    fn with_loaded_policy(
        audit: AuditRuntime,
        loaded: Result<PolicyConfig, String>,
        #[cfg(any(test, feature = "test-support"))] audit_temp_dir: Option<tempfile::TempDir>,
    ) -> Self {
        let policy = match loaded {
            Ok(policy) => Some(Arc::new(policy)),
            Err(error) => {
                tracing::error!(
                    error = %error,
                    "policy file could not be loaded; database operations and MCP are disabled"
                );
                None
            }
        };
        Self {
            connections: Mutex::new(HashMap::new()),
            snapshot_maintenance: Mutex::new(HashSet::new()),
            policy: Mutex::new(policy),
            policy_revision: std::sync::atomic::AtomicU64::new(0),
            audit: audit.sink,
            audit_journal: audit.journal,
            audit_available: audit.available,
            audit_state: audit.state,
            unresolved_connection_ids: audit.unresolved_connection_ids,
            approval: Mutex::new(Arc::new(DenyApprovalSink)),
            ssh_environment: Mutex::new(SshEnvironment::builtin(bookie_ssh::UnknownHostKey::Refuse)),
            #[cfg(any(test, feature = "test-support"))]
            _audit_temp_dir: audit_temp_dir,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn audit_journal_path_for_test(&self) -> std::path::PathBuf {
        self._audit_temp_dir
            .as_ref()
            .map(|dir| dir.path().join("audit.jsonl"))
            .unwrap_or_default()
    }

    pub fn audit_available(&self) -> bool {
        self.audit_available
    }

    pub fn policy_available(&self) -> bool {
        self.policy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    pub async fn audit_administrative_action(
        &self,
        operation_id: Uuid,
        action: AuditAdministrativeAction,
        phase: AuditRecordPhase,
        terminal_status: AuditTerminalStatus,
        affected_count: usize,
        duration_ms: Option<u64>,
    ) -> Result<(), bookie_policy::AuditError> {
        let event = AuditEvent::administrative_action(
            operation_id,
            action,
            phase,
            terminal_status,
            affected_count,
            duration_ms,
        );
        match self.audit.record(event).await {
            Ok(()) => Ok(()),
            Err(error) => {
                self.audit_state.disable_after_audit_failure();
                Err(error)
            }
        }
    }

    pub async fn audit_result_compare(
        &self,
        operation_id: Uuid,
        connection: bookie_policy::AuditConnectionContext,
        phase: AuditRecordPhase,
        terminal_status: AuditTerminalStatus,
        differing_rows: usize,
        duration_ms: Option<u64>,
    ) -> Result<(), bookie_policy::AuditError> {
        let event = AuditEvent::result_compare(
            operation_id,
            connection,
            phase,
            terminal_status,
            differing_rows,
            duration_ms,
        );
        self.audit.record(event).await
    }

    /// Whether a prior governed operation has an unresolved outcome.  The UI
    /// uses this to stop a connection transition after cancelling running
    /// work: switching databases must not hide a newly ambiguous write.
    pub fn governed_writes_disabled(&self, id: Uuid) -> bool {
        if self.audit_state.governed_writes_disabled() || self.unresolved_connection_ids.contains(&id) {
            return true;
        }
        self.connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&id)
            .and_then(|entry| {
                entry
                    .inner
                    .lock()
                    .ok()
                    .map(|inner| inner.audit_state.governed_writes_disabled())
            })
            .unwrap_or(false)
    }

    pub fn ssh_environment(&self) -> SshEnvironment {
        self.ssh_environment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn ssh_environment_for_connection(
        &self,
        saved: &bookie_storage::SavedConnection,
        principal: bookie_policy::Principal,
    ) -> SshEnvironment {
        self.ssh_environment()
            .with_audit(bookie_transport::TransportAuditContext::new(
                self.audit.clone(),
                self.audit_state.clone(),
                principal,
                saved.id,
                saved.name.clone(),
                saved.environment,
                saved.driver_id.clone(),
            ))
    }

    pub fn transport_audit_factory(&self) -> bookie_transport::TransportAuditFactory {
        bookie_transport::TransportAuditFactory::new(self.audit.clone(), self.audit_state.clone())
    }

    pub fn candidate_guard_factory(&self) -> CandidateGuardFactory {
        CandidateGuardFactory {
            policy: self
                .policy
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            approval: self
                .approval
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            audit: self.audit.clone(),
            audit_state: self.audit_state.clone(),
            unresolved_connection_ids: self.unresolved_connection_ids.clone(),
        }
    }

    pub fn enable_system_openssh(&self, openssh: OpenSshEnvironment) {
        self.ssh_environment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .openssh = Some(openssh);
    }

    pub fn enable_system_openssh_on_demand(&self) {
        self.ssh_environment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .system_openssh_on_demand = true;
    }

    pub fn enable_builtin_ssh_prompter(&self, prompter: Arc<dyn bookie_ssh::openssh::Prompter>) {
        self.ssh_environment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_builtin_prompter(prompter);
    }

    pub fn set_approval_sink(&self, sink: Arc<dyn bookie_policy::ApprovalSink>) {
        *self.approval.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = sink;
    }

    pub fn reload_policy(&self) -> Result<(), String> {
        let path = xdg_config_path("policy.toml").ok_or("neither XDG_CONFIG_HOME nor HOME is set")?;
        self.reload_policy_file(&path)
    }

    fn reload_policy_file(&self, path: &std::path::Path) -> Result<(), String> {
        let next = load_policy_file(path)?;
        *self.policy.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::new(next));
        self.policy_revision.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        tracing::info!("policy reloaded");
        Ok(())
    }

    /// Whether some window already owns the saved connection `id`. Callers
    /// must check this before activating: two windows opening the same
    /// saved connection would otherwise silently overwrite each other's
    /// entry, so a caller that steals a live entry can leave the other
    /// window's connection handle answering for a session it no longer
    /// owns.
    pub fn is_active(&self, id: Uuid) -> bool {
        let maintenance = self
            .snapshot_maintenance
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        maintenance.contains(&id)
            || self
                .connections
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&id)
    }

    pub fn begin_snapshot_maintenance(&self, id: Uuid) -> Result<DatabaseSnapshotMaintenance<'_>, DriverError> {
        let mut maintenance = self
            .snapshot_maintenance
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if maintenance.contains(&id) {
            return Err(DriverError::PolicyDenied(
                "a snapshot operation is already active for this connection".into(),
            ));
        }
        let entries = self
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = entries.get(&id).ok_or(DriverError::Disconnected)?;
        maintenance.insert(id);
        Ok(DatabaseSnapshotMaintenance {
            service: self,
            connection_id: id,
            metadata: entry.metadata.clone(),
            reconnect: entry.reconnect.clone(),
        })
    }

    /// Register a fully validated connection and give it focus. Callers must
    /// prepare the connection before this method: activation itself does no
    /// I/O and is the final step of a connection switch. Activation is
    /// additive. A caller that means to replace a connection closes the
    /// previous one itself, so ownership is never dropped as a side effect
    /// of opening something else.
    ///
    /// Returns `false` without registering anything when `id` is already
    /// active. `connection` and `tunnel` are dropped in that case -- this
    /// consumes them either way, so refusal alone is enough to close them.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn activate(
        &self,
        id: Uuid,
        metadata: ConnectionMetadata,
        connection: Box<dyn Connection>,
        tunnel: Option<Tunnel>,
        read_only: bool,
        params: ReconnectParams,
    ) -> bool {
        self.activate_shared(id, metadata, Arc::from(connection), tunnel, read_only, params)
            .is_some()
    }

    pub(crate) fn activate_shared(
        &self,
        id: Uuid,
        metadata: ConnectionMetadata,
        connection: Arc<dyn Connection>,
        tunnel: Option<Tunnel>,
        read_only: bool,
        params: ReconnectParams,
    ) -> Option<Uuid> {
        self.activate_shared_inner(ConnectionActivation {
            id,
            metadata,
            connection,
            tunnel,
            read_only,
            params,
            snapshot_reconnection: false,
            outcome_uncertain: false,
        })
    }

    fn activate_snapshot_reconnection(
        &self,
        id: Uuid,
        metadata: ConnectionMetadata,
        connection: Arc<dyn Connection>,
        tunnel: Option<Tunnel>,
        params: ReconnectParams,
        outcome_uncertain: bool,
    ) -> Option<Uuid> {
        self.activate_shared_inner(ConnectionActivation {
            id,
            read_only: metadata.read_only,
            metadata,
            connection,
            tunnel,
            params,
            snapshot_reconnection: true,
            outcome_uncertain,
        })
    }

    fn activate_shared_inner(&self, activation: ConnectionActivation) -> Option<Uuid> {
        let ConnectionActivation {
            id,
            metadata,
            connection,
            tunnel,
            read_only,
            params,
            snapshot_reconnection,
            outcome_uncertain,
        } = activation;
        let maintenance = self
            .snapshot_maintenance
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if maintenance.contains(&id) != snapshot_reconnection {
            return None;
        }
        let mut connections = self
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if connections.contains_key(&id) {
            return None;
        }
        let fault = Arc::new(Notify::new());
        connection.attach_fault_notify(Arc::clone(&fault));
        let arc = connection;
        let environment = metadata.environment;
        let inner = Arc::new(Mutex::new(EntryInner {
            connection: arc,
            tunnel,
            health: ConnectionHealth::Healthy,
            audit_state: Arc::new(self.audit_state.new_connection_generation_with_writes_disabled(
                outcome_uncertain || self.unresolved_connection_ids.contains(&id),
            )),
        }));
        let cancel = CancellationToken::new();
        let monitor = tokio::spawn(connection_monitor::run(
            inner.clone(),
            params.clone(),
            cancel.clone(),
            fault.clone(),
        ));
        let generation = Uuid::new_v4();
        let entry = Entry {
            generation,
            inner,
            metadata,
            reconnect: params,
            read_only,
            environment,
            cancel,
            fault,
            _monitor: monitor,
        };
        connections.insert(id, entry);
        Some(generation)
    }

    pub fn session_epoch(&self, id: Uuid) -> Option<String> {
        let generation = self
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&id)
            .map(|entry| entry.generation)?;
        let revision = self.policy_revision.load(std::sync::atomic::Ordering::Acquire);
        Some(format!("{generation}:{revision}"))
    }

    pub fn metadata(&self, id: Uuid) -> Option<ConnectionMetadata> {
        let entries = self
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        entries.get(&id).map(|e| e.metadata.clone())
    }

    pub fn all_connections(&self) -> Vec<ConnectionMetadata> {
        let entries = self
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut out: Vec<_> = entries.values().map(|e| e.metadata.clone()).collect();
        out.sort_by_key(|connection| connection.name.to_lowercase());
        out
    }

    pub fn connection_overview(&self) -> Vec<ConnectionOverview> {
        let entries = self
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut out: Vec<_> = entries
            .values()
            .map(|entry| {
                let inner = entry.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                ConnectionOverview {
                    name: entry.metadata.name.clone(),
                    driver_id: entry.metadata.driver_id.clone(),
                    environment: entry.metadata.environment,
                    health: inner.health.clone(),
                    tunnel: match &inner.tunnel {
                        None => TunnelState::Direct,
                        Some(tunnel) if tunnel.is_closed() => TunnelState::Closed,
                        Some(_) => TunnelState::Open,
                    },
                }
            })
            .collect();
        out.sort_by_key(|connection| connection.name.to_lowercase());
        out
    }

    /// Policy-gated handle. Raw connections are not exposed; the returned
    /// `Arc<dyn Connection>` is always a [`PolicyGuard`].
    pub fn handle(&self, id: Uuid, principal: Principal) -> Option<Arc<dyn Connection>> {
        self.handle_with_identity(id, principal).map(|(handle, _)| handle)
    }

    pub fn guard_with_identity(
        &self,
        id: Uuid,
        principal: Principal,
    ) -> Option<(Arc<PolicyGuard>, ConnectionIdentity)> {
        self.build_guard_with_identity(id, principal, None, None)
            .map(|(guard, identity)| (Arc::new(guard), identity))
    }

    pub fn handle_for_driver(&self, id: Uuid, principal: Principal, driver_id: &str) -> Option<Arc<dyn Connection>> {
        self.build_guard_with_identity(id, principal, None, Some(driver_id))
            .map(|(guard, _)| Arc::new(guard) as Arc<dyn Connection>)
    }

    /// The same guarded handle as [`handle`], kept as its concrete type so
    /// a caller can open a scoped bulk insert on it. It is the same
    /// `PolicyGuard`; nothing here reaches the driver underneath.
    pub fn guard(&self, id: Uuid, principal: Principal) -> Option<Arc<PolicyGuard>> {
        self.guard_with_identity(id, principal).map(|(guard, _)| guard)
    }

    fn handle_with_identity(
        &self,
        id: Uuid,
        principal: Principal,
    ) -> Option<(Arc<dyn Connection>, ConnectionIdentity)> {
        let (guard, identity) = self.guard_with_identity(id, principal)?;
        Some((guard as Arc<dyn Connection>, identity))
    }

    pub(crate) fn guard_for_generation(&self, id: Uuid, generation: Uuid, principal: Principal) -> Option<PolicyGuard> {
        self.build_guard_with_identity(id, principal, Some(generation), None)
            .map(|(guard, _)| guard)
    }

    fn build_guard_with_identity(
        &self,
        id: Uuid,
        principal: Principal,
        generation: Option<Uuid>,
        driver_id: Option<&str>,
    ) -> Option<(PolicyGuard, ConnectionIdentity)> {
        let maintenance = self
            .snapshot_maintenance
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if maintenance.contains(&id) {
            return None;
        }
        let entries = self
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = entries.get(&id)?;
        if generation.is_some_and(|generation| generation != entry.generation) {
            return None;
        }
        if driver_id.is_some_and(|driver_id| driver_id != entry.metadata.driver_id) {
            return None;
        }
        let inner = entry.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let policy = self
            .policy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()?;
        let approval = self
            .approval
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let ctx = GuardContext {
            connection_id: entry.metadata.id,
            connection_name: entry.metadata.name.clone(),
            driver_id: entry.metadata.driver_id.clone(),
            environment: entry.environment,
            read_only: entry.read_only,
            principal,
            policy,
            approval,
            audit: self.audit.clone(),
            audit_state: inner.audit_state.clone(),
        };
        let fault = Arc::new(EntryFaultSink {
            connection_id: entry.metadata.id,
            fault: entry.fault.clone(),
        });
        Some((
            PolicyGuard::new(inner.connection.clone(), ctx).with_fault_sink(fault),
            ConnectionIdentity::from_connection(&inner.connection),
        ))
    }

    /// Alias for [`handle`] with the human GUI principal.
    pub fn get(&self, id: Uuid) -> Option<Arc<dyn Connection>> {
        self.handle(id, Principal::human_gui())
    }

    pub fn get_with_identity(&self, id: Uuid) -> Option<(Arc<dyn Connection>, ConnectionIdentity)> {
        self.handle_with_identity(id, Principal::human_gui())
    }

    pub fn identity(&self, id: Uuid) -> Option<ConnectionIdentity> {
        let entries = self
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = entries.get(&id)?;
        let inner = entry.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Some(ConnectionIdentity::from_connection(&inner.connection))
    }

    pub fn health(&self, id: Uuid) -> Option<ConnectionHealth> {
        let entries = self
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = entries.get(&id)?;
        let inner = entry.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Some(inner.health.clone())
    }

    pub(crate) fn close_generation(&self, id: Uuid, generation: Uuid) {
        let maintenance = self
            .snapshot_maintenance
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if maintenance.contains(&id) {
            return;
        }
        let mut entries = self
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if entries.get(&id).is_some_and(|entry| entry.generation == generation)
            && let Some(entry) = entries.remove(&id)
        {
            entry.cancel.cancel();
        }
    }

    pub fn close(&self, id: Uuid) {
        let maintenance = self
            .snapshot_maintenance
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if maintenance.contains(&id) {
            return;
        }
        let mut entries = self
            .connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = entries.remove(&id) {
            entry.cancel.cancel();
        }
    }

    pub async fn close_and_wait(&self, id: Uuid) -> Result<(), DriverError> {
        self.close_and_wait_inner(id, false).await
    }

    async fn close_and_wait_inner(&self, id: Uuid, allow_snapshot_maintenance: bool) -> Result<(), DriverError> {
        let entry = {
            let maintenance = self
                .snapshot_maintenance
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if maintenance.contains(&id) && !allow_snapshot_maintenance {
                return Err(DriverError::PolicyDenied(
                    "cannot close a connection during its snapshot operation".into(),
                ));
            }
            self.connections
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&id)
        };
        let Some(entry) = entry else {
            return Ok(());
        };
        entry.cancel.cancel();
        let monitor_result = entry._monitor.await;
        let connection = entry
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .connection
            .clone();
        let close_result = tokio::time::timeout(std::time::Duration::from_secs(15), connection.close_shared())
            .await
            .map_err(|_| DriverError::TimedOut)?;
        close_result?;
        monitor_result
            .map_err(|error| DriverError::Internal(format!("connection monitor did not stop cleanly: {error}")))
    }
}

#[cfg(test)]
#[path = "database_service_tests.rs"]
mod tests;
