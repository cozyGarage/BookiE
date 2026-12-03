use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use bookie_core::{ConnectOptions, DatabaseDriver, DriverError, ExecResult, QueryResult, TableInfo};

use super::*;

#[tokio::test]
async fn reconnect_does_not_unblock_a_write_with_an_unresolved_journal_outcome() {
    use bookie_policy::{
        AuditOperationClass, AuditRecordPhase, AuditSink, AuditTerminalStatus, GuardContext, PolicyConfig,
    };

    let dir = tempfile::tempdir().expect("audit directory");
    let journal = Arc::new(bookie_storage::AuditJournal::open_validated(dir.path().join("audit.jsonl")).unwrap());
    let connection_id = uuid::Uuid::new_v4();
    let mut intent = bookie_storage::sample_event(bookie_policy::Principal::human_gui());
    intent.connection_id = connection_id;
    intent.operation_class = AuditOperationClass::Mutation;
    intent.phase = AuditRecordPhase::Intent;
    intent.terminal_status = AuditTerminalStatus::Pending;
    journal.record(intent.clone()).await.unwrap();
    intent.phase = AuditRecordPhase::Outcome;
    intent.terminal_status = AuditTerminalStatus::Unknown;
    journal.record(intent).await.unwrap();

    let original_state = Arc::new(AuditState::new());
    let inner = Arc::new(Mutex::new(EntryInner {
        connection: Arc::new(IdleConn {
            attached: Arc::new(Mutex::new(None)),
            pings: Arc::new(AtomicUsize::new(0)),
        }),
        tunnel: None,
        health: ConnectionHealth::Healthy,
        audit_state: original_state.clone(),
    }));
    let fault = Arc::new(Notify::new());
    swap_connection(
        &inner,
        Box::new(IdleConn {
            attached: Arc::new(Mutex::new(None)),
            pings: Arc::new(AtomicUsize::new(0)),
        }),
        None,
        &fault,
    );

    let (replacement, replacement_state) = {
        let entry = inner.lock().expect("entry lock");
        (entry.connection.clone(), entry.audit_state.clone())
    };
    assert!(!Arc::ptr_eq(&original_state, &replacement_state));
    assert!(
        !replacement_state.governed_writes_disabled(),
        "the replacement generation starts clean; the durable journal must still enforce the unresolved outcome"
    );

    let guard = bookie_policy::PolicyGuard::new(
        replacement,
        GuardContext {
            connection_id,
            connection_name: "reconnected fixture".into(),
            driver_id: "postgres".into(),
            environment: bookie_core::Environment::Local,
            read_only: false,
            principal: bookie_policy::Principal::human_gui(),
            policy: Arc::new(PolicyConfig::default()),
            approval: Arc::new(bookie_policy::AutoApproveSink),
            audit: journal,
            audit_state: replacement_state,
        },
    );
    let error = guard
        .execute("INSERT INTO jobs(id) VALUES (1)")
        .await
        .expect_err("reconnect must not authorize another write while the earlier outcome is unresolved");
    assert!(
        matches!(&error, bookie_core::DriverError::PolicyDenied(message) if message.contains("unresolved write outcome")),
        "the journal must deny the replacement write before driver dispatch, got {error:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_closed_tunnel_is_detected_within_one_poll_interval() {
    let closed = Arc::new(AtomicBool::new(false));
    let observed = closed.clone();
    let watcher = tokio::spawn(async move {
        wait_until_closed(|| Some(observed.load(Ordering::SeqCst))).await;
    });
    tokio::task::yield_now().await;
    closed.store(true, Ordering::SeqCst);
    tokio::time::advance(TUNNEL_POLL_INTERVAL).await;
    tokio::time::timeout(TUNNEL_POLL_INTERVAL, watcher)
        .await
        .expect("closed tunnel poll is bounded")
        .expect("watcher task completes");
}

#[test]
fn reconnect_advances_audit_generation_without_clearing_global_lockdown() {
    let journal = Arc::new(AuditState::with_governed_writes_disabled());
    let old_state = Arc::new(journal.new_connection_generation());
    let inner = Arc::new(Mutex::new(EntryInner {
        connection: Arc::new(IdleConn {
            attached: Arc::new(Mutex::new(None)),
            pings: Arc::new(AtomicUsize::new(0)),
        }) as Arc<dyn Connection>,
        tunnel: None,
        health: ConnectionHealth::Healthy,
        audit_state: old_state.clone(),
    }));

    swap_connection(
        &inner,
        Box::new(IdleConn {
            attached: Arc::new(Mutex::new(None)),
            pings: Arc::new(AtomicUsize::new(0)),
        }),
        None,
        &Arc::new(Notify::new()),
    );

    let new_state = inner.lock().unwrap().audit_state.clone();
    assert!(!Arc::ptr_eq(&old_state, &new_state));
    assert!(old_state.governed_writes_disabled());
    assert!(new_state.governed_writes_disabled());
}

struct CountingDriver {
    attempts: Arc<AtomicUsize>,
}

#[async_trait]
impl DatabaseDriver for CountingDriver {
    fn id(&self) -> &'static str {
        "counting"
    }

    fn display_name(&self) -> &'static str {
        "Counting"
    }

    fn default_port(&self) -> u16 {
        0
    }

    async fn connect(&self, _opts: ConnectOptions) -> Result<Box<dyn Connection>, DriverError> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        Err(DriverError::ConnectionRefused)
    }
}

