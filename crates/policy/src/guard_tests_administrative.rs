use super::*;
use crate::approval::AutoApproveSink;
use crate::guard::AdministrativeOperation;
use std::sync::atomic::AtomicBool;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

fn agent() -> Principal {
    Principal::Agent {
        token: "token".into(),
        client: None,
        model: None,
    }
}

fn guard(
    principal: Principal,
    read_only: bool,
    approval: Arc<dyn ApprovalSink>,
    audit: Arc<SequenceAuditSink>,
    audit_state: Arc<AuditState>,
) -> PolicyGuard {
    let mut ctx = context(
        principal,
        Environment::Local,
        PolicyConfig::default(),
        approval,
        audit,
        audit_state,
    );
    ctx.read_only = read_only;
    PolicyGuard::new(Arc::new(PanickingConn), ctx)
}

fn control() -> OperationControl {
    OperationControl::new(CancellationToken::new(), None)
}

async fn run(
    guard: &PolicyGuard,
    operation: AdministrativeOperation,
    ran: &Arc<AtomicUsize>,
) -> Result<(), DriverError> {
    let ran = ran.clone();
    guard
        .run_administrative(operation, &control(), async move {
            ran.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .await
}

fn statuses(audit: &SequenceAuditSink) -> Vec<(AuditRecordPhase, AuditTerminalStatus)> {
    audit
        .events
        .lock()
        .expect("event lock")
        .iter()
        .inspect(|event| assert_eq!(event.operation_class, AuditOperationClass::Administrative))
        .map(|event| (event.phase, event.terminal_status))
        .collect()
}

#[tokio::test]
async fn a_backup_on_a_read_only_connection_runs_without_approval_and_is_audited() {
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let calls = Arc::new(AtomicUsize::new(0));
    let approval = Arc::new(CountingApprovalSink { calls: calls.clone() });
    let guard = guard(
        Principal::human_gui(),
        true,
        approval,
        audit.clone(),
        Arc::new(AuditState::new()),
    );
    let ran = Arc::new(AtomicUsize::new(0));

    run(&guard, AdministrativeOperation::Backup, &ran)
        .await
        .expect("backup");

    assert_eq!(ran.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        statuses(&audit),
        [
            (AuditRecordPhase::Intent, AuditTerminalStatus::Pending),
            (AuditRecordPhase::Outcome, AuditTerminalStatus::Succeeded),
        ]
    );
}

#[tokio::test]
async fn a_subscription_on_a_read_only_connection_runs_without_approval_and_is_audited() {
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let calls = Arc::new(AtomicUsize::new(0));
    let approval = Arc::new(CountingApprovalSink { calls: calls.clone() });
    let guard = guard(
        Principal::human_gui(),
        true,
        approval,
        audit.clone(),
        Arc::new(AuditState::new()),
    );
    let ran = Arc::new(AtomicUsize::new(0));

    run(&guard, AdministrativeOperation::Subscribe, &ran)
        .await
        .expect("subscribe");

    assert_eq!(ran.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        statuses(&audit),
        [
            (AuditRecordPhase::Intent, AuditTerminalStatus::Pending),
            (AuditRecordPhase::Outcome, AuditTerminalStatus::Succeeded),
        ]
    );
}

#[tokio::test]
async fn snapshot_listing_is_read_only_and_audited() {
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let calls = Arc::new(AtomicUsize::new(0));
    let approval = Arc::new(CountingApprovalSink { calls: calls.clone() });
    let guard = guard(
        Principal::human_gui(),
        true,
        approval,
        audit.clone(),
        Arc::new(AuditState::new()),
    );
    let ran = Arc::new(AtomicUsize::new(0));

    run(&guard, AdministrativeOperation::SnapshotList, &ran)
        .await
        .expect("snapshot list");

    assert_eq!(ran.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        statuses(&audit),
        [
            (AuditRecordPhase::Intent, AuditTerminalStatus::Pending),
            (AuditRecordPhase::Outcome, AuditTerminalStatus::Succeeded),
        ]
    );
}

#[tokio::test]
async fn agents_cannot_back_up_restore_or_subscribe() {
    for operation in [
        AdministrativeOperation::Backup,
        AdministrativeOperation::Restore,
        AdministrativeOperation::Subscribe,
        AdministrativeOperation::SnapshotCreate,
        AdministrativeOperation::SnapshotList,
        AdministrativeOperation::SnapshotRestore,
        AdministrativeOperation::SnapshotDelete,
        AdministrativeOperation::SnapshotRecover,
    ] {
        let audit = Arc::new(SequenceAuditSink::new(vec![]));
        let guard = guard(
            agent(),
            false,
            Arc::new(AutoApproveSink),
            audit.clone(),
            Arc::new(AuditState::new()),
        );
        let ran = Arc::new(AtomicUsize::new(0));

        let error = run(&guard, operation, &ran).await.expect_err("agent refused");

        assert!(
            matches!(error, DriverError::PolicyDenied(_)),
            "{operation:?}: {error:?}"
        );
        assert_eq!(ran.load(Ordering::SeqCst), 0);
        assert_eq!(
            statuses(&audit),
            [(AuditRecordPhase::Outcome, AuditTerminalStatus::Denied)]
        );
    }
}

#[tokio::test]
async fn snapshot_mutations_on_read_only_connections_are_refused_before_dispatch() {
    for operation in [
        AdministrativeOperation::SnapshotCreate,
        AdministrativeOperation::SnapshotRestore,
        AdministrativeOperation::SnapshotDelete,
    ] {
        let audit = Arc::new(SequenceAuditSink::new(vec![]));
        let guard = guard(
            Principal::human_gui(),
            true,
            Arc::new(AutoApproveSink),
            audit.clone(),
            Arc::new(AuditState::new()),
        );
        let ran = Arc::new(AtomicUsize::new(0));

        let error = run(&guard, operation, &ran)
            .await
            .expect_err("read-only snapshot mutation refused");

        assert!(
            matches!(error, DriverError::PolicyDenied(_)),
            "{operation:?}: {error:?}"
        );
        assert_eq!(ran.load(Ordering::SeqCst), 0);
        assert_eq!(
            statuses(&audit),
            [(AuditRecordPhase::Outcome, AuditTerminalStatus::Denied)]
        );
    }
}

#[tokio::test]
async fn snapshot_recovery_has_its_own_audited_read_only_operation() {
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let calls = Arc::new(AtomicUsize::new(0));
    let approval = Arc::new(CountingApprovalSink { calls: calls.clone() });
    let guard = guard(
        Principal::human_gui(),
        true,
        approval,
        audit.clone(),
        Arc::new(AuditState::new()),
    );
    let ran = Arc::new(AtomicUsize::new(0));

    run(&guard, AdministrativeOperation::SnapshotRecover, &ran)
        .await
        .expect("snapshot recovery on a read-only profile");

    assert_eq!(ran.load(Ordering::SeqCst), 1);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        audit.events.lock().expect("event lock")[0].decision_rule,
        "administrative_snapshot_recover"
    );
    assert_eq!(
        statuses(&audit),
        [
            (AuditRecordPhase::Intent, AuditTerminalStatus::Pending),
            (AuditRecordPhase::Outcome, AuditTerminalStatus::Succeeded),
        ]
    );
}

#[tokio::test]
async fn connection_administration_finishes_cleanup_after_cancellation() {
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let guard = guard(
        Principal::human_gui(),
        true,
        Arc::new(AutoApproveSink),
        audit,
        Arc::new(AuditState::new()),
    );
    let control = control();
    let started = Arc::new(Notify::new());
    let cleanup_finished = Arc::new(AtomicBool::new(false));
    let operation_control = control.clone();
    let inner_control = operation_control.clone();
    let operation_started = Arc::clone(&started);
    let operation_cleanup_finished = Arc::clone(&cleanup_finished);

    let task = tokio::spawn(async move {
        guard
            .run_administrative_with_connection(
                AdministrativeOperation::SnapshotList,
                &operation_control,
                Arc::new(AtomicBool::new(false)),
                move |_connection| {
                    let cancellation = inner_control.cancellation_token().clone();
                    Box::pin(async move {
                        operation_started.notify_one();
                        cancellation.cancelled().await;
                        operation_cleanup_finished.store(true, Ordering::SeqCst);
                        Err::<(), DriverError>(DriverError::Cancelled)
                    })
                },
            )
            .await
    });

    started.notified().await;
    control.cancellation_token().cancel();
    let result = task.await.expect("administrative operation task");

    assert!(matches!(result, Err(DriverError::Cancelled)));
    assert!(cleanup_finished.load(Ordering::SeqCst));
}

#[tokio::test]
async fn a_restore_on_a_read_only_connection_is_refused() {
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let guard = guard(
        Principal::human_gui(),
        true,
        Arc::new(AutoApproveSink),
        audit.clone(),
        Arc::new(AuditState::new()),
    );
    let ran = Arc::new(AtomicUsize::new(0));

    let error = run(&guard, AdministrativeOperation::Restore, &ran)
        .await
        .expect_err("read-only refused");

    assert!(matches!(error, DriverError::PolicyDenied(_)));
    assert_eq!(ran.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_restore_needs_approval_even_on_a_local_connection() {
    let calls = Arc::new(AtomicUsize::new(0));
    let approved = Arc::new(SequenceApprovalSink {
        calls: calls.clone(),
        outcomes: Mutex::new(vec![ApprovalOutcome::AllowOnce]),
    });
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let guard = guard(
        Principal::human_gui(),
        false,
        approved,
        audit.clone(),
        Arc::new(AuditState::new()),
    );
    let ran = Arc::new(AtomicUsize::new(0));

    run(&guard, AdministrativeOperation::Restore, &ran)
        .await
        .expect("approved restore");
    let error = run(&guard, AdministrativeOperation::Restore, &ran)
        .await
        .expect_err("denied restore");

    assert!(matches!(error, DriverError::PolicyDenied(_)));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(ran.load(Ordering::SeqCst), 1);
    let approvals: Vec<_> = audit
        .events
        .lock()
        .expect("event lock")
        .iter()
        .map(|event| event.approval_outcome)
        .collect();
    assert_eq!(
        approvals,
        [
            AuditApprovalOutcome::Approved,
            AuditApprovalOutcome::Approved,
            AuditApprovalOutcome::Denied
        ]
    );
}

#[tokio::test]
async fn nothing_runs_when_the_intent_cannot_be_recorded() {
    let audit = Arc::new(SequenceAuditSink::new(vec![AuditRecordPhase::Intent]));
    let guard = guard(
        Principal::human_gui(),
        false,
        Arc::new(AutoApproveSink),
        audit,
        Arc::new(AuditState::new()),
    );
    let ran = Arc::new(AtomicUsize::new(0));

    let error = run(&guard, AdministrativeOperation::Backup, &ran)
        .await
        .expect_err("intent failure refuses");

    assert!(matches!(error, DriverError::PolicyDenied(_)));
    assert_eq!(ran.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_cancelled_operation_records_a_cancelled_outcome() {
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let guard = guard(
        Principal::human_gui(),
        false,
        Arc::new(AutoApproveSink),
        audit.clone(),
        Arc::new(AuditState::new()),
    );
    let control = control();
    let token = control.cancellation_token().clone();

    let error = guard
        .run_administrative(AdministrativeOperation::Backup, &control, async move {
            token.cancel();
            std::future::pending::<Result<(), DriverError>>().await
        })
        .await
        .expect_err("cancelled");

    assert!(matches!(error, DriverError::Cancelled));
    assert_eq!(
        statuses(&audit),
        [
            (AuditRecordPhase::Intent, AuditTerminalStatus::Pending),
            (AuditRecordPhase::Outcome, AuditTerminalStatus::Cancelled),
        ]
    );
}

#[tokio::test]
async fn a_cancelled_restore_after_dispatch_is_unknown_and_disables_governed_writes() {
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let state = Arc::new(AuditState::new());
    let guard = guard(
        Principal::human_gui(),
        false,
        Arc::new(AutoApproveSink),
        audit.clone(),
        state.clone(),
    );
    let control = control();
    let token = control.cancellation_token().clone();
    let dispatched = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mark_dispatched = dispatched.clone();

    let error = guard
        .run_administrative_with_dispatch(AdministrativeOperation::Restore, &control, dispatched, async move {
            mark_dispatched.store(true, std::sync::atomic::Ordering::Release);
            token.cancel();
            std::future::pending::<Result<(), DriverError>>().await
        })
        .await
        .expect_err("restore outcome is unknown");

    assert!(matches!(error, DriverError::OperationOutcomeUnknown { .. }));
    assert!(state.governed_writes_disabled());
    assert_eq!(
        statuses(&audit),
        [
            (AuditRecordPhase::Intent, AuditTerminalStatus::Pending),
            (AuditRecordPhase::Outcome, AuditTerminalStatus::Unknown),
        ]
    );
}

#[tokio::test]
async fn a_dispatched_snapshot_mutation_with_a_failed_outcome_is_unknown() {
    for operation in [
        AdministrativeOperation::SnapshotCreate,
        AdministrativeOperation::SnapshotRestore,
        AdministrativeOperation::SnapshotDelete,
    ] {
        let audit = Arc::new(SequenceAuditSink::new(vec![]));
        let state = Arc::new(AuditState::new());
        let guard = guard(
            Principal::human_gui(),
            false,
            Arc::new(AutoApproveSink),
            audit.clone(),
            state.clone(),
        );
        let dispatched = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mark_dispatched = dispatched.clone();

        let error = guard
            .run_administrative_with_dispatch(operation, &control(), dispatched, async move {
                mark_dispatched.store(true, std::sync::atomic::Ordering::Release);
                Err::<(), _>(DriverError::Internal("server acknowledgement lost".into()))
            })
            .await
            .expect_err("the mutation outcome is unknown");

        assert!(
            matches!(error, DriverError::OperationOutcomeUnknown { .. }),
            "{operation:?}: {error:?}"
        );
        assert!(state.governed_writes_disabled());
        assert_eq!(
            statuses(&audit),
            [
                (AuditRecordPhase::Intent, AuditTerminalStatus::Pending),
                (AuditRecordPhase::Outcome, AuditTerminalStatus::Unknown),
            ]
        );
    }
}

#[tokio::test]
async fn read_only_snapshot_action_is_refused_before_raw_connection_access() {
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let ran = Arc::new(AtomicUsize::new(0));
    let guard = guard(
        Principal::human_gui(),
        true,
        Arc::new(AutoApproveSink),
        audit.clone(),
        Arc::new(AuditState::new()),
    );
    let called = ran.clone();
    let dispatched = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let error = guard
        .run_administrative_with_connection(
            AdministrativeOperation::SnapshotCreate,
            &control(),
            dispatched,
            move |connection| {
                Box::pin(async move {
                    let _ = connection.supports_server_cancellation();
                    called.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                })
            },
        )
        .await
        .expect_err("read-only connections cannot take snapshots");

    assert!(matches!(error, DriverError::PolicyDenied(_)));
    assert_eq!(ran.load(Ordering::SeqCst), 0);
    assert!(
        audit
            .events
            .lock()
            .expect("event lock")
            .iter()
            .any(|event| event.terminal_status == AuditTerminalStatus::Denied)
    );
}

#[tokio::test]
async fn cancelling_a_restore_before_dispatch_keeps_the_session_available() {
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let state = Arc::new(AuditState::new());
    let guard = guard(
        Principal::human_gui(),
        false,
        Arc::new(AutoApproveSink),
        audit.clone(),
        state.clone(),
    );
    let control = control();
    let token = control.cancellation_token().clone();
    let dispatched = Arc::new(std::sync::atomic::AtomicBool::new(false));

    let error = guard
        .run_administrative_with_dispatch(AdministrativeOperation::Restore, &control, dispatched, async move {
            token.cancel();
            std::future::pending::<Result<(), DriverError>>().await
        })
        .await
        .expect_err("cancelled before dispatch");

    assert!(matches!(error, DriverError::Cancelled));
    assert!(!state.governed_writes_disabled());
    assert_eq!(
        statuses(&audit),
        [
            (AuditRecordPhase::Intent, AuditTerminalStatus::Pending),
            (AuditRecordPhase::Outcome, AuditTerminalStatus::Cancelled),
        ]
    );
}

#[tokio::test]
async fn a_timed_out_restore_after_dispatch_is_unknown_and_disables_governed_writes() {
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let state = Arc::new(AuditState::new());
    let guard = guard(
        Principal::human_gui(),
        false,
        Arc::new(AutoApproveSink),
        audit.clone(),
        state.clone(),
    );
    let control = OperationControl::new(
        CancellationToken::new(),
        Some(tokio::time::Instant::now() + std::time::Duration::from_secs(1)),
    );
    let dispatched = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mark_dispatched = dispatched.clone();

    let error = guard
        .run_administrative_with_dispatch(AdministrativeOperation::Restore, &control, dispatched, async move {
            mark_dispatched.store(true, std::sync::atomic::Ordering::Release);
            std::future::pending::<Result<(), DriverError>>().await
        })
        .await
        .expect_err("restore outcome is unknown");

    assert!(matches!(error, DriverError::OperationOutcomeUnknown { .. }));
    assert!(state.governed_writes_disabled());
    assert_eq!(
        statuses(&audit),
        [
            (AuditRecordPhase::Intent, AuditTerminalStatus::Pending),
            (AuditRecordPhase::Outcome, AuditTerminalStatus::Unknown),
        ]
    );
}

#[tokio::test]
async fn a_failed_restore_after_dispatch_is_unknown_and_disables_governed_writes() {
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let state = Arc::new(AuditState::new());
    let guard = guard(
        Principal::human_gui(),
        false,
        Arc::new(AutoApproveSink),
        audit.clone(),
        state.clone(),
    );
    let dispatched = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mark_dispatched = dispatched.clone();

    let error = guard
        .run_administrative_with_dispatch(AdministrativeOperation::Restore, &control(), dispatched, async move {
            mark_dispatched.store(true, std::sync::atomic::Ordering::Release);
            Err::<(), _>(DriverError::Internal("pg_restore exited unsuccessfully".into()))
        })
        .await
        .expect_err("restore outcome is unknown");

    assert!(matches!(error, DriverError::OperationOutcomeUnknown { .. }));
    assert!(state.governed_writes_disabled());
    assert_eq!(
        statuses(&audit),
        [
            (AuditRecordPhase::Intent, AuditTerminalStatus::Pending),
            (AuditRecordPhase::Outcome, AuditTerminalStatus::Unknown),
        ]
    );
}

#[tokio::test]
async fn a_completed_restore_disarms_the_pending_write_guard() {
    let state = Arc::new(AuditState::new());
    let guard = guard(
        Principal::human_gui(),
        false,
        Arc::new(AutoApproveSink),
        Arc::new(SequenceAuditSink::new(vec![])),
        state.clone(),
    );
    let dispatched = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mark_dispatched = dispatched.clone();

    guard
        .run_administrative_with_dispatch(AdministrativeOperation::Restore, &control(), dispatched, async move {
            mark_dispatched.store(true, std::sync::atomic::Ordering::Release);
            Ok(())
        })
        .await
        .expect("restore");

    assert!(!state.governed_writes_disabled());
}

#[tokio::test]
async fn dropping_a_started_restore_disables_governed_writes() {
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let state = Arc::new(AuditState::new());
    let guard = guard(
        Principal::human_gui(),
        false,
        Arc::new(AutoApproveSink),
        audit,
        state.clone(),
    );
    let dispatched = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mark_dispatched = dispatched.clone();
    let observe_dispatch = dispatched.clone();
    let control = control();
    let task = tokio::spawn(async move {
        guard
            .run_administrative_with_dispatch(AdministrativeOperation::Restore, &control, dispatched, async move {
                mark_dispatched.store(true, std::sync::atomic::Ordering::Release);
                std::future::pending::<Result<(), DriverError>>().await
            })
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while !observe_dispatch.load(std::sync::atomic::Ordering::Acquire) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("restore dispatch");
    task.abort();
    let _ = task.await;

    assert!(state.governed_writes_disabled());
}

#[tokio::test]
async fn a_lost_outcome_fails_the_operation_and_disables_governed_writes() {
    let audit_state = Arc::new(AuditState::new());
    let audit = Arc::new(SequenceAuditSink::new(vec![AuditRecordPhase::Outcome]));
    let guard = guard(
        Principal::human_gui(),
        false,
        Arc::new(AutoApproveSink),
        audit,
        audit_state.clone(),
    );
    let ran = Arc::new(AtomicUsize::new(0));

    let error = run(&guard, AdministrativeOperation::Backup, &ran)
        .await
        .expect_err("outcome failure");

    assert!(matches!(error, DriverError::Internal(_)));
    assert_eq!(ran.load(Ordering::SeqCst), 1);
    assert!(audit_state.governed_writes_disabled());
}

#[tokio::test]
async fn a_denied_cell_expression_never_reaches_the_driver_and_is_audited() {
    use bookie_core::sql_dialect::{ColumnReset, build_keyed_column_reset};
    let columns = [column("id", true), column("note", false)];
    let (sql, _) = build_keyed_column_reset(
        "postgres",
        None,
        "items",
        &columns,
        1,
        &ColumnReset::Expression("pg_read_file('/etc/passwd')".into()),
        &[bookie_core::Value::Int(1)],
    )
    .expect("statement");
    let executes = Arc::new(AtomicUsize::new(0));
    let audit = Arc::new(SequenceAuditSink::new(vec![]));
    let guard = PolicyGuard::new(
        connection(executes.clone(), Arc::new(AtomicUsize::new(0))),
        context(
            Principal::human_gui(),
            Environment::Local,
            PolicyConfig::default(),
            Arc::new(crate::approval::DenyApprovalSink),
            audit.clone(),
            Arc::new(AuditState::new()),
        ),
    );

    let error = guard.execute(&sql).await.expect_err("the expression must be refused");

    assert!(matches!(error, DriverError::PolicyDenied(_)), "{error:?}");
    assert_eq!(executes.load(Ordering::SeqCst), 0);
    let events = audit.events.lock().expect("audit events");
    assert_eq!(
        events.last().expect("terminal").terminal_status,
        AuditTerminalStatus::Denied
    );
}

fn column(name: &str, primary_key: bool) -> bookie_core::ColumnInfo {
    bookie_core::ColumnInfo {
        name: name.into(),
        data_type: "text".into(),
        nullable: !primary_key,
        primary_key,
        is_auto_increment: false,
        default_value: None,
        is_generated: false,
        comment: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    }
}
