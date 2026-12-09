use std::time::Instant;

use gpui::TestAppContext;

use crate::GridView;
use crate::save_ui_tests::{saved_customer, saving_view, settle_saving, write_session};
use crate::ui_tests::test_kit::{MEDIUM, NARROW, WIDE, orders, until};

fn open_transaction(view: &gpui::Entity<GridView>, cx: &mut gpui::VisualTestContext, path: &std::path::Path) {
    let write = write_session(path, false);
    let shared = write.begin_transaction().expect("begin a transaction");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.transaction = Some(crate::transaction_ui::TransactionState {
                write,
                shared,
                started: Instant::now(),
                last_activity: Instant::now(),
                statements: 0,
                finishing: false,
                running: None,
            });
            view.tabs.open_query();
            view.sync_grid_owner(cx);
        })
    });
}

#[gpui::test]
fn editor_committed_ddl_refreshes_tables_and_cached_columns(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let live = view.read_with(cx, |view, _| view.live.clone().expect("live connection"));
    let table = bookie_gpui::shell::table_info("editor_catalog_demo");

    open_transaction(&view, cx, &path);
    view.update(cx, |view, cx| {
        view.run_sql("CREATE TABLE editor_catalog_demo (id INTEGER PRIMARY KEY)".into(), cx);
    });
    until(&view, cx, "DDL completes", |view| {
        view.status.starts_with("Ran in the transaction")
    });
    view.update(cx, |view, cx| view.end_transaction(true, cx));
    until(&view, cx, "the created table appears", |view| {
        view.catalog.tables.contains(&table)
    });
    assert!(live.tables().contains(&table));
    assert_eq!(live.completion_columns(&table).unwrap().len(), 1);
    assert!(live.cached_columns(&table).is_some());

    open_transaction(&view, cx, &path);
    view.update(cx, |view, cx| {
        view.run_sql("ALTER TABLE editor_catalog_demo ADD COLUMN note TEXT".into(), cx);
    });
    until(&view, cx, "DDL completes", |view| {
        view.status.starts_with("Ran in the transaction")
    });
    view.update(cx, |view, cx| view.end_transaction(true, cx));
    until(&view, cx, "the altered columns are invalidated", |_| {
        live.cached_columns(&table).is_none()
    });
    let columns = live.completion_columns(&table).unwrap();
    assert_eq!(columns.len(), 2);
    assert!(columns[0].primary_key);
    assert_eq!(columns[1].name, "note");

    open_transaction(&view, cx, &path);
    view.update(cx, |view, cx| {
        view.run_sql("DROP TABLE editor_catalog_demo".into(), cx);
    });
    until(&view, cx, "DDL completes", |view| {
        view.status.starts_with("Ran in the transaction")
    });
    view.update(cx, |view, cx| view.end_transaction(true, cx));
    until(&view, cx, "the dropped table disappears", |view| {
        !view.catalog.tables.contains(&table)
    });
    assert!(!live.tables().contains(&table));
    assert!(live.cached_columns(&table).is_none());
}

#[gpui::test]
fn editor_ddl_refreshes_the_catalog_only_after_commit(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    use bookie_gpui::live::{LiveSession, Origin};
    use bookie_gpui::source::ResultSource;

    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let observer = LiveSession::open(&Origin::File(path.to_path_buf())).expect("open independent reader");
    for (name, commit) in [("rolled_back_table", false), ("committed_table", true)] {
        open_transaction(&view, cx, &path);
        view.update(cx, |view, cx| {
            view.run_in_transaction(format!("CREATE TABLE {name} (id INTEGER PRIMARY KEY)"), cx);
        });
        until(&view, cx, "DDL finishes inside the transaction", |view| {
            view.status.starts_with("Ran in the transaction")
        });
        view.read_with(cx, |view, _| {
            assert!(view.catalog.tables.iter().all(|table| table.name != name));
        });

        view.update(cx, |view, cx| view.end_transaction(commit, cx));
        until(&view, cx, "the transaction ends", |view| view.transaction.is_none());

        let stored = observer
            .run_query(&format!("SELECT name FROM sqlite_master WHERE name = '{name}'"), 2)
            .expect("read committed SQLite schema");
        assert_eq!(stored.total(), u64::from(commit));
        if commit {
            until(&view, cx, "the committed table appears in the catalog", |view| {
                view.catalog.tables.iter().any(|table| table.name == name)
            });
        } else {
            view.read_with(cx, |view, _| {
                assert!(view.catalog.tables.iter().all(|table| table.name != name));
            });
        }
    }
}