struct RejectingDriver {
    attempts: Arc<AtomicUsize>,
}

#[async_trait]
impl DatabaseDriver for RejectingDriver {
    fn id(&self) -> &'static str {
        "rejecting"
    }

    fn display_name(&self) -> &'static str {
        "Rejecting"
    }

    fn default_port(&self) -> u16 {
        0
    }

    async fn connect(&self, _opts: ConnectOptions) -> Result<Box<dyn Connection>, DriverError> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        Err(DriverError::AuthFailed)
    }
}

#[tokio::test(start_paused = true)]
async fn a_credential_failure_ends_the_retry_loop_and_reports_the_reason() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let inner = Arc::new(Mutex::new(EntryInner {
        connection: Arc::new(IdleConn {
            attached: Arc::new(Mutex::new(None)),
            pings: Arc::new(AtomicUsize::new(0)),
        }) as Arc<dyn Connection>,
        tunnel: None,
        health: ConnectionHealth::Healthy,
        audit_state: Arc::new(AuditState::new()),
    }));
    let params = ReconnectParams {
        driver: Arc::new(RejectingDriver {
            attempts: attempts.clone(),
        }),
        opts: ConnectOptions::default(),
        ssh: None,
        environment: bookie_transport::SshEnvironment::builtin(bookie_ssh::UnknownHostKey::Learn),
    };

    let outcome = reconnect_loop(&inner, &params, &CancellationToken::new(), &Arc::new(Notify::new())).await;

    assert!(outcome.is_err());
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "a wrong password must not be retried forever"
    );
    let health = inner.lock().expect("entry lock").health.clone();
    assert!(
        matches!(
            health,
            ConnectionHealth::Failed {
                reason: crate::open_failure::OpenFailure::Driver(
                    crate::driver_error_presentation::DriverFailurePresentation::AuthFailed
                )
            }
        ),
        "{health:?}"
    );
}

struct IdleConn {
    attached: Arc<Mutex<Option<Arc<Notify>>>>,
    pings: Arc<AtomicUsize>,
}

#[async_trait]
impl Connection for IdleConn {
    async fn list_tables(&self) -> Result<Vec<TableInfo>, DriverError> {
        Ok(vec![])
    }

    async fn fetch_columns(&self, _: Option<&str>, _: &str) -> Result<Vec<bookie_core::ColumnInfo>, DriverError> {
        Ok(vec![])
    }

    async fn fetch_rows(&self, _: Option<&str>, _: &str, _: u64, _: u64) -> Result<QueryResult, DriverError> {
        Err(DriverError::ConnectionRefused)
    }

    async fn query(&self, _: &str) -> Result<QueryResult, DriverError> {
        Err(DriverError::ConnectionRefused)
    }

    async fn execute(&self, _: &str) -> Result<ExecResult, DriverError> {
        Err(DriverError::ConnectionRefused)
    }

    async fn execute_params(&self, _: &str, _: &[bookie_core::Value]) -> Result<ExecResult, DriverError> {
        Err(DriverError::ConnectionRefused)
    }

    async fn execute_in_transaction(&self, _: &[(String, Vec<bookie_core::Value>)]) -> Result<Vec<u64>, DriverError> {
        Err(DriverError::ConnectionRefused)
    }

