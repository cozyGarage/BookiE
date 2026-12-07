#[tokio::test]
async fn saved_connection_listing_rejects_a_nested_blocking_call() {
    let result = super::saved_connections();
    assert_eq!(
        result.unwrap_err(),
        "Application services must be awaited from a Tokio runtime"
    );
}

#[test]
fn a_driver_cancelled_result_is_distinct_from_an_unconfirmed_write() {
    use bookie_app_services::driver_error_presentation::DriverFailurePresentation as Failure;
    let cancelled = super::QueryFailure::from(Failure::Cancelled);
    let unconfirmed = super::QueryFailure::from(Failure::OperationOutcomeUnknown(Box::new(Failure::Cancelled)));
    assert!(cancelled.cancelled);
    assert!(!unconfirmed.cancelled);
}

#[test]
fn a_timeout_before_write_dispatch_is_not_reported_as_an_unknown_outcome() {
    use bookie_app_services::driver_error_presentation::DriverFailurePresentation as Failure;
    assert!(!super::save_outcome_is_unknown(&Failure::TimedOut));
    assert!(super::save_outcome_is_unknown(&Failure::OperationOutcomeUnknown(
        Box::new(Failure::TimedOut)
    )));
}

#[test]
fn a_partial_write_with_an_unconfirmed_next_item_is_unknown() {
    use bookie_app_services::driver_error_presentation::{DriverFailurePresentation as Failure, SaveFailure};
    let partial = |source| {
        Failure::Save(SaveFailure::PartiallyApplied {
            statement_index: 1,
            source: Box::new(source),
        })
    };
    assert!(super::save_outcome_is_unknown(&partial(
        Failure::OperationOutcomeUnknown(Box::new(Failure::TimedOut))
    )));
    assert!(!super::save_outcome_is_unknown(&partial(Failure::PolicyDenied(
        "denied".into()
    ))));
}

#[test]
fn saved_write_with_a_lost_ack_is_audited_as_unknown_not_success() {
    if std::env::var_os("BOOKIE_SAVED_WRITE_UNKNOWN_CHILD").is_some() {
        run_saved_write_with_lost_ack();
        return;
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("live::tests::saved_write_with_a_lost_ack_is_audited_as_unknown_not_success")
        .env("BOOKIE_SAVED_WRITE_UNKNOWN_CHILD", "1")
        .status()
        .unwrap();
    assert!(status.success());
}

fn write_isolated_connection(connection: serde_json::Value) {
    let profile = if option_env!("BOOKIE_PROFILE") == Some("development") {
        "bookie-devel"
    } else {
        "bookie"
    };
    let state = bookie_app_services::isolated_test_state_dir().unwrap();
    let config = state.join("config").join(profile);
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("connections.json"),
        serde_json::to_vec(&serde_json::json!({"version": 2, "connections": [connection]})).unwrap(),
    )
    .unwrap();
}

fn run_saved_write_with_lost_ack() {
    use bookie_app_services::database_service::DatabaseService;
    use bookie_app_services::read_session_store::ReadSessionStore;
    use bookie_app_services::scripted_driver::{Reply, Script, ScriptedDriver};
    use bookie_core::DriverRegistry;
    use std::sync::Arc;

    let mut saved = bookie_app_services::scripted_driver::saved_connection();
    saved.read_only = false;
    let connection_id = saved.id;
    write_isolated_connection(serde_json::to_value(&saved).unwrap());

    let sql = "UPDATE orders SET status = 'paid' WHERE id = 1";
    let script = Script::new();
    script.on(
        "UPDATE orders",
        Reply::AppliedThenUnknown("commit acknowledgement was lost".into()),
    );
    let mut registry = DriverRegistry::new();
    registry.register(Arc::new(ScriptedDriver(script.clone())));
    let database = Arc::new(DatabaseService::new_isolated());
    let audit = database.audit_journal_path_for_test();
    let store = ReadSessionStore::new(Arc::new(registry), database);
    let (sender, _receiver) = bookie_app_services::approval_prompt::prompt_channel();
    let session = super::WriteSession::open_saved_for_tests(connection_id, sender, None, store).unwrap();
    let shared = bookie_app_services::service_runtime::runtime().unwrap();
    assert!(Arc::ptr_eq(&session.runtime, &shared));

    let failure = session
        .apply(
            &bookie_core::TableInfo {
                schema: None,
                name: "orders".into(),
            },
            &bookie_app_services::write_capabilities::TableWriteIntent::Other,
            &[(sql.into(), Vec::new())],
            &[0],
            &tokio_util::sync::CancellationToken::new(),
        )
        .expect_err("a lost acknowledgement is not a successful save");

    assert!(failure.outcome_unknown, "{}", failure.message);
    assert!(
        failure.message.contains("could not be confirmed"),
        "{}",
        failure.message
    );
    assert_eq!(
        script.applied(),
        [sql],
        "the scripted server applied the write before losing its acknowledgement"
    );

    let records: Vec<serde_json::Value> = std::fs::read_to_string(audit)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(
        records.iter().any(|record| {
            record["event"]["connection_id"] == connection_id.to_string()
                && record["event"]["terminal_status"] == "unknown"
        }),
        "missing unknown audit for {connection_id}: {records:?}"
    );
}

#[test]
fn query_failure_preserves_server_position_without_inventing_one() {
    use bookie_app_services::driver_error_presentation::DriverFailurePresentation as Failure;
    let error = super::QueryFailure::from(Failure::Query {
        message: "unknown column".into(),
        sqlstate: Some("42703".into()),
        position: Some(17),
        hint: Some("try another name".into()),
    });
    assert_eq!(error.position, Some(17));
    assert_eq!(error.hint.as_deref(), Some("try another name"));
    assert!(error.message.contains("unknown column"));
    assert_eq!(super::QueryFailure::from(Failure::TimedOut).position, None);
}

#[test]
fn table_count_sql_uses_a_wide_count_for_sql_server_and_quotes_schema_names() {
    let table = TableInfo {
        schema: Some("orders schema".into()),
        name: "order]items".into(),
    };
    assert_eq!(
        super::table_count_sql("mssql", &table),
        "SELECT COUNT_BIG(*) FROM [orders schema].[order]]items]"
    );
    assert_eq!(
        super::table_count_sql("postgres", &table),
        "SELECT COUNT(*) FROM \"orders schema\".\"order]items\""
    );
}

#[test]
fn a_write_session_is_refused_when_the_saved_connection_changed_since_the_table_opened() {
    assert!(super::refuse_edited_connection(Some("a"), "a").is_ok());
    assert!(super::refuse_edited_connection(None, "b").is_ok());
    assert!(super::refuse_edited_connection(Some("a"), "b").is_err());
}