#[gpui::test]
fn transaction_result_retention_failure_leaves_a_warning(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    open_transaction(&view, cx, &path);
    view.update(cx, |view, cx| {
        assert!(view.add_run(None, cx));
        view.update_runs(cx, |runs| runs.slots[runs.active].estimated_bytes = usize::MAX);
        view.run_in_transaction("SELECT 42".into(), cx);
    });
    until(&view, cx, "the statement finishes", |view| {
        view.status.contains("result could not be kept")
    });
    view.read_with(cx, |view, _| {
        assert!(view.transaction_open());
        assert_eq!(
            view.notices.items.first().map(|notice| notice.kind),
            Some(crate::notifications::NoticeKind::Warning)
        );
    });
}

#[gpui::test]
fn a_failed_transaction_statement_replaces_the_previous_result_messages(cx: &mut TestAppContext) {
    use bookie_gpui::messages::MessageKind;
    use bookie_gpui::shell::ResultView;

    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    view.update(cx, |view, cx| {
        view.run_sql("SELECT * FROM missing_table".into(), cx);
    });
    until(&view, cx, "the first query fails", |view| {
        view.status.starts_with("Could not complete the query")
    });
    let old_message = view.read_with(cx, |view, cx| {
        view.active_result_messages(cx)
            .entries()
            .last()
            .expect("the first query has an error message")
            .text
            .clone()
    });

    open_transaction(&view, cx, &path);
    view.update(cx, |view, cx| {
        view.run_in_transaction("UPDATE orders SET missing_column = 1 WHERE false".into(), cx);
    });
    until(&view, cx, "the transaction statement fails", |view| {
        view.status.contains("The statement failed inside the transaction")
    });
    view.read_with(cx, |view, cx| {
        assert!(view.transaction_open());
        assert_eq!(view.panel.view, ResultView::Messages);
        let messages = view.active_result_messages(cx).entries();
        let current = messages.last().expect("the transaction failure is visible");
        assert_eq!(current.kind, MessageKind::Error);
        assert!(
            current.text.contains("UPDATE orders SET missing_column"),
            "{}",
            current.text
        );
        assert_ne!(current.text, old_message);
    });

    view.update(cx, |view, cx| view.end_transaction(false, cx));
    until(&view, cx, "the failed transaction is rolled back", |view| {
        view.transaction.is_none()
    });

    view.update(cx, |view, cx| {
        view.update_runs(cx, |runs| {
            for slot in &mut runs.slots {
                slot.pinned = true;
                slot.estimated_bytes = usize::MAX;
            }
        });
    });
    open_transaction(&view, cx, &path);
    view.update(cx, |view, cx| {
        view.run_in_transaction("UPDATE orders SET missing_again = 1 WHERE false".into(), cx);
    });
    until(
        &view,
        cx,
        "the failure message falls back when results cannot be retained",
        |view| view.status.contains("Result could not be kept"),
    );
    view.read_with(cx, |view, _| {
        let current = view.panel.messages.entries().last().expect("fallback failure message");
        assert_eq!(current.kind, MessageKind::Error);
        assert!(
            current.text.contains("UPDATE orders SET missing_again"),
            "{}",
            current.text
        );
    });
    view.update(cx, |view, cx| view.end_transaction(false, cx));
    until(&view, cx, "the second failed transaction is rolled back", |view| {
        view.transaction.is_none()
    });
}

#[test]
fn a_cancelled_transaction_wait_does_not_dispatch_the_write() {
    let path = orders();
    let original = saved_customer(&path, 1);
    let write = write_session(&path, false);
    let shared = write.begin_transaction().expect("begin a transaction");
    let guard = shared.clone().try_lock_owned().unwrap();
    let token = tokio_util::sync::CancellationToken::new();
    token.cancel();
    let worker_write = write.clone();
    let worker_session = shared.clone();
    let (send, receive) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let result = worker_write.run_in_transaction(
            &worker_session,
            "UPDATE orders SET customer = 'unexpected' WHERE id = 1",
            &token,
        );
        send.send(result.err()).unwrap();
    });
    let result = receive.recv_timeout(std::time::Duration::from_secs(2));
    drop(guard);
    worker.join().unwrap();
    assert!(matches!(
        result.expect("cancellation must not wait for the lock"),
        Some(bookie_gpui::live::TransactionStatementError::BeforeDispatch(_))
    ));
    write.rollback_transaction(&shared).expect("roll back");
    assert_eq!(saved_customer(&path, 1), original);
}

#[gpui::test]
fn cancelling_a_busy_transaction_returns_to_the_editor_without_losing_the_transaction(cx: &mut TestAppContext) {
    let path = orders();
    let original = saved_customer(&path, 1);
    let (view, cx) = saving_view(cx, &path);
    open_transaction(&view, cx, &path);
    let shared = view.read_with(cx, |view, _| view.transaction.as_ref().unwrap().shared.clone());
    let guard = shared.clone().try_lock_owned().unwrap();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.run_in_transaction("UPDATE orders SET customer = 'unexpected' WHERE id = 1".into(), cx);
            view.transaction
                .as_ref()
                .unwrap()
                .running
                .as_ref()
                .unwrap()
                .cancel
                .cancel();
        })
    });
    until(&view, cx, "the cancelled transaction statement returns", |view| {
        view.transaction
            .as_ref()
            .is_some_and(|transaction| transaction.running.is_none())
    });
    view.read_with(cx, |view, _| {
        assert!(view.transaction_open());
        assert!(view.status.contains("cancelled"), "{}", view.status);
    });
    drop(guard);
    cx.update(|_, cx| view.update(cx, |view, cx| view.end_transaction(false, cx)));
    until(&view, cx, "the transaction rolls back", |view| {
        view.transaction.is_none()
    });
    assert_eq!(saved_customer(&path, 1), original);
}

