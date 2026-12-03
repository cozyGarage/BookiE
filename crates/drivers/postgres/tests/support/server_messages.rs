#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use bookie_core::{MAX_SERVER_MESSAGES, MessageSeverity, OperationControl, Value};

use crate::{connect, start_pg};

fn control() -> OperationControl {
    OperationControl::with_timeout(std::time::Duration::from_secs(60))
}

#[tokio::test]
#[ignore = "requires docker"]
async fn raise_notice_and_warning_reach_the_batch_messages() {
    let (_c, opts) = start_pg().await;
    let conn = connect(opts).await;

    let batch = conn
        .query_result_sets_controlled(
            "DO $$ BEGIN RAISE NOTICE 'hello %', 'world'; RAISE WARNING 'careful'; END $$",
            &[],
            &control(),
        )
        .await
        .unwrap();
    let messages: Vec<_> = batch.messages.iter().collect();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].severity, MessageSeverity::Notice);
    assert_eq!(messages[0].text, "hello world");
    assert_eq!(messages[0].code.as_deref(), Some("00000"));
    assert_eq!(messages[1].severity, MessageSeverity::Warning);
    assert_eq!(messages[1].text, "careful");
    assert_eq!(messages[1].code.as_deref(), Some("01000"));
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_function_that_raises_several_notices_keeps_their_order_next_to_its_rows() {
    let (_c, opts) = start_pg().await;
    let conn = connect(opts).await;
    conn.execute(
        "CREATE FUNCTION chatty() RETURNS integer LANGUAGE plpgsql AS $$ \
         BEGIN RAISE NOTICE 'one'; RAISE NOTICE 'two'; RAISE INFO 'three'; RETURN 7; END $$",
    )
    .await
    .unwrap();

    let batch = conn
        .query_result_sets_controlled("SELECT chatty() AS n", &[], &control())
        .await
        .unwrap();
    let texts: Vec<&str> = batch.messages.iter().map(|message| message.text.as_str()).collect();
    assert_eq!(texts, ["one", "two", "three"]);
    assert_eq!(batch.result_sets[0].rows, vec![vec![Value::Int(7)]]);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_flood_of_notices_is_capped_with_an_omitted_count() {
    let (_c, opts) = start_pg().await;
    let conn = connect(opts).await;
    let total = MAX_SERVER_MESSAGES + 300;

    let batch = conn
        .query_result_sets_controlled(
            &format!("DO $$ BEGIN FOR i IN 1..{total} LOOP RAISE NOTICE 'n %', i; END LOOP; END $$"),
            &[],
            &control(),
        )
        .await
        .unwrap();
    assert_eq!(batch.messages.len(), MAX_SERVER_MESSAGES);
    assert_eq!(batch.messages.total(), total as u64);
}

#[tokio::test]
#[ignore = "requires docker"]
async fn cursor_fetch_messages_reach_the_result_page_and_do_not_leak() {
    let (_c, opts) = start_pg().await;
    let conn = connect(opts).await;
    conn.execute(
        "CREATE FUNCTION cursor_notice() RETURNS integer LANGUAGE plpgsql AS $$ \
         BEGIN RAISE NOTICE 'cursor notice'; RETURN 7; END $$",
    )
    .await
    .unwrap();
    let mut session = conn.open_session().await.unwrap();
    session
        .query_params_controlled("BEGIN READ ONLY ISOLATION LEVEL REPEATABLE READ", &[], &control())
        .await
        .unwrap();
    let cursor = session
        .open_query_cursor_controlled("SELECT cursor_notice()", &[], &control())
        .await
        .unwrap();
    let page = session
        .fetch_query_cursor_page_controlled(cursor, &control())
        .await
        .unwrap();
    assert_eq!(
        page.messages
            .iter()
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>(),
        ["cursor notice"]
    );
    session.close_query_cursor_controlled(cursor, &control()).await.unwrap();
    session
        .query_params_controlled("ROLLBACK", &[], &control())
        .await
        .unwrap();
    let next = session
        .query_result_sets_params_controlled("SELECT 1", &[], &control())
        .await
        .unwrap();
    assert!(next.messages.is_empty());
}

#[tokio::test]
#[ignore = "requires docker"]
async fn the_next_statement_never_sees_the_previous_statements_notices() {
    let (_c, opts) = start_pg().await;
    let conn = connect(opts).await;

    let first = conn
        .query_result_sets_controlled("DO $$ BEGIN RAISE NOTICE 'only once'; END $$", &[], &control())
        .await
        .unwrap();
    assert_eq!(first.messages.len(), 1);
    let second = conn
        .query_result_sets_controlled("SELECT 1 AS one", &[], &control())
        .await
        .unwrap();
    assert!(second.messages.is_empty());
}

#[tokio::test]
#[ignore = "requires docker"]
async fn successful_checked_transaction_returns_its_notices_and_does_not_leak_them() {
    let (_c, opts) = start_pg().await;
    let conn = connect(opts).await;
    conn.execute("CREATE TABLE message_save(value integer)").await.unwrap();
    conn.execute(
        "CREATE FUNCTION message_save_notice() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN RAISE NOTICE 'saved row %', NEW.value; RETURN NEW; END $$",
    )
    .await
    .unwrap();
    conn.execute(
        "CREATE TRIGGER message_save_notice BEFORE INSERT ON message_save \
         FOR EACH ROW EXECUTE FUNCTION message_save_notice()",
    )
    .await
    .unwrap();

    let saved = conn
        .execute_in_transaction_checked_with_messages_controlled(
            &[("INSERT INTO message_save VALUES ($1)".into(), vec![Value::Int(7)])],
            &[],
            &control(),
        )
        .await
        .unwrap();
    assert_eq!(saved.rows_affected, [1]);
    assert_eq!(
        saved
            .messages
            .iter()
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>(),
        ["saved row 7"]
    );

    let next = conn
        .execute_in_transaction_checked_with_messages_controlled(
            &[("INSERT INTO message_save VALUES ($1)".into(), vec![Value::Int(8)])],
            &[],
            &control(),
        )
        .await
        .unwrap();
    assert_eq!(
        next.messages
            .iter()
            .map(|message| message.text.as_str())
            .collect::<Vec<_>>(),
        ["saved row 8"]
    );
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_session_reads_its_own_notices_and_not_the_previous_statements() {
    let (_c, opts) = start_pg().await;
    let conn = connect(opts).await;
    let mut session = conn.open_session().await.unwrap();

    let first = session
        .query_result_sets_params_controlled("DO $$ BEGIN RAISE NOTICE 'session notice'; END $$", &[], &control())
        .await
        .unwrap();
    assert_eq!(first.messages.iter().next().unwrap().text, "session notice");
    let second = session
        .query_result_sets_params_controlled("SELECT 1", &[], &control())
        .await
        .unwrap();
    assert!(second.messages.is_empty());
}

#[tokio::test]
#[ignore = "requires docker"]
async fn a_failed_statement_does_not_leave_notices_for_the_next_one() {
    let (_c, opts) = start_pg().await;
    let conn = connect(opts).await;

    let failed = conn
        .query_result_sets_controlled(
            "DO $$ BEGIN RAISE NOTICE 'before the error'; RAISE EXCEPTION 'boom'; END $$",
            &[],
            &control(),
        )
        .await;
    assert!(failed.is_err());
    let next = conn
        .query_result_sets_controlled("SELECT 1", &[], &control())
        .await
        .unwrap();
    assert!(next.messages.is_empty());
}

#[tokio::test]
#[ignore = "requires docker"]
async fn bounded_query_stops_at_row_and_byte_budgets_and_connection_remains_usable() {
    let (_container, options) = start_pg().await;
    let connection = connect(options).await;
    let batch = connection
        .query_result_sets_bounded_controlled("SELECT n FROM generate_series(1, 100) AS n", &[], 3, 4096, &control())
        .await
        .unwrap();
    assert!(batch.truncated);
    assert_eq!(batch.result_sets[0].rows.len(), 3);
    let small = connection
        .query_result_sets_bounded_controlled("SELECT repeat('x', 1024)", &[], 3, 32, &control())
        .await
        .unwrap();
    assert!(small.truncated);
    assert!(small.result_sets[0].rows.is_empty());
    assert_eq!(connection.query("SELECT 1").await.unwrap().rows.len(), 1);
}