#[test]
fn a_cancelled_write_session_open_does_not_load_the_connection() {
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let (sender, _) = tokio::sync::mpsc::unbounded_channel();
    let result = WriteSession::open_saved_controlled(uuid::Uuid::nil(), sender, None, None, &cancellation);
    assert!(matches!(result, Err(message) if message == "Canceled the operation"));
}

use super::*;

#[test]
fn table_pages_reject_schema_changes_and_wrong_row_widths() {
    let column = |name: &str| ColumnInfo {
        name: name.into(),
        data_type: "integer".into(),
        nullable: true,
        primary_key: false,
        is_auto_increment: false,
        default_value: None,
        is_generated: false,
        comment: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    };
    let page = |name: &str, row: Vec<bookie_core::Value>| QueryResult {
        columns: vec![column(name)],
        rows: QueryRows::from_rows(vec![row]),
        truncated: false,
    };
    let mut columns = None;
    accept_page_schema(&mut columns, &page("id", vec![bookie_core::Value::Int(1)])).unwrap();
    assert!(accept_page_schema(&mut columns, &page("name", vec![bookie_core::Value::Int(2)])).is_err());
    assert!(accept_page_schema(&mut columns, &page("id", vec![])).is_err());
    assert!(accept_page_schema(&mut columns, &page("id", vec![bookie_core::Value::Int(3)])).is_ok());
    let mut empty_columns = None;
    let empty = QueryResult {
        columns: vec![],
        rows: QueryRows::new(),
        truncated: false,
    };
    accept_page_schema(&mut empty_columns, &empty).unwrap();
    assert!(accept_page_schema(&mut empty_columns, &page("id", vec![bookie_core::Value::Int(4)])).is_err());
}

#[test]
fn closing_one_live_session_leaves_the_shared_runtime_available_to_another() {
    let first = LiveSession::open(&fixture()).unwrap();
    let second = LiveSession::open(&fixture()).unwrap();
    let shared = bookie_app_services::service_runtime::runtime().unwrap();
    assert!(std::sync::Arc::ptr_eq(&first.runtime, &shared));
    assert!(std::sync::Arc::ptr_eq(&second.runtime, &shared));

    drop(first);
    second
        .run_query("SELECT 1", 1)
        .expect("the other session can still query");
}

#[test]
fn opening_an_editor_session_honors_an_expired_deadline() {
    let session = LiveSession::open(&fixture()).unwrap();
    let control = bookie_core::OperationControl::new(
        tokio_util::sync::CancellationToken::new(),
        Some(tokio::time::Instant::now() - std::time::Duration::from_secs(1)),
    );
    let result = session.open_editor_session(&control);
    assert!(result.is_err(), "an expired request must not open a session");
    let error = result.err().unwrap();
    assert!(!error.cancelled);
    assert!(error.message.to_ascii_lowercase().contains("timed out"));
}

#[test]
fn editor_query_honors_cancellation_and_deadline_while_waiting_for_the_session_lock() {
    let session = LiveSession::open(&fixture()).unwrap();
    let open = bookie_core::OperationControl::with_timeout(std::time::Duration::from_secs(30));
    let shared = session.open_editor_session(&open).unwrap();
    for cancelled in [false, true] {
        let guard = shared.clone().try_lock_owned().unwrap();
        let session = session.clone();
        let shared = shared.clone();
        let (send, receive) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let token = tokio_util::sync::CancellationToken::new();
            if cancelled {
                token.cancel();
            }
            let deadline = (!cancelled).then(|| tokio::time::Instant::now() - std::time::Duration::from_secs(1));
            let control = bookie_core::OperationControl::new(token, deadline);
            let result = session.run_editor_batch(
                Some(&shared),
                "SELECT 1",
                &[],
                &control,
                &mut bookie_core::QueryResultBudget::default(),
            );
            send.send(result.err().map(|error| (error.cancelled, error.message)))
                .unwrap();
        });
        let result = receive.recv_timeout(std::time::Duration::from_secs(2));
        drop(guard);
        worker.join().unwrap();
        let (was_cancelled, message) = result
            .expect("the query must stop before the session lock is released")
            .unwrap();
        assert_eq!(was_cancelled, cancelled);
        if !cancelled {
            assert!(message.to_ascii_lowercase().contains("timed out"));
        }
    }
    session.close_editor_session(shared).unwrap();
}

#[test]
fn sqlite_editor_query_keeps_the_first_rows_and_reports_the_limit() {
    let session = LiveSession::open(&fixture()).unwrap();
    let control = bookie_core::OperationControl::with_timeout(std::time::Duration::from_secs(30));
    let mut budget = bookie_core::QueryResultBudget::default();
    let sql = "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<100001) SELECT x FROM n";
    let tables = session.run_editor_batch(None, sql, &[], &control, &mut budget).unwrap();
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].total(), ROW_CAP);
    assert!(tables[0].is_partial());
    assert_eq!(tables[0].row_ref(0).unwrap()[0], bookie_core::Value::Int(1));
    assert_eq!(
        tables[0].row_ref(ROW_CAP - 1).unwrap()[0],
        bookie_core::Value::Int(100_000)
    );
}

#[test]
#[cfg(unix)]
fn sql_server_driver_supports_integrated_authentication() {
    let registry = drivers_registry::default_registry();
    assert!(registry.get("mssql").unwrap().supports_integrated_auth());
}

#[test]
fn multi_result_drivers_keep_the_batch_row_budget() {
    let registry = drivers_registry::default_registry();
    for name in ["mysql", "mssql"] {
        let driver = registry.get(name).unwrap();
        assert_eq!(
            query_batch_row_limit(driver.returns_at_most_one_result_set()),
            bookie_core::MAX_QUERY_ROWS
        );
    }
    assert!(registry.get("postgres").unwrap().supports_streaming_query_cursor());
    assert!(!registry.get("duckdb").unwrap().supports_streaming_query_cursor());
}

#[test]
fn buffered_results_find_and_filter_across_page_boundaries() {
    use crate::model::{Op, Predicate};
    let count = PAGE_ROWS as usize * 2 + 1;
    let session = LiveSession::open(&fixture()).unwrap();
    let mut cols = crate::core_bridge::column_infos();
    cols.truncate(1);
    let result = QueryResult {
        columns: cols,
        rows: QueryRows::from_rows((0..count).map(|id| vec![bookie_core::Value::Int(id as i64)]).collect()),
        truncated: false,
    };
    let cancel = CancellationToken::new();
    let table = session.table_from_result(result, "SELECT id", &cancel).unwrap();
    assert_eq!(table.total(), count as u64);
    assert!(!table.is_partial());
    assert_eq!(
        table.row_ref(PAGE_ROWS).unwrap(),
        &[bookie_core::Value::Int(PAGE_ROWS as i64)]
    );

    let found = table.find("10000", 1, &cancel).unwrap();
    assert_eq!(found.matches, [PAGE_ROWS * 2]);
    assert!(!found.capped);
    let capped = table.find("1", 1, &cancel).unwrap();
    assert_eq!(capped.matches, [1]);
    assert!(capped.capped);
    assert_eq!(capped.scanned, 11);
    let predicate = Predicate {
        rules: None,
        column: 0,
        op: Op::Equals,
        text: PAGE_ROWS.to_string(),
    };
    assert_eq!(table.filter(&predicate, &cancel), Ok(vec![PAGE_ROWS as u32]));

    cancel.cancel();
    assert_eq!(table.find("10000", 1, &cancel).unwrap_err(), "canceled the search");
    assert_eq!(table.filter(&predicate, &cancel), Err("canceled the filter"));
}