#[gpui::test]
fn begin_transaction_fits_with_the_sidebar_open(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.sync_grid_owner(cx);
        view.sidebar.open = true;
        cx.notify();
    });
    for width in [760.0, WIDE] {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(800.0)));
        cx.run_until_parked();
        let toolbar = cx
            .debug_bounds("query-editor-toolbar")
            .expect("query toolbar is visible");
        let begin = cx
            .debug_bounds("begin-transaction")
            .expect("Begin transaction is visible");
        assert!(
            begin.origin.x + begin.size.width <= toolbar.origin.x + toolbar.size.width,
            "Begin transaction at {width}px: {begin:?} in {toolbar:?}"
        );
    }
}

#[gpui::test]
fn begin_transaction_is_hidden_for_drivers_without_interactive_sessions(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let live = view.read_with(cx, |view, _| view.live.clone().expect("live connection"));
    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.sync_grid_owner(cx);
    });

    for driver_id in ["clickhouse", "duckdb"] {
        let unsupported = live.with_driver_id(driver_id);
        view.update(cx, |view, cx| {
            view.live = Some(unsupported);
            view.sync_grid_owner(cx);
            cx.notify();
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("begin-transaction").is_none(),
            "{driver_id} must not show Begin transaction"
        );
    }
}

#[gpui::test]
fn compact_query_toolbar_keeps_transaction_controls_visible(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    open_transaction(&view, cx, &path);
    let cases = [(NARROW, false), (NARROW, true), (MEDIUM, true), (WIDE, true)];
    for ((width, sidebar_open), idle) in cases.into_iter().flat_map(|case| [(case, false), (case, true)]) {
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                if let Some(transaction) = view.transaction.as_mut() {
                    let quiet = std::time::Duration::from_secs(if idle { 6 * 60 } else { 0 });
                    transaction.last_activity = Instant::now() - quiet;
                }
                view.sidebar.open = sidebar_open;
                view.panel.open = true;
                cx.notify();
            })
        });
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(800.0)));
        cx.run_until_parked();
        let toolbar = cx
            .debug_bounds("query-editor-toolbar")
            .expect("query toolbar is visible");
        let actions: &[&str] = if width < bookie_gpui::theme::size::COMPACT_QUERY_WIDTH {
            &["transaction-badge", "transaction-actions"]
        } else {
            &["transaction-badge", "commit-transaction", "rollback-transaction"]
        };
        for &id in actions {
            let control = cx.debug_bounds(id).expect("transaction action remains visible");
            assert!(
                control.origin.x >= toolbar.origin.x
                    && control.origin.x + control.size.width <= toolbar.origin.x + toolbar.size.width
                    && control.origin.y >= toolbar.origin.y
                    && control.origin.y + control.size.height <= toolbar.origin.y + toolbar.size.height,
                "{id} at {width}px, sidebar open {sidebar_open}, idle {idle}: {control:?} in {toolbar:?}"
            );
        }
    }
}

#[gpui::test]
fn a_long_transaction_statement_is_notified_once_and_remains_stoppable(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    open_transaction(&view, cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let mut statement = crate::transaction_ui::RunningStatement::start();
            statement.started = Instant::now() - std::time::Duration::from_secs(31);
            view.transaction.as_mut().unwrap().running = Some(statement);
            view.status = "Running in the transaction…".into();
            view.tick_transaction_statement(cx);
        })
    });

    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.status.contains("still running"), "{}", view.status);
        assert!(view.can_stop_query());
        assert_eq!(view.notices.items.len(), 1);
        assert_eq!(
            view.notices.items[0].kind,
            crate::notifications::NoticeKind::LongRunning
        );
    });

    cx.executor().advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert_eq!(view.notices.items.len(), 1));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.transaction.as_mut().unwrap().running = None;
            view.end_transaction(false, cx);
        })
    });
    until(&view, cx, "the test transaction rollback", |view| {
        view.transaction.is_none()
    });
}

