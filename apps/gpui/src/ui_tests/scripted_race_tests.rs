use std::sync::Arc;

use bookie_app_services::scripted_driver::{Reply, Script, ScriptedDriver};
use bookie_core::{TableInfo, Value};
use gpui::TestAppContext;
use tokio::sync::Notify;

fn scripted_session(script: &Arc<Script>) -> Arc<bookie_gpui::live::LiveSession> {
    scripted_session_with_tables(script, &["orders"])
}

fn scripted_session_with_tables(script: &Arc<Script>, names: &[&str]) -> Arc<bookie_gpui::live::LiveSession> {
    scripted_session_with_catalog(script, names, false)
}

fn scripted_session_with_catalog(
    script: &Arc<Script>,
    names: &[&str],
    catalog_truncated: bool,
) -> Arc<bookie_gpui::live::LiveSession> {
    scripted_session_with_relations(
        script,
        names
            .iter()
            .map(|name| TableInfo {
                schema: None,
                name: (*name).into(),
            })
            .collect(),
        catalog_truncated,
    )
}

fn scripted_session_with_relations(
    script: &Arc<Script>,
    tables: Vec<TableInfo>,
    catalog_truncated: bool,
) -> Arc<bookie_gpui::live::LiveSession> {
    script.set_tables(tables);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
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
    let mut opened = runtime
        .block_on(sessions.open_scripted_for_tests(&control))
        .expect("scripted session");
    opened.catalog_truncated = catalog_truncated;
    bookie_gpui::live::LiveSession::from_store(runtime, sessions, opened)
}

#[gpui::test]
fn an_incomplete_catalog_is_marked_in_the_sidebar(cx: &mut TestAppContext) {
    let (view, cx) = crate::ui_tests::open(cx);
    let live = scripted_session_with_catalog(&Script::new(), &["orders"], true);
    view.update(cx, |view, cx| {
        view.catalog.tables = live.tables().as_ref().clone();
        view.live = Some(live);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("catalog-truncated").is_some());
}

#[gpui::test]
fn hiding_and_showing_schemas_refetches_the_catalog(cx: &mut TestAppContext) {
    let (view, cx) = crate::ui_tests::open(cx);
    let script = Script::new();
    let live = scripted_session_with_relations(
        &script,
        ["public", "private"]
            .into_iter()
            .map(|schema| TableInfo {
                schema: Some(schema.into()),
                name: "items".into(),
            })
            .collect(),
        false,
    );
    view.update(cx, |view, cx| {
        view.catalog.tables = live.tables().as_ref().clone();
        view.live = Some(live.clone());
        cx.notify();
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.run_schema_menu_item(crate::sidebar::schema_ui::SchemaMenuItem::Hide, "private", window, cx);
        });
    });
    cx.run_until_parked();
    assert!(
        live.is_current_inventory_refresh(1),
        "hiding a schema should start a catalog refresh"
    );
    view.read_with(cx, |view, _| {
        assert!(
            view.is_current_session(&live),
            "the refresh must still belong to the active session"
        );
        assert!(view.sidebar.hidden_schemas.contains("private"));
        assert!(
            view.catalog
                .tables
                .iter()
                .all(|table| table.schema.as_deref() != Some("private")),
            "catalog after hiding a schema still contains it"
        );
    });

    cx.update(|_, cx| view.update(cx, |view, cx| view.show_hidden_schemas(cx)));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.sidebar.hidden_schemas.is_empty());
        assert!(
            view.catalog
                .tables
                .iter()
                .any(|table| table.schema.as_deref() == Some("private"))
        );
    });
}

fn numbers(value: i64) -> Reply {
    Reply::Rows {
        columns: vec!["n".into()],
        rows: vec![vec![Value::Int(value)]],
    }
}

fn start_query(
    view: &gpui::Entity<crate::GridView>,
    cx: &mut gpui::VisualTestContext,
    session: &Arc<bookie_gpui::live::LiveSession>,
    sql: &str,
) {
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.live = Some(session.clone());
            view.invalidate_query();
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.run_sql(sql.to_string(), cx);
        })
    });
}