#[test]
fn a_stale_open_event_closes_its_session() {
    let Origin::File(source) = fixture() else {
        panic!("the fixture is a file")
    };
    let file = FixtureFile(std::env::temp_dir().join(format!("bookie-gpui-stale-{}.sqlite", uuid::Uuid::new_v4())));
    std::fs::copy(source, &file.0).unwrap();
    let database = Arc::new(bookie_app_services::database_service::DatabaseService::new_isolated());
    let sessions = ReadSessionStore::new(Arc::new(drivers_registry::default_registry()), database.clone());
    let control = OperationControl::with_timeout(Duration::from_secs(5));
    let opened = bookie_app_services::service_runtime::block_on(sessions.open_file(&file.0, &control)).unwrap();

    let result = keep_current_event(
        DispatchContext::Sessions(&sessions),
        Event::SessionOpened {
            epoch: Epoch(1),
            outcome: Ok(opened),
        },
        Epoch(2),
    );

    assert!(result.is_err());
    assert!(database.connection_overview().is_empty());
}

#[test]
fn declared_number_types_are_numeric_and_text_types_are_not() {
    for numeric in [
        "INTEGER",
        "bigint",
        "NUMERIC(10,2)",
        "double precision",
        "BIGSERIAL",
        "REAL",
        "decimal",
    ] {
        assert!(numeric_type(numeric), "{numeric}");
    }
    for other in ["TEXT", "varchar(20)", "timestamp", "uuid", "BLOB", ""] {
        assert!(!numeric_type(other), "{other}");
    }
}

struct FixtureFile(std::path::PathBuf);