#[gpui::test]
fn a_long_transaction_notice_does_not_replace_a_newer_status(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    open_transaction(&view, cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let mut statement = crate::transaction_ui::RunningStatement::start();
            statement.started = Instant::now() - std::time::Duration::from_secs(31);
            view.transaction.as_mut().unwrap().running = Some(statement);
            view.status = "Cancellation requested…".into();
            view.tick_transaction_statement(cx);
        })
    });

    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Cancellation requested…");
        assert_eq!(view.notices.items.len(), 1);
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.transaction.as_mut().unwrap().running = None;
            view.end_transaction(false, cx);
        })
    });
    until(&view, cx, "the test transaction rollback", |view| {
        view.transaction.is_none()
    });
}

#[gpui::test]
fn typed_transaction_end_clears_the_toolbar(cx: &mut TestAppContext) {
    for sql in ["COMMIT", "ROLLBACK"] {
        let path = orders();
        let (view, cx) = saving_view(cx, &path);
        open_transaction(&view, cx, &path);
        view.update(cx, |view, cx| view.run_in_transaction(sql.into(), cx));
        until(&view, cx, "the transaction step finishes", |view| {
            view.transaction.is_none()
        });
        view.read_with(cx, |view, _| {
            assert!(view.transaction.is_none(), "{sql} left the transaction toolbar open");
            assert!(!view.status.contains("not committed yet"), "{}", view.status);
        });
    }
}

#[gpui::test]
fn a_starting_transaction_blocks_closing_and_a_second_begin(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.transaction_starting = true;
            assert!(view.transaction_open());
            view.begin_transaction(cx);
            assert!(view.transaction_starting);
            assert!(view.transaction.is_none());
        })
    });
}

#[gpui::test]
fn an_in_flight_save_blocks_beginning_a_manual_transaction(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.save.busy = true;
            view.begin_transaction(cx);
            assert!(!view.transaction_starting);
            assert!(view.transaction.is_none());
            assert_eq!(view.status, "Wait for the save to finish before starting a transaction");
        })
    });
}

#[gpui::test]
fn a_transaction_rolls_back_or_commits_and_keeps_its_query_tab_open(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let original = saved_customer(&path, 1);

    open_transaction(&view, cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.run_in_transaction("UPDATE orders SET customer = 'Rolled' WHERE id = 1".into(), cx)
        })
    });
    until(&view, cx, "the transaction step finishes", |view| {
        view.transaction.as_ref().is_some_and(|t| t.statements == 1)
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let index = view
                .tabs
                .items
                .iter()
                .position(|tab| *tab == bookie_gpui::shell::Tab::Query)
                .expect("a query tab");
            view.close_tab(index, cx);
            assert!(
                view.tabs.items.contains(&bookie_gpui::shell::Tab::Query),
                "{}",
                view.status
            );
        })
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.end_transaction(false, cx)));
    until(&view, cx, "the transaction step finishes", |view| {
        view.status == "Transaction rolled back"
    });
    assert_eq!(
        saved_customer(&path, 1),
        original,
        "a rolled back update leaves the row alone"
    );

    open_transaction(&view, cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.run_in_transaction("UPDATE orders SET customer = 'Committed' WHERE id = 1".into(), cx)
        })
    });
    until(&view, cx, "the transaction step finishes", |view| {
        view.transaction.as_ref().is_some_and(|t| t.statements == 1)
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.end_transaction(true, cx)));
    until(&view, cx, "the transaction step finishes", |view| {
        view.status == "Transaction committed"
    });
    assert_eq!(saved_customer(&path, 1), "Committed");
    view.read_with(cx, |view, _| {
        for text in ["Transaction rolled back", "Transaction committed"] {
            assert!(
                view.notices
                    .items
                    .iter()
                    .any(|notice| { notice.text == text && notice.kind == crate::notifications::NoticeKind::Success }),
                "missing success notice: {text}"
            );
        }
    });
}

#[gpui::test]
fn a_read_only_transaction_refuses_the_write_and_changes_nothing(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let original = saved_customer(&path, 1);
    let write = write_session(&path, true);
    let shared = write.begin_transaction().expect("begin a transaction");
    assert!(
        write
            .run_in_transaction(
                &shared,
                "UPDATE orders SET customer = 'Nope' WHERE id = 1",
                &tokio_util::sync::CancellationToken::new()
            )
            .is_err(),
        "a read-only connection refuses writes inside a transaction"
    );
    write.rollback_transaction(&shared).expect("roll back");
    assert_eq!(saved_customer(&path, 1), original);
    let _ = (view, cx);
}

