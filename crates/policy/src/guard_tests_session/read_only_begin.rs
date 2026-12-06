use super::*;

#[tokio::test]
async fn a_read_only_snapshot_is_refused_before_dispatch_on_an_engine_without_one() {
    let h = harness_with_driver(SessionScript::default(), false, "sqlite");
    let mut session = h.guard.open_session().await.expect("open session");

    let error = run(&mut session, "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .await
        .expect_err("this engine has no read-only snapshot");

    assert!(matches!(error, DriverError::PolicyDenied(_)), "{error:?}");
    assert!(!session.transaction_open());
    assert!(h.script.sent.lock().expect("sent lock").is_empty());
}

#[tokio::test]
async fn a_mysql_read_only_begin_with_a_trailing_statement_is_refused() {
    for sql in ["START TRANSACTION READ ONLY; SELECT 1"] {
        let h = harness_with_driver(SessionScript::default(), false, "mysql");
        let mut session = h.guard.open_session().await.expect("open session");

        let error = run(&mut session, sql).await.expect_err(sql);

        assert!(matches!(error, DriverError::PolicyDenied(_)), "{sql}: {error:?}");
        assert!(!session.transaction_open(), "{sql}");
        assert!(h.script.sent.lock().expect("sent lock").is_empty(), "{sql}");
    }
}