impl Drop for FixtureFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn oversized_fixture() -> FixtureFile {
    let path = std::env::temp_dir().join(format!("bookie-gpui-budget-{}.sqlite", uuid::Uuid::new_v4()));
    std::fs::File::create(&path).unwrap();
    let file = FixtureFile(path);
    bookie_app_services::service_runtime::block_on(async {
        let registry = drivers_registry::default_registry();
        let driver = registry.get("sqlite").unwrap();
        let connection = driver
            .connect(bookie_core::ConnectOptions {
                database: file.0.to_string_lossy().into_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        connection.execute("CREATE TABLE wide (value BLOB)").await.unwrap();
        connection
            .execute("INSERT INTO wide VALUES (zeroblob(67108865))")
            .await
            .unwrap();
        connection.close().await.map_err(|error| error.to_string())
    })
    .unwrap();
    file
}

#[test]
fn a_driver_truncated_page_is_reported_as_incomplete() {
    let file = oversized_fixture();
    let table = LiveTable::load(
        &Origin::File(file.0.clone()),
        &TableInfo {
            schema: None,
            name: "wide".into(),
        },
        100,
    )
    .unwrap();
    assert_eq!(table.total(), 0);
    assert!(table.is_partial());
}

#[test]
fn an_empty_or_oversized_row_cap_is_refused() {
    let session = LiveSession::open(&fixture()).unwrap();
    assert!(
        session
            .load_table(
                &TableInfo {
                    schema: None,
                    name: "orders".into()
                },
                0
            )
            .is_err()
    );
    assert!(
        session
            .load_table(
                &TableInfo {
                    schema: None,
                    name: "orders".into()
                },
                ROW_CAP + 1
            )
            .is_err()
    );
}

#[test]
fn unsupported_server_sort_is_refused_instead_of_sorting_a_partial_page() {
    let session = LiveSession::open(&fixture()).unwrap();
    let sort = bookie_app_services::sort_keys::SortKeys::single("customer", true);
    let result = session.load_table_sorted_controlled(
        &TableInfo {
            schema: None,
            name: "orders".into(),
        },
        100,
        Some(&sort),
        &CancellationToken::new(),
    );
    assert!(matches!(result, Err(message) if message.contains("Server-side table sorting is not available")));
}

#[test]
fn unsupported_multi_key_server_sort_is_refused_with_and_without_a_where_filter() {
    let session = LiveSession::open(&fixture()).unwrap();
    let sort = bookie_app_services::sort_keys::SortKeys::new(vec![
        bookie_app_services::read_session::TableSort {
            column: "paid".into(),
            ascending: true,
        },
        bookie_app_services::read_session::TableSort {
            column: "customer".into(),
            ascending: false,
        },
    ])
    .unwrap();
    let table = TableInfo {
        schema: None,
        name: "orders".into(),
    };
    for where_sql in ["", "id > 1"] {
        let result =
            session.load_table_where_controlled(&table, 100, Some(&sort), where_sql, &CancellationToken::new());
        assert!(
            matches!(result, Err(message) if message.contains("Server-side table sorting is not available")),
            "where={where_sql:?}"
        );
    }
}

#[test]
fn unsupported_subscription_sampling_does_not_supersede_an_independent_query() {
    let session = LiveSession::open(&fixture()).unwrap();
    let query_epoch = session.next_epoch();
    let sample = session.sample_pubsub(
        &["updates".to_string()],
        1,
        Duration::from_millis(10),
        &CancellationToken::new(),
    );
    assert!(sample.is_err(), "SQLite does not support subscriptions");
    let (result, _) = session
        .runtime
        .block_on(query_pages(
            &session.sessions,
            session.session_id,
            ("SELECT id FROM orders", &[]),
            100,
            &CancellationToken::new(),
            query_epoch,
            &session.epoch,
        ))
        .unwrap();
    assert!(!result.rows.is_empty());
}

#[test]
fn reading_the_data_dictionary_does_not_supersede_an_independent_query() {
    let session = LiveSession::open(&fixture()).unwrap();
    let query_epoch = session.next_epoch();
    let capabilities = drivers_registry::default_registry()
        .get("sqlite")
        .unwrap()
        .capabilities();
    let dictionary = session
        .data_dictionary_controlled(capabilities, &CancellationToken::new())
        .unwrap();
    assert!(dictionary.total() > 0);
    let (result, _) = session
        .runtime
        .block_on(query_pages(
            &session.sessions,
            session.session_id,
            ("SELECT id FROM orders", &[]),
            100,
            &CancellationToken::new(),
            query_epoch,
            &session.epoch,
        ))
        .unwrap();
    assert!(!result.rows.is_empty());
}

#[test]
fn opening_a_table_does_not_supersede_an_independent_query() {
    let session = LiveSession::open(&fixture()).unwrap();
    let query_epoch = session.next_epoch();
    let table = TableInfo {
        schema: None,
        name: "orders".into(),
    };
    let loaded = session.load_table(&table, 100).unwrap();
    assert!(loaded.total() > 0);
    let (result, _) = session
        .runtime
        .block_on(query_pages(
            &session.sessions,
            session.session_id,
            ("SELECT id FROM orders", &[]),
            100,
            &CancellationToken::new(),
            query_epoch,
            &session.epoch,
        ))
        .unwrap();
    assert!(!result.rows.is_empty());
}

#[test]
fn diagram_metadata_does_not_supersede_a_query() {
    let session = LiveSession::open(&fixture()).unwrap();
    let query_epoch = session.next_epoch();
    let target = TableInfo {
        schema: None,
        name: "orders".into(),
    };

    let columns = session.diagram_columns(&target).unwrap();
    assert!(columns.iter().any(|column| column.name == "id"));

    let (result, _) = session
        .runtime
        .block_on(query_pages(
            &session.sessions,
            session.session_id,
            ("SELECT id FROM orders", &[]),
            100,
            &CancellationToken::new(),
            query_epoch,
            &session.epoch,
        ))
        .unwrap();
    assert!(!result.rows.is_empty());
}

#[test]
fn value_search_does_not_supersede_an_independent_query() {
    let session = LiveSession::open(&fixture()).unwrap();
    let query_epoch = session.next_epoch();
    let source = BridgeSource(&session);
    let target = TableTarget {
        schema: None,
        name: "orders".into(),
    };
    let control = OperationControl::with_timeout(Duration::from_secs(5));
    let columns = session.runtime.block_on(source.columns(&target, &control)).unwrap();
    assert!(columns.iter().any(|column| column.name == "id"));
    session
        .runtime
        .block_on(source.query("SELECT id FROM orders", &[], &control))
        .unwrap();
    let (result, _) = session
        .runtime
        .block_on(query_pages(
            &session.sessions,
            session.session_id,
            ("SELECT id FROM orders", &[]),
            100,
            &CancellationToken::new(),
            query_epoch,
            &session.epoch,
        ))
        .unwrap();
    assert!(!result.rows.is_empty());
}

#[test]
fn value_search_does_not_supersede_an_in_flight_query() {
    use std::future::{Future, poll_fn};
    use std::task::Poll;

    let session = LiveSession::open(&fixture()).unwrap();
    let query_epoch = session.next_epoch();
    let source = BridgeSource(&session);
    let target = TableTarget {
        schema: None,
        name: "orders".into(),
    };
    let control = OperationControl::with_timeout(Duration::from_secs(5));
    let cancel = CancellationToken::new();
    session.runtime.block_on(async {
        let query = query_pages(
            &session.sessions,
            session.session_id,
            ("SELECT id FROM orders", &[]),
            100,
            &cancel,
            query_epoch,
            &session.epoch,
        );
        tokio::pin!(query);
        poll_fn(|cx| match query.as_mut().poll(cx) {
            Poll::Pending => Poll::Ready(()),
            Poll::Ready(_) => panic!("query completed before it could overlap"),
        })
        .await;
        let columns = source.columns(&target, &control).await.unwrap();
        assert!(columns.iter().any(|column| column.name == "id"));
        let (result, _) = query.await.unwrap();
        assert!(!result.rows.is_empty());
    });
}

#[test]
fn cancelled_value_search_bridge_requests_do_not_run() {
    let session = LiveSession::open(&fixture()).unwrap();
    let source = BridgeSource(&session);
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let control = OperationControl::new(cancellation, None);
    let target = TableTarget {
        schema: None,
        name: "orders".into(),
    };
    assert!(session.runtime.block_on(source.columns(&target, &control)).is_err());
    assert!(
        session
            .runtime
            .block_on(source.query("SELECT id FROM orders", &[], &control))
            .is_err()
    );
}

#[test]
fn value_search_bridge_refuses_a_closed_session() {
    let session = LiveSession::open(&fixture()).unwrap();
    let source = BridgeSource(&session);
    assert!(session.sessions.close(session.session_id));
    let control = OperationControl::with_timeout(Duration::from_secs(5));
    let target = TableTarget {
        schema: None,
        name: "orders".into(),
    };
    assert!(session.runtime.block_on(source.columns(&target, &control)).is_err());
    assert!(
        session
            .runtime
            .block_on(source.query("SELECT id FROM orders", &[], &control))
            .is_err()
    );
}

#[test]
fn a_cancelled_live_load_is_not_returned_as_a_complete_table() {
    let session = LiveSession::open(&fixture()).unwrap();
    let metadata_reads = session.column_read_count();
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    assert!(
        session
            .load_table_controlled(
                &TableInfo {
                    schema: None,
                    name: "orders".into()
                },
                100,
                &cancellation
            )
            .is_err()
    );
    assert_eq!(session.column_read_count(), metadata_reads);
}

#[test]
fn decoded_budget_is_shared_across_pages_and_keeps_a_whole_row_prefix() {
    let make_page = || QueryResult {
        columns: Vec::new(),
        rows: bookie_core::QueryRows::from_rows(
            (0..40)
                .map(|index| {
                    vec![
                        bookie_core::Value::Int(index),
                        bookie_core::Value::Text("x".repeat(1024 * 1024)),
                    ]
                })
                .collect(),
        ),
        truncated: false,
    };
    let mut budget = QueryResultBudget::default();
    let mut first = make_page();
    assert!(!bound_page(&mut first, &mut budget));
    assert_eq!(first.rows.len(), 40);
    drop(first);

    let mut second = make_page();
    assert!(bound_page(&mut second, &mut budget));
    assert!(second.truncated);
    assert!((1..40).contains(&second.rows.len()));
    for (index, row) in second.rows.iter().enumerate() {
        assert_eq!(row[0], bookie_core::Value::Int(index as i64));
    }
}

#[test]
fn a_cursor_page_larger_than_the_remaining_row_cap_is_truncated() {
    let mut page = QueryResult {
        columns: Vec::new(),
        rows: QueryRows::from_rows((0..3).map(|id| vec![bookie_core::Value::Int(id)]).collect()),
        truncated: false,
    };
    assert!(cap_page_rows(&mut page, 2));
    assert!(page.truncated);
    assert_eq!(page.rows.len(), 2);
    assert_eq!(page.rows[1][0], bookie_core::Value::Int(1));
}

#[test]
fn a_query_result_is_bounded_in_place_and_keeps_its_typed_prefix() {
    let row = |index| {
        vec![
            bookie_core::Value::Int(index),
            bookie_core::Value::Text("x".repeat(1024 * 1024)),
        ]
    };
    let mut result = QueryResult {
        columns: Vec::new(),
        rows: QueryRows::from_rows((0..70).map(row).collect()),
        truncated: false,
    };
    let mut budget = QueryResultBudget::default();
    assert!(bound_query_result(&mut result, 100, &mut budget));
    assert!((1..70).contains(&result.rows.len()));
    for (index, retained) in result.rows.iter().enumerate() {
        assert_eq!(retained[0], bookie_core::Value::Int(index as i64));
    }
}

#[test]
fn a_query_result_row_cap_keeps_only_the_prefix_and_marks_it_incomplete() {
    let mut result = QueryResult {
        columns: Vec::new(),
        rows: QueryRows::from_rows((0..3).map(|index| vec![bookie_core::Value::Int(index)]).collect()),
        truncated: false,
    };
    assert!(bound_query_result(&mut result, 2, &mut QueryResultBudget::default()));
    assert_eq!(result.rows.len(), 2);
    assert_eq!(result.rows.last(), Some([bookie_core::Value::Int(1)].as_slice()));
}

fn fixture() -> Origin {
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    Origin::File(std::path::PathBuf::from(manifest_dir).join("tests/fixtures/orders.sqlite"))
}

#[test]
fn a_database_file_cannot_write_from_the_query_editor() {
    let Origin::File(source) = fixture() else {
        panic!("the fixture is a file")
    };
    let path = std::env::temp_dir().join(format!("bookie-gpui-read-only-{}.sqlite", uuid::Uuid::new_v4()));
    std::fs::copy(source, &path).unwrap();
    let file = FixtureFile(path);
    let live = LiveSession::open(&Origin::File(file.0.clone())).unwrap();
    assert!(live.run_query("DELETE FROM orders", 100).is_err());
    assert_eq!(live.run_query("SELECT id FROM orders", 100).unwrap().total(), 6);
}

#[test]
fn a_bound_query_returns_the_matching_row_and_a_bound_write_is_refused() {
    let Origin::File(source) = fixture() else {
        panic!("the fixture is a file")
    };
    let path = std::env::temp_dir().join(format!("bookie-gpui-bound-{}.sqlite", uuid::Uuid::new_v4()));
    std::fs::copy(source, &path).unwrap();
    let file = FixtureFile(path);
    let live = LiveSession::open(&Origin::File(file.0.clone())).unwrap();
    let cancel = CancellationToken::new();
    let params = [bookie_core::Value::Int(2)];
    let found = live
        .run_query_bound("SELECT id FROM orders WHERE id = ?", &params, 100, &cancel)
        .unwrap();
    assert_eq!(found.total(), 1);
    assert_eq!(found.executed_sql(), Some("SELECT id FROM orders WHERE id = ?"));
    assert!(ResultSource::load_elapsed(&found).is_some());
    assert!(
        live.run_query_bound("DELETE FROM orders WHERE id = ?", &params, 100, &cancel)
            .is_err()
    );
    let later = live.run_query("SELECT id FROM orders", 100).unwrap();
    assert_eq!(later.total(), 6);
    assert_eq!(later.executed_sql(), Some("SELECT id FROM orders"));
    assert_eq!(found.executed_sql(), Some("SELECT id FROM orders WHERE id = ?"));
}

#[test]
fn a_database_file_loads_as_a_live_table_with_real_columns_and_nulls() {
    let table = LiveTable::load(
        &fixture(),
        &TableInfo {
            schema: None,
            name: "orders".into(),
        },
        100,
    )
    .expect("load");
    let names: Vec<&str> = table.columns().iter().map(|column| column.name.as_str()).collect();
    assert_eq!(names, ["id", "customer", "total", "paid", "note"]);
    let keys: Vec<bool> = table.columns().iter().map(|column| column.primary_key).collect();
    assert_eq!(keys, [true, false, false, false, false]);
    assert_eq!(table.total(), 6);
    assert!(!table.is_partial());
    assert_eq!(table.row(1)[1], Cell::Text("Grace".into()));
    assert_eq!(table.row(1)[4], Cell::Null);
    assert_eq!(table.row(2)[4], Cell::Text(String::new()));
}

#[test]
fn connection_status_uses_the_read_command_bridge() {
    let session = LiveSession::open(&fixture()).expect("open fixture");

    let overview = session.overview().expect("connection status");

    assert_eq!(overview.len(), 1);
    assert_eq!(overview[0].driver_id, "sqlite");
    assert_eq!(
        overview[0].health,
        bookie_app_services::database_service::ConnectionHealth::Healthy
    );
    assert_eq!(
        overview[0].tunnel,
        bookie_app_services::database_service::TunnelState::Direct
    );
}

#[test]
fn find_and_filter_answer_from_the_loaded_rows() {
    let table = LiveTable::load(
        &fixture(),
        &TableInfo {
            schema: None,
            name: "orders".into(),
        },
        100,
    )
    .expect("load");
    let cancel = CancellationToken::new();
    let found = table.find("ada", 10, &cancel).expect("find");
    assert_eq!(found.matches, vec![0, 3]);
    let columns = table.columns().to_vec();
    let predicate = crate::model::parse_predicate("customer = Ada", &columns).expect("predicate");
    assert_eq!(table.filter(&predicate, &cancel).expect("filter"), vec![0, 3]);
}

#[test]
fn one_session_loads_each_of_its_tables() {
    let session = LiveSession::open(&fixture()).expect("open");
    assert_eq!(
        session.tables().as_slice(),
        [
            TableInfo {
                schema: None,
                name: "customers".into()
            },
            TableInfo {
                schema: None,
                name: "orders".into()
            }
        ]
    );
    assert_eq!(session.label, "orders.sqlite");
    let customers = session
        .load_table(
            &TableInfo {
                schema: None,
                name: "customers".into(),
            },
            100,
        )
        .expect("customers");
    let orders = session
        .load_table(
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            100,
        )
        .expect("orders");
    assert_eq!((customers.total(), orders.total()), (2, 6));
    assert_eq!(customers.columns().len(), 2);
    assert_eq!(orders.columns().len(), 5);
}

#[test]
fn an_explain_statement_for_the_driver_runs_in_the_read_only_session() {
    let session = LiveSession::open(&fixture()).expect("open");
    let statement = bookie_core::sql_dialect::explain_statement(&session.driver_id, "SELECT id FROM orders")
        .expect("sqlite can explain");
    let plan = session.run_query(&statement, 100).expect("plan");
    assert!(plan.total() >= 1);
}

#[test]
fn a_query_becomes_a_grid_source_with_its_own_columns_and_cap() {
    let session = LiveSession::open(&fixture()).expect("open");
    let result = session
        .run_query("SELECT customer, total FROM orders WHERE paid = 1 ORDER BY id", 100)
        .expect("query");
    let names: Vec<&str> = result.columns().iter().map(|column| column.name.as_str()).collect();
    assert_eq!(names, ["customer", "total"]);
    assert_eq!(result.total(), 3);
    assert_eq!(result.row(0)[0], Cell::Text("Ada".into()));
    let cancel = CancellationToken::new();
    assert_eq!(result.find("linus", 5, &cancel).expect("find").matches, vec![1]);
    let capped = session.run_query("SELECT id FROM orders", 2).expect("capped");
    assert_eq!((capped.total(), capped.is_partial()), (2, true));
    assert!(session.run_query("DELETE FROM orders", 100).is_err());
    assert!(session.run_query("SELECT nope FROM orders", 100).is_err());
}

#[test]
fn a_typo_on_a_read_only_connection_names_the_word_and_its_position() {
    let session = LiveSession::open(&fixture()).expect("open");
    let cancel = CancellationToken::new();
    let failure = session
        .run_query_bound_detailed("SELECCT id FROM orders", &[], 100, &cancel)
        .err()
        .expect("a typo does not run");
    assert_eq!(
        failure.message,
        "Could not parse the statement near `SELECCT` (check it for a typo)"
    );
    assert_eq!(failure.position, Some(1));
    let at_the_end = session
        .run_query_bound_detailed("SELECT id FROM orders WHERE", &[], 100, &cancel)
        .err()
        .expect("an unfinished statement does not run");
    assert_eq!(
        at_the_end.message,
        "Could not parse the statement (check it for a typo)"
    );
    assert_eq!(at_the_end.position, Some("SELECT id FROM orders WHERE".chars().count()));
}

#[test]
fn the_row_cap_truncates_and_says_so() {
    let table = LiveTable::load(
        &fixture(),
        &TableInfo {
            schema: None,
            name: "orders".into(),
        },
        4,
    )
    .expect("load");
    assert_eq!(table.total(), 4);
    assert!(table.is_partial());
    assert_eq!(
        table.origin(),
        "sqlite · orders · read-only connection · page order may change; rows may be skipped or repeated · 4 rows loaded; result may be incomplete"
    );
    let whole = LiveTable::load(
        &fixture(),
        &TableInfo {
            schema: None,
            name: "orders".into(),
        },
        100,
    )
    .expect("load");
    assert_eq!(
        whole.origin(),
        "sqlite · orders · read-only connection · page order may change; rows may be skipped or repeated"
    );
    assert!(
        whole
            .origin()
            .contains("page order may change; rows may be skipped or repeated")
    );
}

#[test]
fn unknown_write_capabilities_are_not_reported_as_editable() {
    let mut table = LiveTable::load(
        &fixture(),
        &TableInfo {
            schema: None,
            name: "orders".into(),
        },
        100,
    )
    .expect("load");
    std::sync::Arc::get_mut(&mut table.session)
        .expect("the table owns its session")
        .writable = Some(uuid::Uuid::new_v4());
    table.view_access = ViewAccess::Editable;
    table.write_capabilities = Some(ObjectWriteCapabilities::unknown());

    assert!(
        table
            .origin()
            .contains("server write access: INSERT unknown, UPDATE unknown, DELETE unknown"),
        "{}",
        table.origin()
    );

    table.write_capabilities = Some(ObjectWriteCapabilities {
        insert: bookie_core::WriteCapability::Granted,
        update: bookie_core::WriteCapability::Granted,
        delete: bookie_core::WriteCapability::Granted,
    });
    assert!(table.origin().contains(" · editable ·"), "{}", table.origin());

    table.write_capabilities = Some(ObjectWriteCapabilities {
        insert: bookie_core::WriteCapability::Granted,
        update: bookie_core::WriteCapability::Denied,
        delete: bookie_core::WriteCapability::Unknown,
    });
    let origin = table.origin();
    assert!(
        origin.contains("server write access: INSERT granted, UPDATE denied, DELETE unknown"),
        "{origin}"
    );
    assert!(!origin.contains(" · editable ·"), "{origin}");
}

#[test]
fn a_missing_table_or_file_is_an_error_not_a_panic() {
    assert!(
        LiveTable::load(
            &fixture(),
            &TableInfo {
                schema: None,
                name: "nope".into()
            },
            10
        )
        .is_err()
    );
    let missing = Origin::File("/nonexistent/none.sqlite".into());
    assert!(
        LiveTable::load(
            &missing,
            &TableInfo {
                schema: None,
                name: "orders".into()
            },
            10
        )
        .is_err()
    );
}

#[test]
fn reading_a_tables_columns_does_not_supersede_the_running_request() {
    let Origin::File(source) = fixture() else {
        panic!("the fixture is a file")
    };
    let path = std::env::temp_dir().join(format!("bookie-gpui-columns-{}.sqlite", uuid::Uuid::new_v4()));
    std::fs::copy(source, &path).unwrap();
    let file = FixtureFile(path);
    let live = LiveSession::open(&Origin::File(file.0.clone())).unwrap();
    let table = live.tables()[0].clone();
    let running = live.epoch.load(Ordering::Relaxed);
    let metadata = live.metadata_epoch.load(Ordering::Relaxed);
    live.next_epoch();
    assert_eq!(live.metadata_epoch.load(Ordering::Relaxed), metadata);
    live.forget_columns();
    assert_ne!(live.metadata_epoch.load(Ordering::Relaxed), metadata);
    let running = running + 1;

    let columns = live.table_columns(&table).expect("columns are read");

    assert!(!columns.is_empty());
    assert_eq!(
        live.epoch.load(Ordering::Relaxed),
        running,
        "a metadata read must not move the epoch that the running query or load was started at"
    );
    assert!(
        live.completion_columns(&table).is_ok(),
        "a read at the running epoch still applies"
    );
    live.table_structure(&table).expect("the structure is read");
    assert_eq!(
        live.epoch.load(Ordering::Relaxed),
        running,
        "a structure read must not move the epoch either"
    );
}

#[test]
fn metadata_reply_survives_a_query_but_not_a_metadata_refresh() {
    let live = LiveSession::open(&fixture()).unwrap();
    let started = std::sync::Barrier::new(2);
    let released = std::sync::Barrier::new(2);

    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let epoch = Epoch(live.metadata_epoch.load(Ordering::Relaxed));
            started.wait();
            released.wait();
            keep_current_event(
                DispatchContext::Sessions(&live.sessions),
                Event::ColumnsRead {
                    epoch,
                    outcome: Ok(Vec::new()),
                },
                Epoch(live.metadata_epoch.load(Ordering::Relaxed)),
            )
        });
        started.wait();
        live.next_epoch();
        released.wait();
        assert!(worker.join().unwrap().is_ok());
    });

    let old_epoch = Epoch(live.metadata_epoch.load(Ordering::Relaxed));
    live.forget_columns();
    assert!(
        keep_current_event(
            DispatchContext::Sessions(&live.sessions),
            Event::ColumnsRead {
                epoch: old_epoch,
                outcome: Ok(Vec::new())
            },
            Epoch(live.metadata_epoch.load(Ordering::Relaxed)),
        )
        .is_err()
    );
}

