use super::*;

#[tokio::test]
async fn a_capped_snapshot_read_that_releases_its_connection_is_audited_as_a_clean_rollback() {
    let h = harness(
        SessionScript {
            capped_releasing_on: Some("SELECT id FROM items"),
            ..SessionScript::default()
        },
        false,
    );
    let mut session = h.guard.open_session().await.expect("open session");
    run(&mut session, "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .expect("read-only transaction begins");
    let control = OperationControl::with_timeout(Duration::from_secs(5));
    let batch = session
        .query_result_sets_bounded_controlled("SELECT id FROM items", &[], 1, 1024, &control)
        .await
        .expect("capped read");
    assert!(batch.truncated);
    assert!(!session.is_usable());

    session.close().await.expect("session closes");

    let events = h.audit.events.lock().expect("event lock");
    let finish = events.last().expect("the snapshot end is audited");
    assert_eq!(finish.phase, AuditRecordPhase::Outcome);
    assert_eq!(finish.terminal_status, AuditTerminalStatus::Succeeded);
    assert_eq!(finish.transaction_outcome, AuditTransactionOutcome::RolledBack);
    assert_eq!(finish.error_category, None);
}

#[tokio::test]
async fn a_snapshot_lost_to_a_disconnect_is_still_audited_as_failed() {
    let h = harness(
        SessionScript {
            disconnect_on: Some("SELECT id FROM items"),
            ..SessionScript::default()
        },
        false,
    );
    let mut session = h.guard.open_session().await.expect("open session");
    run(&mut session, "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .expect("read-only transaction begins");
    let control = OperationControl::with_timeout(Duration::from_secs(5));
    session
        .query_result_sets_bounded_controlled("SELECT id FROM items", &[], 1, 1024, &control)
        .await
        .expect_err("the connection drops");

    session.close().await.expect("session closes");

    let events = h.audit.events.lock().expect("event lock");
    let finish = events.last().expect("the snapshot end is audited");
    assert_eq!(finish.terminal_status, AuditTerminalStatus::Failed);
    assert_eq!(finish.transaction_outcome, AuditTransactionOutcome::RolledBack);
}
