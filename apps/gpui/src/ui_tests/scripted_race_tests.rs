use std::sync::Arc;

use bookie_app_services::scripted_driver::{Reply, Script, ScriptedDriver};
use bookie_core::{TableInfo, Value};
use gpui::TestAppContext;
use tokio::sync::Notify;

fn scripted_session(script: &Arc<Script>) -> Arc<bookie_gpui::live::LiveSession> {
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
        .block_on(sessions.open_scripted_for_tests(&control))
        .expect("scripted session");
    bookie_gpui::live::LiveSession::from_store(runtime, sessions, opened)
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
            view.sync_grid_owner();
            view.run_sql(sql.to_string(), cx);
        })
    });
}

fn from_another_thread_once_the_driver_is_called(
    script: &Arc<Script>,
    needle: &'static str,
    act: impl FnOnce() + Send + 'static,
) {
    let script = script.clone();
    std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !script.calls().iter().any(|call| call.contains(needle)) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        act();
    });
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
    script.on("HELD", Reply::Hold);
    let session = scripted_session(&script);
    let (view, cx) = crate::ui_tests::open(cx);
    start_query(&view, cx, &session, "SELECT HELD");
    let stop = view.read_with(cx, |view, _| view.queries.cancel.clone());
    from_another_thread_once_the_driver_is_called(&script, "HELD", move || stop.cancel());
    tick_until_idle(&view, cx);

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
fn a_result_that_arrives_after_a_connection_switch_is_dropped_and_the_next_run_works(cx: &mut TestAppContext) {
    let gate = Arc::new(Notify::new());
    let first = Script::new();
    first.on("SELECT N", Reply::AfterGate(gate.clone(), Box::new(numbers(111))));
    let second = Script::new();
    second.on("SELECT N", numbers(222));
    let (first_session, second_session) = (scripted_session(&first), scripted_session(&second));
    let (view, cx) = crate::ui_tests::open(cx);

    start_query(&view, cx, &first_session, "SELECT N");
    let before = view.read_with(cx, |view, _| view.run_tabs.slots.len());
    cx.update(|_, cx| view.update(cx, |view, _| view.live = Some(second_session.clone())));
    from_another_thread_once_the_driver_is_called(&first, "SELECT N", move || gate.notify_one());
    tick_until_idle(&view, cx);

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