#[test]
fn reading_catalog_objects_does_not_supersede_the_running_request() {
    let Origin::File(source) = fixture() else {
        panic!("the fixture is a file")
    };
    let path = std::env::temp_dir().join(format!("bookie-gpui-catalog-{}.sqlite", uuid::Uuid::new_v4()));
    std::fs::copy(source, &path).unwrap();
    let file = FixtureFile(path);
    let live = LiveSession::open(&Origin::File(file.0.clone())).unwrap();
    let running = live.epoch.load(Ordering::Relaxed);

    let _ = live.catalog_objects(bookie_core::CatalogObjectKind::Trigger);

    assert_eq!(
        live.epoch.load(Ordering::Relaxed),
        running,
        "expanding a catalog section must not move the epoch that the running query or load was started at"
    );
}

#[test]
fn completion_reuses_columns_it_has_read_until_they_are_forgotten() {
    let Origin::File(source) = fixture() else {
        panic!("the fixture is a file")
    };
    let path = std::env::temp_dir().join(format!("bookie-gpui-column-cache-{}.sqlite", uuid::Uuid::new_v4()));
    std::fs::copy(source, &path).unwrap();
    let file = FixtureFile(path);
    let live = LiveSession::open(&Origin::File(file.0.clone())).unwrap();
    let table = live.tables()[0].clone();
    assert!(live.cached_columns(&table).is_none());

    let reads = live.column_read_count();
    let first = live.completion_columns(&table).expect("columns are read");
    assert_eq!(live.column_read_count(), reads + 1);
    assert_eq!(live.cached_columns(&table), Some(first.clone()), "the read is kept");
    assert_eq!(
        live.completion_columns(&table).unwrap(),
        first,
        "the next completion reuses it"
    );
    assert_eq!(live.column_read_count(), reads + 1);

    live.forget_columns();
    assert!(
        live.cached_columns(&table).is_none(),
        "a refresh or a save forgets cached columns"
    );
    live.completion_columns(&table).unwrap();
    assert_eq!(live.column_read_count(), reads + 2);
}