#[gpui::test]
fn a_transaction_statement_survives_unrelated_load_invalidation(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let original = saved_customer(&path, 1);
    open_transaction(&view, cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.run_in_transaction("UPDATE orders SET customer = 'Temporary' WHERE id = 1".into(), cx);
            assert!(
                view.transaction
                    .as_ref()
                    .is_some_and(|transaction| transaction.running.is_some())
            );
            view.invalidate_background();
            let statement = view.transaction_statement().expect("the statement runs");
            let cancel = statement.cancel.clone();
            view.tabs.open_home();
            view.sync_grid_owner(cx);
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            assert!(
                !cancel.is_cancelled(),
                "switching tabs must leave the transaction statement running"
            );
        })
    });
    until(&view, cx, "the transaction step finishes", |view| {
        view.transaction
            .as_ref()
            .is_some_and(|transaction| transaction.running.is_none())
    });
    view.read_with(cx, |view, _| {
        assert!(
            view.transaction
                .as_ref()
                .is_some_and(|transaction| transaction.running.is_none() && transaction.statements == 1),
            "the statement should finish despite the unrelated invalidation"
        );
        assert!(!view.status.contains("cancelled"), "{}", view.status);
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.end_transaction(false, cx)));
    until(&view, cx, "the transaction step finishes", |view| {
        view.status == "Transaction rolled back"
    });
    assert_eq!(saved_customer(&path, 1), original);
}

#[gpui::test]
fn stop_cancels_the_running_transaction_statement(cx: &mut TestAppContext) {
    let path = orders();
    let original = saved_customer(&path, 1);
    let (view, cx) = saving_view(cx, &path);
    open_transaction(&view, cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.run_in_transaction("UPDATE orders SET customer = 'Temporary' WHERE id = 1".into(), cx);
            let cancel = view
                .transaction_statement()
                .expect("the running statement owns a cancellation token")
                .cancel
                .clone();
            view.stop_transaction_statement();
            assert!(cancel.is_cancelled());
        })
    });
    until(&view, cx, "the transaction step finishes", |view| {
        !view.transaction_statement_running()
    });
    if view.read_with(cx, |view, _| view.transaction.is_some()) {
        cx.update(|_, cx| view.update(cx, |view, cx| view.end_transaction(false, cx)));
        until(&view, cx, "the transaction step finishes", |view| {
            view.transaction.is_none()
        });
    }
    assert_eq!(saved_customer(&path, 1), original);
}

#[gpui::test]
fn a_cancelled_transaction_statement_gets_a_cancelled_run_and_message(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    open_transaction(&view, cx, &path);
    let messages = view.read_with(cx, |view, _| view.panel.messages.entries().len());
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.run_in_transaction(
                "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 500000000) \
                 SELECT count(*) FROM n"
                    .into(),
                cx,
            );
            view.stop_query();
        })
    });
    until(&view, cx, "the transaction step finishes", |view| {
        !view.transaction_statement_running()
    });
    view.read_with(cx, |view, cx| {
        let transaction = view.transaction.as_ref().expect("still open");
        assert_eq!(transaction.statements, 0, "{}", view.status);
        let slot = view.runs(cx).slots.last().expect("the stopped run has a tab");
        assert!(slot.cancelled, "{}", view.status);
        assert!(slot.failure.is_none(), "a stop is not a failure");
        let entries = slot.messages.entries();
        assert_eq!(entries.len(), 1, "the stopped run keeps its own cancellation message");
        assert_eq!(entries[0].kind, bookie_gpui::messages::MessageKind::Info);
        assert_eq!(
            view.panel.messages.entries().len(),
            messages,
            "the shared log is untouched"
        );
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.end_transaction(false, cx)));
    until(&view, cx, "the transaction is rolled back", |view| {
        view.transaction.is_none()
    });
}

#[gpui::test]
fn grid_save_requests_are_refused_inside_a_manual_transaction(cx: &mut TestAppContext) {
    let path = orders();
    let original = saved_customer(&path, 1);
    let (view, cx) = saving_view(cx, &path);
    open_transaction(&view, cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let index = view
                .tabs
                .items
                .iter()
                .position(|tab| matches!(tab, bookie_gpui::shell::Tab::Table(_)))
                .expect("the table tab remains open");
            view.tabs.active = index;
            view.sync_grid_owner(cx);
            cx.notify();
        })
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text("Blocked".into()))
            });
            view.request_save(cx);
        })
    });
    until(&view, cx, "the transaction step finishes", |view| !view.save.busy);
    view.read_with(cx, |view, _| {
        assert!(view.save.pending.is_none());
        assert!(view.status.contains("transaction"), "{}", view.status);
    });
    assert_eq!(saved_customer(&path, 1), original);
    cx.update(|_, cx| view.update(cx, |view, cx| view.end_transaction(false, cx)));
    until(&view, cx, "the transaction step finishes", |view| {
        view.status == "Transaction rolled back"
    });
}