    async fn ping(&self) -> Result<(), DriverError> {
        self.pings.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn attach_fault_notify(&self, notify: Arc<Notify>) {
        *self.attached.lock().expect("fault lock") = Some(notify);
    }

    async fn close(self: Box<Self>) -> Result<(), DriverError> {
        Ok(())
    }
}

struct ReconnectingDriver {
    attempts: Arc<AtomicUsize>,
    attached: Arc<Mutex<Option<Arc<Notify>>>>,
    pings: Arc<AtomicUsize>,
}

#[async_trait]
impl DatabaseDriver for ReconnectingDriver {
    fn id(&self) -> &'static str {
        "reconnecting"
    }

    fn display_name(&self) -> &'static str {
        "Reconnecting"
    }

    fn default_port(&self) -> u16 {
        0
    }

    async fn connect(&self, _opts: ConnectOptions) -> Result<Box<dyn Connection>, DriverError> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(IdleConn {
            attached: self.attached.clone(),
            pings: self.pings.clone(),
        }))
    }
}

/// A reported fault must not wait for the ping interval, and must
/// not be dismissed by a connection that still answers a ping.
#[tokio::test(start_paused = true)]
async fn a_reported_fault_starts_a_reconnect_before_the_next_ping() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let inner = Arc::new(Mutex::new(EntryInner {
        connection: Arc::new(IdleConn {
            attached: Arc::new(Mutex::new(None)),
            pings: Arc::new(AtomicUsize::new(0)),
        }) as Arc<dyn Connection>,
        tunnel: None,
        health: ConnectionHealth::Healthy,
        audit_state: Arc::new(AuditState::new()),
    }));
    let params = ReconnectParams {
        driver: Arc::new(CountingDriver {
            attempts: attempts.clone(),
        }),
        opts: ConnectOptions::default(),
        ssh: None,
        environment: bookie_transport::SshEnvironment::builtin(bookie_ssh::UnknownHostKey::Learn),
    };
    let cancel = CancellationToken::new();
    let fault = Arc::new(Notify::new());
    let monitor = tokio::spawn(run(inner.clone(), params, cancel.clone(), fault.clone()));

    fault.notify_one();
    tokio::time::sleep(BACKOFF_INITIAL + Duration::from_secs(1)).await;

    assert!(
        attempts.load(Ordering::SeqCst) >= 1,
        "the fault must trigger a reconnect"
    );
    assert!(matches!(
        inner.lock().expect("entry lock").health,
        ConnectionHealth::Reconnecting { .. }
    ));
    cancel.cancel();
    let _ = monitor.await;
}

#[tokio::test(start_paused = true)]
async fn a_reconnected_connection_reports_faults_before_its_next_ping() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let attached = Arc::new(Mutex::new(None));
    let pings = Arc::new(AtomicUsize::new(0));
    let inner = Arc::new(Mutex::new(EntryInner {
        connection: Arc::new(IdleConn {
            attached: Arc::new(Mutex::new(None)),
            pings: pings.clone(),
        }) as Arc<dyn Connection>,
        tunnel: None,
        health: ConnectionHealth::Healthy,
        audit_state: Arc::new(AuditState::new()),
    }));
    let params = ReconnectParams {
        driver: Arc::new(ReconnectingDriver {
            attempts: attempts.clone(),
            attached: attached.clone(),
            pings: pings.clone(),
        }),
        opts: ConnectOptions::default(),
        ssh: None,
        environment: bookie_transport::SshEnvironment::builtin(bookie_ssh::UnknownHostKey::Learn),
    };
    let cancel = CancellationToken::new();
    let fault = Arc::new(Notify::new());
    let monitor = tokio::spawn(run(inner.clone(), params, cancel.clone(), fault.clone()));
    tokio::task::yield_now().await;
    fault.notify_one();
    tokio::task::yield_now().await;
    tokio::time::advance(BACKOFF_INITIAL).await;
    for _ in 0..100 {
        if attempts.load(Ordering::SeqCst) >= 1 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(attempts.load(Ordering::SeqCst), 1);
    let replacement_fault = attached
        .lock()
        .expect("fault lock")
        .clone()
        .expect("replacement connection receives fault notification");
    replacement_fault.notify_one();
    tokio::task::yield_now().await;
    tokio::time::advance(BACKOFF_INITIAL).await;
    for _ in 0..100 {
        if attempts.load(Ordering::SeqCst) >= 2 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(attempts.load(Ordering::SeqCst), 2);
    assert_eq!(pings.load(Ordering::SeqCst), 0);

    assert!(matches!(
        inner.lock().expect("entry lock").health,
        ConnectionHealth::Healthy
    ));
    cancel.cancel();
    let _ = monitor.await;
}