#[test]
fn cancelled_column_metadata_read_does_not_dispatch() {
    let live = LiveSession::open(&fixture()).unwrap();
    let table = live.tables()[0].clone();
    let reads = live.column_read_count();
    let cancellation = tokio_util::sync::CancellationToken::new();
    cancellation.cancel();

    assert!(matches!(
        live.table_columns_controlled(&table, &cancellation),
        Err(message) if message == "Canceled the operation"
    ));
    assert_eq!(live.column_read_count(), reads);
}

#[test]
fn columns_read_before_a_forget_are_not_cached() {
    let key = (None, "orders".to_owned());
    let mut cache = super::ColumnCache::default();
    let before = cache.begin(key.clone());
    cache.forget();
    cache.finish(key.clone(), &before, Some(&[]));
    assert!(
        cache.get(&key).is_none(),
        "a read that started before the forget is dropped"
    );
    let current = cache.begin(key.clone());
    cache.finish(key.clone(), &current, Some(&[]));
    assert!(cache.get(&key).is_some());
}

#[test]
fn older_column_reads_cannot_replace_newer_results_or_failed_reads() {
    let key = (None, "orders".to_owned());
    let other = (None, "users".to_owned());
    let mut cache = super::ColumnCache::default();
    let older = cache.begin(key.clone());
    let newest = cache.begin(key.clone());
    let independent = cache.begin(other.clone());
    let mut older_columns = crate::core_bridge::column_infos();
    let mut newer_columns = older_columns.clone();
    older_columns[0].name = "old_name".into();
    newer_columns[0].name = "new_name".into();
    cache.finish(key.clone(), &newest, Some(&newer_columns));
    cache.finish(key.clone(), &older, Some(&older_columns));
    cache.finish(other.clone(), &independent, Some(&[]));
    assert_eq!(cache.get(&key), Some(&newer_columns));
    assert!(cache.get(&other).is_some());
    cache.forget();
    let stale = cache.begin(key.clone());
    let failed = cache.begin(key.clone());
    cache.finish(key.clone(), &failed, None);
    cache.finish(key.clone(), &stale, Some(&[]));
    assert!(cache.get(&key).is_none());
    assert!(cache.pending.is_empty());
}