fn from_another_thread_once_the_driver_is_called(
    dispatch: std::sync::mpsc::Receiver<()>,
    act: impl FnOnce() + Send + 'static,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        dispatch
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the scripted operation must enter the driver");
        act();
    })
}

fn tick_until_idle(view: &gpui::Entity<crate::GridView>, cx: &mut gpui::VisualTestContext) {
    let started = std::time::Instant::now();
    while view.read_with(cx, |view, _| view.panel.running.is_some()) {
        assert!(started.elapsed().as_secs() < 10, "the run must end");
        cx.executor().tick();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[gpui::test]
fn stopping_a_query_the_driver_never_confirms_ends_promptly_and_says_the_outcome_is_unconfirmed(
    cx: &mut TestAppContext,
) {
    let script = Script::new();
    let (entered, dispatch) = std::sync::mpsc::channel();
    script.on("HELD", Reply::Signal(entered, Box::new(Reply::Hold)));
    let session = scripted_session(&script);
    let (view, cx) = crate::ui_tests::open(cx);
    start_query(&view, cx, &session, "SELECT HELD");
    let stop = view.read_with(cx, |view, _| view.queries.cancel.clone());
    let cancel = from_another_thread_once_the_driver_is_called(dispatch, move || stop.cancel());
    tick_until_idle(&view, cx);
    cancel.join().expect("cancel the held operation");

    assert_eq!(
        script.abandoned(),
        1,
        "the held driver call was dropped, not left running"
    );
    view.read_with(cx, |view, _| {
        let slot = view.run_tabs.slots.last().expect("the stopped run keeps a tab");
        assert!(
            slot.failure.is_some() && view.status.contains("could not be confirmed"),
            "a driver that never confirms the cancel is reported as unconfirmed, not as cancelled: {}",
            view.status
        );
    });
}

#[gpui::test]
fn a_failed_query_reaches_the_notification_centre_and_keeps_its_result(cx: &mut TestAppContext) {
    let script = Script::new();
    script.on("BROKEN", Reply::Fail("query rejected".into()));
    let session = scripted_session(&script);
    let (view, cx) = crate::ui_tests::open(cx);
    start_query(&view, cx, &session, "SELECT BROKEN");
    tick_until_idle(&view, cx);

    view.read_with(cx, |view, _| {
        let notice = view.notices.items.first().expect("query failure has a notice");
        assert_eq!(notice.kind, crate::notifications::NoticeKind::Error);
        assert!(!notice.read, "query failures stay unread");
        assert_eq!(view.status, notice.text);
        assert!(view.run_tabs.slots.last().is_some_and(|slot| slot.failure.is_some()));
    });
}

#[gpui::test]
async fn a_query_finishes_after_switching_away_from_its_tab(cx: &mut TestAppContext) {
    let gate = Arc::new(Notify::new());
    let script = Script::new();
    script.on("SELECT N", Reply::AfterGate(gate.clone(), Box::new(numbers(111))));
    let session = scripted_session(&script);
    let (view, cx) = crate::ui_tests::open(cx);
    start_query(&view, cx, &session, "SELECT N");
    cx.update(|window, cx| view.update(cx, |view, cx| view.select_tab(0, window, cx)));
    gate.notify_one();
    let started = std::time::Instant::now();
    while view.read_with(cx, |view, _| view.panel.running.is_some()) {
        assert!(started.elapsed().as_secs() < 10, "the released query finishes");
        cx.run_until_parked();
        cx.executor().timer(std::time::Duration::from_millis(10)).await;
    }
    view.read_with(cx, |view, _| {
        assert_eq!(view.tabs.active, 0, "completion must not switch tabs");
        let slot = view.run_tabs.slots.last().expect("query result remains available");
        assert!(slot.failure.is_none(), "{}", view.status);
        assert_eq!(
            slot.source.as_ref().expect("result").row(0),
            vec![crate::Cell::Int(111)]
        );
    });
}

#[gpui::test]
fn a_result_that_arrives_after_a_connection_switch_is_dropped_and_the_next_run_works(cx: &mut TestAppContext) {
    let gate = Arc::new(Notify::new());
    let first = Script::new();
    let (entered, dispatch) = std::sync::mpsc::channel();
    first.on(
        "SELECT N",
        Reply::Signal(
            entered,
            Box::new(Reply::AfterGate(gate.clone(), Box::new(numbers(111)))),
        ),
    );
    let second = Script::new();
    second.on("SELECT N", numbers(222));
    let (first_session, second_session) = (scripted_session(&first), scripted_session(&second));
    let (view, cx) = crate::ui_tests::open(cx);

    start_query(&view, cx, &first_session, "SELECT N");
    let before = view.read_with(cx, |view, _| view.run_tabs.slots.len());
    cx.update(|_, cx| view.update(cx, |view, _| view.live = Some(second_session.clone())));
    let release = from_another_thread_once_the_driver_is_called(dispatch, move || gate.notify_one());
    tick_until_idle(&view, cx);
    release.join().expect("release the old result");

    view.read_with(cx, |view, _| {
        assert_eq!(view.run_tabs.slots.len(), before, "the late result added no run");
        assert!(
            view.run_tabs.slots.iter().all(|slot| slot.source.is_none()),
            "the old connection's late rows must not reach a result tab"
        );
    });

    start_query(&view, cx, &second_session, "SELECT N");
    tick_until_idle(&view, cx);
    view.read_with(cx, |view, _| {
        let slot = view.run_tabs.slots.last().expect("the second run keeps a tab");
        assert!(slot.failure.is_none(), "{}", view.status);
        assert!(
            slot.source.is_some(),
            "the current connection's rows arrive: {}",
            view.status
        );
    });
}

#[gpui::test]
fn a_table_load_overtaken_by_opening_another_table_never_replaces_the_newer_one(cx: &mut TestAppContext) {
    let gate = Arc::new(Notify::new());
    let script = Script::new();
    script.on("ROWS orders", Reply::AfterGate(gate.clone(), Box::new(numbers(111))));
    script.on("ROWS items", numbers(222));
    let session = scripted_session_with_tables(&script, &["orders", "items"]);
    let orders = TableInfo {
        schema: None,
        name: "orders".into(),
    };
    let items = TableInfo {
        schema: None,
        name: "items".into(),
    };
    let (view, cx) = crate::ui_tests::open(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.live = Some(session.clone());
            view.catalog.tables = vec![orders.clone(), items.clone()];
            view.open_table_named(&orders, window, cx);
            view.open_table_named(&items, window, cx);
        })
    });
    gate.notify_one();
    let started = std::time::Instant::now();
    while view.read_with(cx, |view, _| *view.grid_table() != items) {
        let (status, grid) = view.read_with(cx, |v, _| (v.status.clone(), v.grid_table().clone()));
        assert!(
            started.elapsed().as_secs() < 10,
            "the newer table must load; status {status:?} grid {grid:?}"
        );
        cx.executor().tick();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    for _ in 0..20 {
        cx.executor().tick();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    view.read_with(cx, |view, _| {
        assert_eq!(*view.grid_table(), items, "{}", view.status);
        assert!(matches!(view.tabs.current(), crate::Tab::Table(table) if *table == items));
    });
}

#[gpui::test]
fn closing_the_table_that_owns_a_load_cancels_only_its_work(cx: &mut TestAppContext) {
    let gate = Arc::new(Notify::new());
    let script = Script::new();
    script.on("ROWS items", Reply::AfterGate(gate.clone(), Box::new(numbers(222))));
    let session = scripted_session_with_tables(&script, &["items", "orders"]);
    let owner = bookie_gpui::shell::table_info("items");
    let other = bookie_gpui::shell::table_info("orders");
    let owner_tab = crate::Tab::Table(owner.clone());
    let other_tab = crate::Tab::Table(other.clone());
    let (view, cx) = crate::ui_tests::open(cx);

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.live = Some(session);
            view.catalog.tables = vec![owner.clone(), other.clone()];
            view.set_grid_table(other.clone());
            view.tabs.open_table(&owner);
            view.tabs.open_table(&other);
            view.open_table_named(&owner, window, cx);
        });
    });
    view.update(cx, |view, cx| {
        let cancel = view.loads.cancel.clone();
        for (tab, cancelled) in [(other_tab, false), (owner_tab.clone(), true)] {
            let index = view.tabs.items.iter().position(|item| item == &tab).unwrap();
            view.close_tab(index, cx);
            assert_eq!(cancel.is_cancelled(), cancelled);
        }
    });
    gate.notify_one();
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(!view.tabs.items.contains(&owner_tab));
        assert!(
            view.table_pane_for(&owner).is_none(),
            "the cancelled load fills no grid"
        );
        assert!(view.table_pane_for(&other).is_none(), "a closed tab drops its grid");
    });
}