#[gpui::test]
fn a_reviewed_grid_save_cannot_write_outside_a_transaction_that_opened_later(cx: &mut TestAppContext) {
    let path = orders();
    let original = saved_customer(&path, 1);
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text("Blocked".into()))
            });
            view.request_save(cx);
        })
    });
    until(&view, cx, "the transaction step finishes", |view| {
        view.save.pending.is_some()
    });

    let write = write_session(&path, false);
    let shared = write.begin_transaction().expect("begin a transaction");
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            view.transaction = Some(crate::transaction_ui::TransactionState {
                write,
                shared,
                started: Instant::now(),
                last_activity: Instant::now(),
                statements: 0,
                finishing: false,
                running: None,
            });
        })
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    until(&view, cx, "the transaction step finishes", |view| !view.save.busy);
    view.read_with(cx, |view, _| {
        assert!(view.save.pending.is_some(), "the reviewed save stays pending");
        assert!(view.status.contains("transaction"), "{}", view.status);
    });
    assert_eq!(saved_customer(&path, 1), original);
    cx.update(|_, cx| view.update(cx, |view, cx| view.end_transaction(false, cx)));
    until(&view, cx, "the transaction step finishes", |view| {
        view.status == "Transaction rolled back"
    });
}

#[derive(Clone, Copy)]
enum CommitResult {
    Denied,
    RolledBack,
    ServerRolledBack,
    Unknown,
    CommittedCloseFails,
}

struct DeniedCommit {
    result: CommitResult,
    rolled_back: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl bookie_core::Session for DeniedCommit {
    async fn query_params_controlled(
        &mut self,
        sql: &str,
        _: &[bookie_core::Value],
        _: &bookie_core::OperationControl,
    ) -> Result<bookie_core::QueryResult, bookie_core::DriverError> {
        assert_eq!(sql, "ROLLBACK");
        self.rolled_back.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(bookie_core::QueryResult {
            columns: Vec::new(),
            rows: Vec::new().into(),
            truncated: false,
        })
    }
    async fn commit_controlled(
        &mut self,
        _: &bookie_core::OperationControl,
    ) -> Result<bookie_core::SessionCommitOutcome, bookie_core::DriverError> {
        match self.result {
            CommitResult::Denied => Err(bookie_core::DriverError::PolicyDenied("commit denied".into())),
            CommitResult::RolledBack => Ok(bookie_core::SessionCommitOutcome::RolledBack),
            CommitResult::ServerRolledBack => Err(bookie_core::DriverError::TransactionRolledBackByServer {
                reason: "25P03: terminating connection due to idle-in-transaction timeout".into(),
            }),
            CommitResult::Unknown => Err(bookie_core::DriverError::OperationOutcomeUnknown {
                source: Box::new(bookie_core::DriverError::TimedOut),
            }),
            CommitResult::CommittedCloseFails => Ok(bookie_core::SessionCommitOutcome::Committed),
        }
    }
    fn is_usable(&self) -> bool {
        !matches!(self.result, CommitResult::ServerRolledBack)
    }
    fn transaction_open(&self) -> bool {
        true
    }
    async fn close(self: Box<Self>) -> Result<(), bookie_core::DriverError> {
        if matches!(self.result, CommitResult::CommittedCloseFails) {
            Err(bookie_core::DriverError::Disconnected)
        } else {
            Ok(())
        }
    }
}

#[gpui::test]
fn a_denied_commit_keeps_the_transaction_available_for_rollback(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let rolled_back = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let shared = bookie_app_services::interactive_session::SharedSession::new(Some(
        bookie_app_services::interactive_session::SessionHandle::plain(Box::new(DeniedCommit {
            result: CommitResult::Denied,
            rolled_back: rolled_back.clone(),
        })),
    ));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.transaction = Some(crate::transaction_ui::TransactionState {
                write: write_session(&path, false),
                shared,
                started: Instant::now(),
                last_activity: Instant::now(),
                statements: 1,
                finishing: false,
                running: None,
            });
            view.transaction.as_mut().unwrap().running = Some(crate::transaction_ui::RunningStatement::start());
            view.end_transaction(true, cx);
            assert!(view.status.contains("Wait for the transaction operation"));
            view.transaction.as_mut().unwrap().running = None;
            view.end_transaction(true, cx);
        })
    });
    until(&view, cx, "the transaction step finishes", |view| {
        view.status.starts_with("Commit failed:")
    });
    view.read_with(cx, |view, _| {
        assert!(view.transaction_open(), "denied commit must keep rollback available");
        let notice = view.notices.items.first().expect("a failed commit leaves a notice");
        assert!(notice.text.starts_with("Commit failed:") && !notice.read);
    });
    assert!(!cx.simulate_close(), "an open transaction must prevent window close");
    cx.update(|_, cx| view.update(cx, |view, cx| view.disconnect(cx)));
    view.read_with(cx, |view, _| {
        assert!(view.transaction_open());
        assert!(view.status.contains("before disconnecting"));
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.connect(bookie_gpui::live::Origin::File(path.to_path_buf()), cx);
            assert!(view.transaction_open());
            assert!(view.status.contains("before switching connections"));
        })
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.end_transaction(false, cx)));
    until(&view, cx, "the transaction step finishes", |view| {
        view.status == "Transaction rolled back"
    });
    assert!(rolled_back.load(std::sync::atomic::Ordering::SeqCst));
}