#[test]
fn a_view_plan_keys_an_updatable_view_and_names_why_others_are_read_only() {
    use bookie_core::ViewEditability;
    let column = |name: &str| ColumnInfo {
        name: name.into(),
        data_type: "integer".into(),
        nullable: true,
        primary_key: false,
        is_auto_increment: false,
        default_value: None,
        is_generated: false,
        comment: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    };
    let editable = |insertable| {
        Ok(Some(ViewEditability::Editable {
            key_columns: vec!["id".into()],
            read_only_columns: Vec::new(),
            insertable,
        }))
    };
    let (columns, access) = view_plan(vec![column("id"), column("name")], editable(true));
    assert_eq!(access, ViewAccess::Editable);
    assert!(columns[0].primary_key && !columns[1].primary_key);
    let (_, access) = view_plan(vec![column("id")], editable(false));
    assert!(access.edit_refusal().is_none() && access.insert_refusal().is_some());
    assert_eq!(view_plan(vec![column("id")], Ok(None)).1, ViewAccess::Editable);
    for refused in [
        Ok(Some(ViewEditability::NotUpdatable)),
        Ok(Some(ViewEditability::KeyNotExposed)),
        Err("lost".into()),
    ] {
        let (columns, access) = view_plan(vec![column("id")], refused);
        assert!(!columns[0].primary_key);
        let refusal = access.edit_refusal().expect("a read-only view says why");
        assert!(refusal.starts_with("This view cannot be edited: "), "{refusal}");
        assert_eq!(access.insert_refusal(), Some(refusal));
    }
}