fn scripted_write_session(script: &Arc<Script>) -> Arc<bookie_gpui::live::WriteSession> {
    script.set_tables(vec![TableInfo {
        schema: None,
        name: "orders".into(),
    }]);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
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
        .block_on(sessions.open_scripted_writable_for_tests(&control))
        .expect("writable scripted session");
    Arc::new(bookie_gpui::live::WriteSession::from_scripted_store_for_tests(
        runtime,
        sessions,
        opened.session_id,
    ))
}

#[gpui::test]
fn stopping_a_transaction_statement_the_driver_holds_ends_it_and_keeps_the_transaction_usable(cx: &mut TestAppContext) {
    let script = Script::new();
    let (entered, dispatch) = std::sync::mpsc::channel();
    script.on("HELD", Reply::Signal(entered, Box::new(Reply::Hold)));
    let write = scripted_write_session(&script);
    let shared = write
        .begin_transaction_controlled(&tokio_util::sync::CancellationToken::new())
        .expect("transaction");
    let session = scripted_session(&script);
    let (view, cx) = crate::ui_tests::open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.live = Some(session.clone());
            view.transaction = Some(crate::transaction_ui::TransactionState {
                write,
                shared,
                started: std::time::Instant::now(),
                last_activity: std::time::Instant::now(),
                statements: 0,
                finishing: false,
                running: None,
            });
            view.run_in_transaction("SELECT HELD".into(), cx);
        })
    });
    let stop = view.read_with(cx, |view, _| view.transaction_statement().map(|s| s.cancel.clone()));
    let stop = stop.expect("the statement is running");
    let cancel = from_another_thread_once_the_driver_is_called(dispatch, move || stop.cancel());
    let started = std::time::Instant::now();
    while view.read_with(cx, |view, _| view.transaction_statement_running()) {
        assert!(
            started.elapsed().as_secs() < 10,
            "Stop must end a held transaction statement"
        );
        cx.executor().tick();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    cancel.join().expect("cancel the held operation");
    assert_eq!(script.abandoned(), 1, "the held driver call was dropped");
    view.read_with(cx, |view, _| {
        assert!(
            view.transaction.is_some(),
            "a stopped statement leaves the transaction open"
        );
        assert!(view.status.contains("cancelled"), "{}", view.status);
    });
}

#[gpui::test]
fn a_reload_that_fails_after_a_save_says_the_save_happened_and_the_reload_did_not(cx: &mut TestAppContext) {
    let script = Script::new();
    script.on("ROWS orders", Reply::Fail("boom".into()));
    let session = scripted_session(&script);
    let orders = TableInfo {
        schema: None,
        name: "orders".into(),
    };
    let (view, cx) = crate::ui_tests::open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.live = Some(session.clone());
            view.catalog.tables = vec![orders.clone()];
            view.set_grid_table(orders.clone());
            view.tabs.open_table(&orders);
            view.reload_after_save(orders.clone(), "Saved 1 change".into(), cx);
        })
    });
    let started = std::time::Instant::now();
    while view.read_with(cx, |view, _| view.save.busy) {
        assert!(started.elapsed().as_secs() < 10, "the reload must finish");
        cx.executor().tick();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    view.read_with(cx, |view, _| {
        assert!(
            view.status
                .starts_with("Saved 1 change, but the table could not be reloaded"),
            "{}",
            view.status
        );
        assert!(view.status.contains("boom"), "{}", view.status);
    });
}