#[gpui::test]
fn terminal_commit_outcomes_are_not_reported_as_successful_retries(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    use crate::notifications::NoticeKind;
    for (result, expected, notice) in [
        (
            CommitResult::RolledBack,
            "Transaction rolled back by the server",
            Some(NoticeKind::Error),
        ),
        (
            CommitResult::ServerRolledBack,
            "Transaction rolled back by the server before Commit",
            Some(NoticeKind::Error),
        ),
        (
            CommitResult::Unknown,
            "Transaction outcome may be unknown",
            Some(NoticeKind::UnknownOutcome),
        ),
        (
            CommitResult::CommittedCloseFails,
            "Transaction committed; closing the session failed",
            Some(NoticeKind::Error),
        ),
    ] {
        let path = orders();
        let (view, cx) = saving_view(cx, &path);
        let shared = bookie_app_services::interactive_session::SharedSession::new(Some(
            bookie_app_services::interactive_session::SessionHandle::plain(Box::new(DeniedCommit {
                result,
                rolled_back: Default::default(),
            })),
        ));
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.transaction = Some(crate::transaction_ui::TransactionState {
                    write: write_session(&path, false),
                    shared: shared.clone(),
                    started: Instant::now(),
                    last_activity: Instant::now(),
                    statements: 1,
                    finishing: false,
                    running: None,
                });
                view.end_transaction(true, cx);
                assert!(view.transaction_open());
                view.end_transaction(false, cx);
            })
        });
        until(&view, cx, "the transaction step finishes", |view| {
            view.status.starts_with(expected)
        });
        view.read_with(cx, |view, _| {
            assert!(view.status.starts_with(expected), "{}", view.status);
            assert!(!view.transaction_open());
            assert_eq!(view.notices.items.first().map(|item| item.kind), notice);
            assert!(view.notices.items.iter().all(|item| !item.read));
        });
        assert!(
            shared.try_is_closed() == Some(true),
            "terminal operation must release its session"
        );
    }
}

#[gpui::test]
fn an_idle_transaction_notice_is_removed_when_its_transaction_ends(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    open_transaction(&view, cx, &path);
    view.read_with(cx, |view, _| assert_eq!(view.transaction_idle_warning(), None));
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            if let Some(transaction) = view.transaction.as_mut() {
                transaction.last_activity = Instant::now() - std::time::Duration::from_secs(6 * 60);
            }
        })
    });
    view.read_with(cx, |view, _| {
        let warning = view.transaction_idle_warning().expect("an idle warning");
        assert!(warning.starts_with("Idle for 6 min"), "{warning}");
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.sync_idle_notice(cx)));
    cx.update(|_, cx| view.update(cx, |view, cx| view.sync_idle_notice(cx)));
    view.read_with(cx, |view, _| {
        let idle: Vec<_> = view
            .notices
            .items
            .iter()
            .filter(|notice| notice.kind == crate::notifications::NoticeKind::IdleTransaction)
            .collect();
        assert_eq!(idle.len(), 1, "one unread notice, not one per refresh");
        assert!(!idle[0].read);
    });
    cx.update(|_, cx| view.update(cx, |view, _cx| view.status = "Clicked a cell".into()));
    view.read_with(cx, |view, _| {
        assert_eq!(view.notices.unread(), 1, "a status change keeps it")
    });
    cx.simulate_resize(gpui::size(gpui::px(WIDE), gpui::px(800.0)));
    cx.run_until_parked();
    let bell = cx
        .debug_bounds("notifications")
        .expect("the notification bell is visible");
    cx.simulate_click(bell.center(), Default::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("notice-1").is_some(), "the idle notice is visible");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    let rollback = cx
        .debug_bounds("rollback-transaction")
        .expect("the toolbar can roll back");
    cx.simulate_click(rollback.center(), Default::default());
    cx.run_until_parked();
    until(&view, cx, "the transaction step finishes", |view| {
        view.status == "Transaction rolled back"
    });
    open_transaction(&view, cx, &path);
    cx.run_until_parked();
    let bell = cx
        .debug_bounds("notifications")
        .expect("the notification bell is visible");
    cx.simulate_click(bell.center(), Default::default());
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("notice-1").is_none(),
        "a later transaction cannot inherit the old notice"
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|_, cx| view.update(cx, |view, cx| view.end_transaction(false, cx)));
    until(&view, cx, "the later transaction cleanup", |view| {
        view.transaction.is_none()
    });
}