#[test]
fn a_side_read_does_not_supersede_the_users_running_read() {
    use bookie_app_services::scripted_driver::{Reply, Script, ScriptedDriver};
    use std::sync::Arc;
    let script = Script::new();
    let gate = Arc::new(tokio::sync::Notify::new());
    let (entered, dispatch) = std::sync::mpsc::channel();
    let rows = Reply::Rows {
        columns: vec!["n".into()],
        rows: vec![vec![bookie_core::Value::Int(1)]],
    };
    script.on(
        "SELECT main",
        Reply::Signal(
            entered,
            Box::new(Reply::AfterGate(gate.clone(), Box::new(rows.clone()))),
        ),
    );
    script.on("SELECT side", rows);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime");
    let mut registry = bookie_core::DriverRegistry::new();
    registry.register(Arc::new(ScriptedDriver(script.clone())));
    let sessions = bookie_app_services::read_session_store::ReadSessionStore::new(
        Arc::new(registry),
        Arc::new(bookie_app_services::database_service::DatabaseService::new_isolated()),
    );
    let control = bookie_core::OperationControl::with_timeout(std::time::Duration::from_secs(10));
    let opened = runtime
        .block_on(sessions.open_scripted_for_tests(&control))
        .expect("scripted session");
    let live = super::LiveSession::from_store(runtime, sessions, opened);

    let main_session = live.clone();
    let main = std::thread::spawn(move || {
        main_session
            .run_query_bound("SELECT main", &[], 10, &tokio_util::sync::CancellationToken::new())
            .map(|_| ())
    });
    dispatch
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("the main read must enter the driver");
    live.run_side_query_bound("SELECT side", &[], 10, &tokio_util::sync::CancellationToken::new())
        .expect("the side read succeeds");
    gate.notify_one();

    assert_eq!(
        main.join().expect("main read thread"),
        Ok(()),
        "the user's read was superseded"
    );
}

#[test]
fn duckdb_table_pages_follow_the_primary_key_across_page_boundaries() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("keyed.duckdb");
    let rows = PAGE_ROWS as i64 + 500;
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let driver = drivers_registry::default_registry().get("duckdb").unwrap();
        driver.initialize_new_database_file(&path).unwrap();
        let connection = driver
            .connect(bookie_core::ConnectOptions {
                database: path.to_string_lossy().into_owned(),
                ..bookie_core::ConnectOptions::default()
            })
            .await
            .unwrap();
        connection
            .execute("CREATE TABLE keyed (id BIGINT PRIMARY KEY, label VARCHAR)")
            .await
            .unwrap();
        connection
            .execute(&format!(
                "INSERT INTO keyed SELECT i, 'row ' || i FROM range({rows}, 0, -1) t(i)"
            ))
            .await
            .unwrap();
    });

    let session = LiveSession::open(&Origin::File(path.clone())).unwrap();
    let table = session
        .tables()
        .iter()
        .find(|table| table.name == "keyed")
        .cloned()
        .expect("the keyed table is listed");
    let loaded = session.load_table(&table, rows as u64).unwrap();
    assert_eq!(loaded.total(), rows as u64);
    let ids: Vec<i64> = (0..loaded.total())
        .map(|index| match loaded.row_ref(index).unwrap()[0] {
            bookie_core::Value::Int(id) => id,
            ref other => panic!("unexpected id {other:?}"),
        })
        .collect();
    assert_eq!(
        ids,
        (1..=rows).collect::<Vec<_>>(),
        "each row once, in key order, across pages"
    );
}

#[test]
fn duckdb_tables_sort_on_the_server_with_the_key_breaking_ties_across_pages() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("sorted.duckdb");
    let rows = PAGE_ROWS as i64 + 500;
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let driver = drivers_registry::default_registry().get("duckdb").unwrap();
        driver.initialize_new_database_file(&path).unwrap();
        let connection = driver
            .connect(bookie_core::ConnectOptions {
                database: path.to_string_lossy().into_owned(),
                ..bookie_core::ConnectOptions::default()
            })
            .await
            .unwrap();
        connection
            .execute("CREATE TABLE sorted (id BIGINT PRIMARY KEY, bucket BIGINT)")
            .await
            .unwrap();
        connection
            .execute(&format!(
                "INSERT INTO sorted SELECT i, i % 3 FROM range(1, {} + 1) t(i)",
                rows
            ))
            .await
            .unwrap();
    });

    let session = LiveSession::open(&Origin::File(path.clone())).unwrap();
    let table = session
        .tables()
        .iter()
        .find(|table| table.name == "sorted")
        .cloned()
        .expect("the table is listed");
    let sort = bookie_app_services::sort_keys::SortKeys::single("bucket", false);
    let loaded = session
        .load_table_sorted_controlled(&table, rows as u64, Some(&sort), &CancellationToken::new())
        .unwrap();
    let pairs: Vec<(i64, i64)> = (0..loaded.total())
        .map(|index| match loaded.row_ref(index).unwrap() {
            [bookie_core::Value::Int(id), bookie_core::Value::Int(bucket)] => (*bucket, *id),
            other => panic!("unexpected row {other:?}"),
        })
        .collect();
    let mut expected: Vec<(i64, i64)> = (1..=rows).map(|id| (id % 3, id)).collect();
    expected.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    assert_eq!(pairs, expected, "bucket descending, then id ascending, each row once");
    assert!(super::supports_server_table_sort("duckdb"));
    assert!(!super::supports_server_table_sort("sqlite"));
}

#[test]
fn a_table_has_no_view_definition() {
    let session = LiveSession::open(&fixture()).unwrap();
    let table = TableInfo {
        schema: None,
        name: "orders".into(),
    };
    assert_eq!(session.view_definition(&table), Ok(None));
}

#[test]
fn live_database_service_enables_system_openssh_on_demand() {
    assert!(
        super::live_database_service(None)
            .ssh_environment()
            .system_openssh_on_demand
    );
}

#[test]
fn review_saved_snapshot_recovery_enables_system_openssh_on_demand() {
    if std::env::var_os("BOOKIE_SNAPSHOT_OPENSSH_CHILD").is_some() {
        run_saved_snapshot_recovery_openssh_probe();
        return;
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("live::tests::review_saved_snapshot_recovery_enables_system_openssh_on_demand")
        .env("BOOKIE_SNAPSHOT_OPENSSH_CHILD", "1")
        .env("PATH", "")
        .status()
        .unwrap();
    assert!(status.success());
}

fn run_saved_snapshot_recovery_openssh_probe() {
    let mut saved = bookie_app_services::scripted_driver::saved_connection();
    saved.driver_id = "postgres".into();
    saved.host = "127.0.0.1".into();
    saved.port = 5432;
    saved.database = "app".into();
    saved.username = "postgres".into();
    let connection_id = saved.id;
    let mut saved = serde_json::to_value(saved).unwrap();
    saved["ssh"] = serde_json::json!({
        "hop_id": uuid::Uuid::new_v4(),
        "credential_revision": 0,
        "host": "bastion.example",
        "port": 22,
        "username": "ops",
        "auth": {"kind": "password"},
        "client": "open_ssh",
        "agent": true
    });
    write_isolated_connection(saved);

    let error = LiveSession::review_saved_snapshot_recovery_controlled(connection_id, &CancellationToken::new(), None)
        .expect_err("empty PATH should stop after enabling system OpenSSH on demand");
    assert!(
        error.contains("the ssh program was not found on PATH"),
        "expected system OpenSSH lookup instead of disabled OpenSSH error: {error}"
    );
    assert!(
        !error.contains("not available in this process"),
        "system_openssh_on_demand must be enabled for recovery: {error}"
    );
}