#[gpui::test]
fn a_transaction_statement_is_refused_while_a_schema_context_is_set(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let original = saved_customer(&path, 1);
    open_transaction(&view, cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.schema_context = Some("main".into());
            view.run_sql_with_mapping(
                "UPDATE orders SET customer = 'Elsewhere' WHERE id = 1".into(),
                Vec::new(),
                None,
                None,
                cx,
            );
            let transaction = view.transaction.as_ref().expect("still open");
            assert!(transaction.running.is_none(), "{}", view.status);
            assert_eq!(transaction.statements, 0);
            assert!(view.status.contains("schema"), "{}", view.status);
        })
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.end_transaction(false, cx)));
    until(&view, cx, "the transaction is rolled back", |view| {
        view.transaction.is_none()
    });
    view.read_with(cx, |view, _| assert_eq!(view.status, "Transaction rolled back"));
    assert_eq!(saved_customer(&path, 1), original);
}

fn hold_transaction(view: &gpui::Entity<GridView>, cx: &mut gpui::VisualTestContext, path: &std::path::Path) {
    let write = write_session(path, false);
    let shared = write.begin_transaction().expect("begin a transaction");
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            view.transaction = Some(crate::transaction_ui::TransactionState {
                write,
                shared,
                started: Instant::now(),
                last_activity: Instant::now(),
                statements: 0,
                finishing: false,
                running: None,
            });
        })
    });
}

#[gpui::test]
fn grid_writes_are_refused_while_a_transaction_is_open_and_nothing_is_written(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text("Outside".into()))
            });
            view.edits_changed();
            view.request_save(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, _| assert!(view.save.pending.is_some(), "{}", view.status));
    hold_transaction(&view, cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.confirm_save(cx);
            assert_eq!(view.status, crate::save_ui::TRANSACTION_BLOCKS_SAVE);
            assert!(!view.save.busy);
            view.cancel_save(cx);
            view.request_save(cx);
            assert_eq!(view.status, crate::save_ui::TRANSACTION_BLOCKS_SAVE);
            view.discard_view_edits(cx);
            view.click_row(0, false, cx);
            view.request_delete(cx);
            assert_eq!(view.status, crate::save_ui::TRANSACTION_BLOCKS_SAVE);
            view.open_insert_form(cx);
            view.open_import_bar(cx);
            view.open_structure_bar(
                bookie_app_services::structure_change_plan::StructureChangeKind::DropTable,
                cx,
            );
            assert!(!view.form_open());
            assert!(!view.save.busy && view.save.pending.is_none());
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, _| assert!(view.save.pending.is_none() && !view.save.busy));
    assert_eq!(
        saved_customer(&path, 1),
        "Ada",
        "nothing was written beside the transaction"
    );
    cx.update(|_, cx| view.update(cx, |view, cx| view.end_transaction(false, cx)));
    until(&view, cx, "the transaction step finishes", |view| {
        view.transaction.is_none()
    });
}

#[gpui::test]
fn a_transaction_does_not_start_while_a_save_waits_for_review(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text("Pending".into()))
            });
            view.edits_changed();
            view.request_save(cx);
        })
    });
    settle_saving(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            assert!(view.save.pending.is_some(), "{}", view.status);
            view.begin_transaction(cx);
            assert!(!view.transaction_open());
            view.save.busy = true;
            view.save.pending = None;
            view.begin_transaction(cx);
            assert!(!view.transaction_open());
            view.save.busy = false;
        })
    });
}

#[gpui::test]
fn a_statement_sent_while_the_transaction_starts_is_refused_with_a_reason(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.transaction_starting = true;
            view.status.clear();
            view.run_in_transaction("UPDATE orders SET customer = 'Early' WHERE id = 1".into(), cx);
            assert_eq!(view.status, "Wait for the transaction to start");
            view.transaction_starting = false;
        })
    });
    assert_eq!(saved_customer(&path, 1), "Ada");
}

#[gpui::test]
fn a_transaction_statement_can_be_stopped_and_unrelated_loads_do_not_cancel_or_drop_it(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    open_transaction(&view, cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.run_in_transaction("SELECT customer FROM orders WHERE id = 1".into(), cx);
            view.invalidate_background();
            view.loads.invalidate();
            let statement = view.transaction_statement().expect("the statement runs");
            assert!(!statement.cancel.is_cancelled(), "an unrelated load must not cancel it");
        })
    });
    until(&view, cx, "the transaction step finishes", |view| {
        !view.transaction_statement_running()
    });
    view.read_with(cx, |view, cx| {
        let transaction = view.transaction.as_ref().expect("still open");
        assert_eq!(transaction.statements, 1, "{}", view.status);
        assert_eq!(view.runs(cx).slots.len(), 1, "the result is kept: {}", view.status);
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.run_in_transaction("SELECT customer FROM orders".into(), cx);
            view.stop_query();
            let statement = view.transaction_statement().expect("the statement runs");
            assert!(
                statement.cancel.is_cancelled(),
                "Stop reaches the transaction statement"
            );
        })
    });
    until(&view, cx, "the transaction step finishes", |view| {
        !view.transaction_statement_running()
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.end_transaction(false, cx)));
    until(&view, cx, "the transaction step finishes", |view| {
        view.transaction.is_none()
    });
}
