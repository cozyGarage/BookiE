use std::time::Instant;

use gpui::{KeyDownEvent, KeyUpEvent, Keystroke, TestAppContext};
use gpui_kit::test::{TestQueryExt, TestWindowExt};

use crate::live_ui_tests::open_live;
use crate::text_input;
use crate::ui::keys::Surface;
use crate::ui_tests::test_kit::{Orders, add_rooted_grid, orders, until, until_with_context};
use crate::{GridView, Work};
use bookie_core::TableInfo;

fn press_key(cx: &mut gpui::VisualTestContext, key: &str) {
    let keystroke = cx.update(|_, cx| Keystroke::parse_with_os(key, cx.platform_info().os).unwrap());
    cx.simulate_event(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(KeyUpEvent { keystroke });
}

#[path = "paste_literal_save_tests.rs"]
mod paste_literal_save_tests;

struct TestDirectory(std::path::PathBuf);

impl TestDirectory {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("bookie-gpui-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&path).expect("create a private test directory");
        Self(path)
    }

    fn file(&self, name: &str) -> std::path::PathBuf {
        self.0.join(name)
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn writable_table(path: &std::path::Path) -> std::sync::Arc<bookie_gpui::live::LiveTable> {
    use bookie_gpui::live::{LiveSession, Origin};
    let mut session = LiveSession::open(&Origin::File(path.to_path_buf())).expect("open");
    std::sync::Arc::get_mut(&mut session)
        .expect("the session is not shared yet")
        .writable = Some(uuid::Uuid::new_v4());
    let table = session
        .tables()
        .iter()
        .find(|table| table.name == "orders")
        .cloned()
        .expect("orders is listed");
    std::sync::Arc::new(
        session
            .load_table_controlled(&table, 100, &tokio_util::sync::CancellationToken::new())
            .expect("load"),
    )
}

pub(crate) fn write_session(
    path: &std::path::Path,
    read_only: bool,
) -> std::sync::Arc<bookie_gpui::live::WriteSession> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let sessions = bookie_app_services::read_session_store::ReadSessionStore::new(
        std::sync::Arc::new(drivers_registry::default_registry()),
        std::sync::Arc::new(bookie_app_services::database_service::DatabaseService::new_isolated()),
    );
    let control = bookie_core::OperationControl::with_timeout(std::time::Duration::from_secs(10));
    let opened = runtime
        .block_on(sessions.open_file_writable_for_tests(path, read_only, &control))
        .expect("a writable session");
    std::sync::Arc::new(bookie_gpui::live::WriteSession::from_parts(
        runtime,
        sessions,
        opened.session_id,
    ))
}

pub(crate) fn saved_customer(path: &std::path::Path, id: u32) -> String {
    use bookie_gpui::live::{LiveSession, Origin};
    use bookie_gpui::model::CellText;
    use bookie_gpui::source::ResultSource;
    let live = LiveSession::open(&Origin::File(path.to_path_buf())).expect("open");
    let table = live
        .run_query(&format!("SELECT customer FROM orders WHERE id = {id}"), 10)
        .expect("query");
    table.row(0)[0].display()
}

pub(crate) fn saving_view<'a>(
    cx: &'a mut TestAppContext,
    path: &std::path::Path,
) -> (gpui::Entity<GridView>, &'a mut gpui::VisualTestContext) {
    let table = writable_table(path);
    cx.update(text_input::bind_keys);
    let (view, cx) = add_rooted_grid(cx, move |window, cx| {
        let mut view = GridView::with_source(table.clone(), Instant::now(), window, cx);
        view.attach_live(table.clone(), cx);
        view
    });
    cx.update(|window, cx| {
        let focus = view.read(cx).table_focus(cx);
        window.focus(&focus, cx);
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    (view, cx)
}

pub(crate) fn settle_saving(cx: &mut gpui::VisualTestContext) {
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
}

fn read_when_written(
    view: &gpui::Entity<GridView>,
    cx: &mut gpui::VisualTestContext,
    path: &std::path::Path,
    ready: impl Fn(&str) -> bool,
) -> String {
    let read = || std::fs::read_to_string(path).unwrap_or_default();
    until(view, cx, &format!("writing {}", path.display()), |_| ready(&read()));
    read()
}

fn queue_edit(view: &gpui::Entity<GridView>, cx: &mut gpui::VisualTestContext, text: &str) {
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| {
                edit.edits.insert((0, 1), bookie_gpui::model::Cell::Text(text.into()))
            });
            view.edits_changed();
        })
    });
}

#[gpui::test]
fn saving_an_edit_after_another_writer_changed_the_row_preserves_the_other_value(cx: &mut TestAppContext) {
    use bookie_core::ConnectOptions;
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    queue_edit(&view, cx, "My edit");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let registry = drivers_registry::default_registry();
        let connection = registry
            .get("sqlite")
            .unwrap()
            .connect(ConnectOptions {
                database: path.to_string_lossy().to_string(),
                ..Default::default()
            })
            .await
            .unwrap();
        connection
            .execute("UPDATE orders SET customer = 'Other writer' WHERE id = 1")
            .await
            .unwrap();
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.request_save(cx)));
    until(&view, cx, "save review", |view| view.save.pending.is_some());
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    until(&view, cx, "save conflict", |view| {
        !view.save.busy && view.save.banner.is_some()
    });
    view.read_with(cx, |view, cx| {
        let (message, is_error) = view.save.banner.as_ref().expect("a save failure is shown");
        assert!(*is_error && message.contains("row changed"), "{message}");
        assert!(
            !view.cell_edit(cx).edits.is_empty(),
            "the failed edit remains available"
        );
    });
    assert_eq!(saved_customer(&path, 1), "Other writer");
}

#[gpui::test]
fn a_cell_value_that_looks_like_sql_is_saved_as_literal_text(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    let value = "upper('x') || datetime('now'); DROP TABLE orders; --";
    queue_edit(&view, cx, value);
    cx.update(|_, cx| view.update(cx, |view, cx| view.request_save(cx)));
    until(&view, cx, "save review", |view| view.save.pending.is_some());
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    crate::ui_tests::test_kit::until_with_context(&view, cx, "save finishes", |view, cx| {
        !view.save.busy && view.save.pending.is_none() && view.cell_edit(cx).edits.is_empty()
    });
    assert_eq!(saved_customer(&path, 1), value, "the value is bound, never evaluated");
    let live =
        bookie_gpui::live::LiveSession::open(&bookie_gpui::live::Origin::File(path.to_path_buf())).expect("open");
    use bookie_gpui::source::ResultSource;
    assert_eq!(
        live.run_query("SELECT id FROM orders", 100)
            .expect("the table still exists")
            .total(),
        6,
        "no statement inside the value ran"
    );
}

#[gpui::test]
fn editing_a_blob_in_a_text_column_saves_bytes_not_the_preview_label(cx: &mut TestAppContext) {
    use bookie_gpui::model::{Cell, CellText};
    let path = orders();
    let original: Vec<u8> = (0..=u8::MAX).collect();
    let replacement: Vec<u8> = original.iter().rev().copied().collect();
    let hex = original.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        use bookie_core::ConnectOptions;
        let connection = drivers_registry::default_registry()
            .get("sqlite")
            .expect("SQLite driver")
            .connect(ConnectOptions {
                database: path.to_string_lossy().to_string(),
                ..Default::default()
            })
            .await
            .expect("SQLite connection");
        connection
            .execute(&format!("UPDATE orders SET customer = X'{hex}' WHERE id = 1"))
            .await
            .expect("store a BLOB in the TEXT column");
    });
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let cell = view.cell_at(0, 1, cx);
            assert_eq!(cell, Cell::Bytes(original.clone()));
            assert_eq!(view.grid(cx).source.columns()[1].data_type, "TEXT");
            let preview = bookie_gpui::preview::cell_preview(&cell);
            assert!(preview.ends_with("(256 bytes total)"), "{preview}");
            view.set_binary_mode(1, crate::binary_mode::BinaryMode::Hex, cx);
            view.start_edit(0, 1, window, cx);
            assert!(
                view.cell_edit(cx)
                    .active
                    .as_ref()
                    .is_some_and(|editing| editing.full_value)
            );
            let editor = view.cell_edit(cx).value_editor.clone();
            assert_eq!(editor.read(cx).value().as_ref(), cell.display());
            assert_ne!(editor.read(cx).value().as_ref(), preview);
            editor.update(cx, |editor, cx| {
                editor.set_value(&Cell::Bytes(replacement.clone()).display(), window, cx);
            });
            view.apply_active_cell_edit(window, cx);
        });
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.request_save(cx)));
    until(&view, cx, "save review", |view| view.save.pending.is_some());
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    until_with_context(&view, cx, "save finishes", |view, cx| {
        !view.save.busy && view.save.pending.is_none() && view.cell_edit(cx).edits.is_empty()
    });
    let saved = bookie_gpui::live::LiveSession::open(&bookie_gpui::live::Origin::File(path.to_path_buf()))
        .expect("reopen SQLite file");
    use bookie_gpui::source::ResultSource;
    let stored = saved
        .run_query("SELECT customer FROM orders WHERE id = 1", 10)
        .expect("read saved BLOB")
        .row(0)[0]
        .clone();
    assert_eq!(stored, Cell::Bytes(replacement));
}

#[gpui::test]
fn a_duckdb_grid_save_refreshes_the_open_table_and_later_queries(cx: &mut TestAppContext) {
    use bookie_core::ConnectOptions;
    use bookie_gpui::model::CellText;
    use bookie_gpui::source::ResultSource;

    let directory = TestDirectory::new("duckdb-save-refresh");
    let path = directory.file("orders.duckdb");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let driver = drivers_registry::default_registry().get("duckdb").unwrap();
        driver.initialize_new_database_file(&path).unwrap();
        let connection = driver
            .connect(ConnectOptions {
                database: path.to_string_lossy().into_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        connection
            .execute("CREATE TABLE orders (id BIGINT PRIMARY KEY, customer VARCHAR)")
            .await
            .unwrap();
        connection
            .execute("INSERT INTO orders VALUES (1, 'Ada')")
            .await
            .unwrap();
    });

    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            view.search.origin = Some(bookie_gpui::live::Origin::File(path.clone()));
        })
    });
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    queue_edit(&view, cx, "Grace");
    cx.update(|_, cx| view.update(cx, |view, cx| view.request_save(cx)));
    until(&view, cx, "save review", |view| view.save.pending.is_some());
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    until_with_context(&view, cx, "save and table reload", |view, cx| {
        !view.save.busy && view.cell_edit(cx).edits.is_empty()
    });

    assert_eq!(saved_customer(&path, 1), "Grace", "the write reached the DuckDB file");
    let live = view.read_with(cx, |view, _| view.live.clone().expect("live DuckDB session"));
    let query = live
        .run_query("SELECT customer FROM orders WHERE id = 1", 10)
        .expect("a new query runs against the open DuckDB session");
    assert_eq!(query.row(0)[0].display(), "Grace");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).source.row(0)[1].display(), "Grace");
    });
}

#[gpui::test]
fn a_write_the_guard_denies_leaves_the_database_unchanged_and_keeps_the_edit(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, true);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    queue_edit(&view, cx, "Denied");
    cx.simulate_keystrokes("ctrl-s");
    settle_saving(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert!(
            view.status.starts_with("Could not save") && view.status.contains("read-only"),
            "expected the read-only policy denial: {}",
            view.status
        );
        let (text, is_error) = view.save.banner.clone().expect("an error banner");
        assert!(is_error && text.starts_with("Could not save"), "{text}");
        let notice = &view.notices.items[0];
        assert_eq!(notice.kind, crate::notifications::NoticeKind::Error);
        assert!(!notice.read && notice.text.starts_with("Could not save"));
        assert_eq!(
            view.cell_edit(cx).edits.len(),
            1,
            "the edit is kept so it can be retried"
        );
        assert!(
            view.save.write.is_none(),
            "a failed save drops the cached write session"
        );
    });
    assert_eq!(saved_customer(&path, 1), "Ada", "the denied statement did not run");
}

#[gpui::test]
fn a_save_with_an_unknown_outcome_shows_an_error_instead_of_success(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let id = view.live.as_ref().and_then(|live| live.writable).unwrap();
            let generation = view.save.generation;
            view.save.active_generation = Some(generation);
            view.finish_save(
                (id, view.grid_table().clone()),
                generation,
                "Saved".into(),
                Ok((
                    write,
                    Err(bookie_gpui::live::SaveFailure {
                        message: "acknowledgement lost".into(),
                        outcome_unknown: true,
                    }),
                )),
                cx,
            );
        })
    });
    view.read_with(cx, |view, _| {
        let (text, is_error) = view.save.banner.as_ref().expect("unknown outcome banner");
        assert!(*is_error && text.contains("may or may not have been applied"), "{text}");
        assert!(!text.starts_with("Saved"), "{text}");
        assert_eq!(
            view.notices.items[0].kind,
            crate::notifications::NoticeKind::UnknownOutcome
        );
        assert_eq!(view.notices.unread(), 1);
        assert!(view.save.write.is_none());
    });
}

#[gpui::test]
fn save_in_the_pending_marker_opens_the_review_and_saves_nothing_yet(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let grid_focus = cx.update(|_, cx| view.read(cx).table_focus(cx));
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    queue_edit(&view, cx, "Marker");
    cx.update(|window, cx| window.render_frame(cx));
    let save = cx.debug_bounds("save-pending-edits").expect("the marker offers Save");
    cx.simulate_click(save.center(), Default::default());
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(view.save.pending.is_some(), "no review: {}", view.status);
    });
    assert_eq!(
        saved_customer(&path, 1),
        "Ada",
        "nothing is saved before the user confirms"
    );
    cx.update(|window, cx| window.render_frame(cx));
    cx.simulate_keystrokes("tab");
    press_key(cx, "enter");
    settle_saving(cx);
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, _| {
        assert!(view.save.pending.is_none(), "keyboard confirmation closes the review")
    });
    assert!(
        cx.update(|window, _| grid_focus.is_focused(window)),
        "confirmation returns focus to the grid"
    );
    assert_eq!(
        saved_customer(&path, 1),
        "Marker",
        "Tab and Enter confirm the reviewed save"
    );
}

#[gpui::test]
fn a_plan_prepared_before_the_edits_changed_is_dropped_and_a_stale_review_cannot_be_confirmed(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    queue_edit(&view, cx, "First");
    cx.simulate_keystrokes("ctrl-s");
    cx.update(|_, cx| view.update(cx, |view, cx| view.discard_view_edits(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(
            view.save.pending.is_none(),
            "a plan prepared before a discard is dropped"
        );
        assert!(!view.save.busy);
    });

    queue_edit(&view, cx, "Second");
    cx.simulate_keystrokes("ctrl-s");
    settle_saving(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            assert!(view.save.pending.is_some());
            view.save.generation += 1;
            view.confirm_save(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.status,
            "The table or the edits changed since the review; press Ctrl+S to review again"
        );
    });
    assert_eq!(saved_customer(&path, 1), "Ada", "nothing was saved from a stale review");
}

#[gpui::test]
fn a_grid_switch_is_refused_while_a_save_is_running_so_no_other_tabs_edits_are_touched(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.save.busy = true;
            view.tabs.open_query();
            view.sync_grid_owner(cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Finish or cancel the save before switching grids");
        assert!(
            matches!(view.tabs.current(), bookie_gpui::shell::Tab::Table(_)),
            "the table grid stays in front while its save runs"
        );
    });
}

fn order_count(path: &std::path::Path) -> String {
    use bookie_gpui::live::{LiveSession, Origin};
    use bookie_gpui::model::CellText;
    use bookie_gpui::source::ResultSource;
    let live = LiveSession::open(&Origin::File(path.to_path_buf())).expect("open");
    live.run_query("SELECT COUNT(*) FROM orders", 10).expect("count").row(0)[0].display()
}

#[gpui::test]
fn selected_rows_are_reviewed_then_deleted_and_the_table_reloads_without_them(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
            view.click_row(2, false, cx);
        })
    });
    assert_eq!(order_count(&path), "6");

    cx.simulate_keystrokes("ctrl-delete");
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        let pending = view
            .save
            .pending
            .as_ref()
            .unwrap_or_else(|| panic!("no review: {}", view.status));
        assert_eq!(pending.title, "Delete 1 row from orders?");
        assert_eq!(pending.confirm, "Delete", "the button says what it will do");
        assert_eq!(
            crate::save_ui::confirm_kind(pending.destructive),
            crate::surfaces::ButtonKind::Destructive
        );
        assert_eq!(
            pending.note,
            Some("Rows that depend on these (foreign keys, triggers) may be affected too"),
            "the note must not claim approvals are unavailable now that the prompt exists"
        );
        assert!(pending.plan.preview.contains("DELETE"), "{}", pending.plan.preview);
    });
    assert_eq!(order_count(&path), "6", "nothing is deleted before the user confirms");

    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.save.banner, Some(("Deleted 1 row".to_string(), false)));
        assert_eq!(
            view.grid(cx).source.total(),
            5,
            "the grid reloaded without the deleted row"
        );
        assert!(!view.save.busy);
    });
    assert_eq!(order_count(&path), "5");
}

#[gpui::test]
fn deleting_needs_a_selection_and_no_pending_edits(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| grid.selection = None);
            view.update_grid(cx, |grid| grid.cell_cursor = None);
            view.request_delete(cx);
        })
    });
    view.read_with(cx, |view, _| assert_eq!(view.status, "Select the rows to delete first"));

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
            view.request_delete(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        let pending = view
            .save
            .pending
            .as_ref()
            .expect("the cursor row is offered for deletion");
        assert_eq!(pending.title, "Delete 1 row from orders?");
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.cancel_save(cx)));

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.click_row(0, false, cx);
            view.update_cell_edit(cx, |edit| {
                edit.edits.insert((0, 1), bookie_gpui::model::Cell::Text("x".into()))
            });
            view.request_delete(cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Save or discard the pending edits before deleting rows");
        assert!(view.save.pending.is_none());
    });
    assert_eq!(order_count(&path), "6");
}

#[gpui::test]
fn a_cached_write_session_for_another_connection_is_never_used(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let wrong = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            view.save.write = Some((uuid::Uuid::new_v4(), wrong));
        })
    });
    queue_edit(&view, cx, "Wrong target");
    cx.simulate_keystrokes("ctrl-s");
    settle_saving(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(
            view.status.starts_with("Could not open a connection for saving"),
            "the cached session belongs to another connection: {}",
            view.status
        );
    });
    assert_eq!(
        saved_customer(&path, 1),
        "Ada",
        "the other connection's session did not run it"
    );
}

#[gpui::test]
fn restoring_a_cell_before_save_does_not_open_a_write_review(cx: &mut TestAppContext) {
    use bookie_gpui::model::CellText;
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let original = view.read_with(cx, |view, cx| view.grid(cx).source.row(0)[1].display());
    for text in ["changed by test", original.as_str()] {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.start_edit(0, 1, window, cx);
                view.cell_edit(cx)
                    .editor
                    .clone()
                    .update(cx, |editor, cx| editor.set_content(text, cx));
                view.apply_active_cell_edit(window, cx);
            })
        });
    }
    view.read_with(cx, |view, _| assert_eq!(view.status, "No pending changes"));
    cx.update(|_, cx| view.update(cx, |view, cx| view.request_save(cx)));
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).edits.is_empty());
        assert!(view.save.pending.is_none());
        assert_eq!(view.status, "No changes to save");
    });
    assert_eq!(saved_customer(&path, 1), original);
}

#[gpui::test]
fn an_edited_cell_is_reviewed_then_saved_and_the_table_shows_the_saved_value(cx: &mut TestAppContext) {
    use bookie_gpui::model::CellText;
    let path = orders();
    let staged = format!("draft {}\r\nlast line", "🧪".repeat(160));
    let replacement = format!("first\tsecond\r\n{}\r\nlast 💾", "é".repeat(12_000));
    let table = writable_table(&path);
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = GridView::with_source(table.clone(), Instant::now(), window, cx);
        view.attach_live(table.clone(), cx);
        view
    });
    cx.update(|window, cx| {
        let focus = view.read(cx).table_focus(cx);
        window.focus(&focus, cx);
    });
    let settle = |cx: &mut gpui::VisualTestContext| {
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
    };
    settle(cx);
    let write = write_session(&path, false);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let id = view
                .live
                .as_ref()
                .and_then(|live| live.writable)
                .expect("a writable connection");
            view.save.write = Some((id, write));
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text(staged.clone()))
            });
            view.start_edit(0, 1, window, cx);
            assert!(
                view.cell_edit(cx)
                    .active
                    .as_ref()
                    .is_some_and(|editing| editing.full_value)
            );
            assert_eq!(view.cell_edit(cx).value_editor.read(cx).value().as_ref(), staged);
        })
    });
    cx.run_until_parked();
    cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(replacement.clone())));
    let select_all_and_paste = if cfg!(target_os = "macos") {
        "cmd-a cmd-v"
    } else {
        "ctrl-a ctrl-v"
    };
    cx.simulate_keystrokes(select_all_and_paste);
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cell_edit(cx).value_editor.read(cx).value().as_ref(), replacement);
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.apply_active_cell_edit(window, cx)));

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((1, 1), bookie_gpui::model::Cell::Text("temporary\nvalue".into()))
            });
            view.start_edit(1, 1, window, cx);
            assert!(
                view.cell_edit(cx)
                    .active
                    .as_ref()
                    .is_some_and(|editing| editing.full_value)
            );
            assert_eq!(
                view.cell_edit(cx).value_editor.read(cx).value().as_ref(),
                "temporary\nvalue"
            );
        });
    });
    cx.run_until_parked();
    cx.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-a backspace"
    } else {
        "ctrl-a backspace"
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cell_edit(cx).value_editor.read(cx).value().as_ref(), "");
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.apply_active_cell_edit(window, cx)));

    cx.simulate_keystrokes("ctrl-s");
    settle(cx);
    view.read_with(cx, |view, cx| {
        let pending = view
            .save
            .pending
            .as_ref()
            .unwrap_or_else(|| panic!("no review shown; status: {}", view.status));
        assert!(pending.plan.preview.contains("UPDATE"), "{}", pending.plan.preview);
        assert!(
            pending
                .plan
                .statements
                .iter()
                .flat_map(|(_, params)| params)
                .any(|value| value == &bookie_gpui::model::Cell::Text(replacement.clone()))
        );
        assert_eq!(
            view.cell_edit(cx).edits.len(),
            2,
            "nothing is saved before the user confirms"
        );
    });

    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    settle(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.save.banner, Some(("Saved 2 changes".to_string(), false)));
        assert!(
            view.grid(cx)
                .source
                .origin()
                .contains("server write access: INSERT unknown, UPDATE unknown, DELETE unknown"),
            "{}",
            view.grid(cx).source.origin()
        );
        assert!(view.can_save_edits(cx));
        assert!(view.cell_edit(cx).edits.is_empty());
        assert!(view.save.pending.is_none());
        assert_eq!(
            view.grid(cx).source.row(0)[1].display(),
            replacement,
            "the grid shows the saved value"
        );
        assert_eq!(
            view.grid(cx).source.row(1)[1].display(),
            "",
            "the empty clipboard value is saved"
        );
    });
    assert_eq!(saved_customer(&path, 1), replacement);
    assert_eq!(saved_customer(&path, 2), "");
}

#[gpui::test]
fn cancelling_the_review_keeps_the_edit_and_a_read_only_table_cannot_start_a_save(cx: &mut TestAppContext) {
    let path = orders();
    let table = writable_table(&path);
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = GridView::with_source(table.clone(), Instant::now(), window, cx);
        view.attach_live(table.clone(), cx);
        view
    });
    cx.update(|window, cx| {
        let focus = view.read(cx).table_focus(cx);
        window.focus(&focus, cx);
    });
    let settle = |cx: &mut gpui::VisualTestContext| {
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
    };
    settle(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text("Changed".into()))
            });
        })
    });
    cx.simulate_keystrokes("ctrl-s");
    settle(cx);
    view.read_with(cx, |view, _| assert!(view.save.pending.is_some(), "{}", view.status));
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_edit(0, 2, window, cx)));
    view.read_with(cx, |view, cx| {
        assert!(
            view.cell_edit(cx).active.is_none(),
            "no new edit while the review is open"
        );
        assert_eq!(view.status, "Save or cancel the review before editing more cells");
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.cancel_save(cx)));
    view.read_with(cx, |view, cx| {
        assert!(view.save.pending.is_none());
        assert_eq!(view.cell_edit(cx).edits.len(), 1, "cancelling keeps the pending edit");
    });
    cx.simulate_keystrokes("ctrl-s");
    settle(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.discard_view_edits(cx)));
    view.read_with(cx, |view, cx| {
        assert!(
            view.save.pending.is_none(),
            "discarding the edits closes a stale review"
        );
        assert!(view.cell_edit(cx).edits.is_empty());
    });

    let (read_only, cx, _orders) = open_live(cx);
    cx.update(|_, cx| {
        read_only.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| {
                edit.edits.insert((0, 1), bookie_gpui::model::Cell::Text("x".into()))
            });
            view.request_save(cx);
        })
    });
    read_only.read_with(cx, |view, _| {
        assert_eq!(
            view.status,
            "Saving needs a table from a saved connection that is not read-only"
        );
        assert!(view.save.pending.is_none());
    });
}

fn open_review(cx: &mut TestAppContext) -> (gpui::Entity<GridView>, &mut gpui::VisualTestContext, Orders) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.selection = Some(crate::Selection { anchor: 0, focus: 0 })
            });
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text("Changed".into()))
            });
            cx.notify();
        })
    });
    cx.simulate_keystrokes("ctrl-s");
    settle_saving(cx);
    view.read_with(cx, |view, _| assert!(view.save.pending.is_some(), "{}", view.status));
    cx.update(|window, cx| window.render_frame(cx));
    (view, cx, path)
}

#[gpui::test]
fn escape_cancels_the_review_and_keeps_the_pending_edit(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_review(cx);
    assert!(cx.debug_bounds("bar-dialog").is_some());
    cx.simulate_keystrokes("escape");
    settle_saving(cx);
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, cx| {
        assert!(view.save.pending.is_none());
        assert_eq!(view.cell_edit(cx).edits.len(), 1, "cancelling keeps the pending edit");
    });
    assert!(cx.debug_bounds("bar-dialog").is_none());
}

#[gpui::test]
fn an_edit_review_confirms_with_the_primary_button_and_enter_never_deletes(cx: &mut TestAppContext) {
    let (view, cx, path) = open_review(cx);
    view.read_with(cx, |view, _| {
        let pending = view.save.pending.as_ref().expect("a review");
        assert_eq!(
            crate::save_ui::confirm_kind(pending.destructive),
            crate::surfaces::ButtonKind::Primary
        );
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.cancel_save(cx);
            view.discard_view_edits(cx);
            view.click_row(2, false, cx);
            view.request_delete(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, _| assert!(view.save.pending.is_some(), "{}", view.status));
    cx.simulate_keystrokes("enter");
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(view.save.pending.is_some(), "enter does not confirm a delete")
    });
    assert_eq!(order_count(&path), "6");
}

#[gpui::test]
fn keys_do_not_reach_the_grid_behind_the_review(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_review(cx);
    let selection = view.read_with(cx, |view, cx| view.grid(cx).selection);
    cx.simulate_keystrokes("shift-down delete");
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).selection, selection);
        assert_eq!(view.cell_edit(cx).edits.len(), 1);
        assert!(view.save.pending.is_some(), "the review stays open");
    });
}

#[gpui::test]
fn the_window_blocks_a_running_save_and_confirms_before_discarding_edits(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    view.read_with(cx, |view, _| assert_eq!(view.close_blocker(), None));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text("Changed".into()))
            });
        })
    });
    view.read_with(cx, |view, cx| {
        assert_eq!(view.close_blocker(), None);
        assert!(view.needs_close_confirmation(cx));
    });
    cx.update(|_, cx| view.update(cx, |view, _| view.save.busy = true));
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.close_blocker(),
            Some("A save is running; wait for it to finish before closing the window")
        );
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.save.busy = false;
            view.discard_view_edits(cx);
        })
    });
    view.read_with(cx, |view, _| assert_eq!(view.close_blocker(), None));
}

#[gpui::test]
fn closing_the_table_keeps_its_pane_edits_accessible_from_the_query(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    queue_edit(&view, cx, "Changed");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let table = crate::Tab::Table(view.grid_table().clone());
            let index = view.tabs.items.iter().position(|tab| tab == &table).expect("table tab");

            view.close_tab(index, cx);
            assert_eq!(view.tabs.items.get(index), Some(&table));
            assert!(view.table_tab_has_view_edits(&table, cx));
            assert!(!view.table_tab_has_view_edits(&crate::Tab::Query, cx));
            assert!(!view.table_tab_has_view_edits(&crate::Tab::Table(bookie_gpui::shell::table_info("other")), cx));
            assert_eq!(view.cell_edit(cx).edits.len(), 1);

            view.tabs.open_query();
            view.sync_grid_owner(cx);
            assert!(view.grid_is_query);
            assert!(view.cell_edit(cx).edits.is_empty());
            assert_eq!(view.shown_table_pane(cx).read(cx).cell_edit.edits.len(), 1);
            assert!(view.table_tab_has_view_edits(&table, cx));
            view.close_tab(index, cx);
            assert_eq!(view.tabs.items.get(index), Some(&table));
            assert_eq!(view.tabs.current(), &crate::Tab::Query);

            view.discard_view_edits(cx);
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text("Query only".into()))
            });
            assert!(!view.table_tab_has_view_edits(&table, cx));
            view.close_tab(index, cx);
            assert!(!view.tabs.items.contains(&table));
            assert_eq!(view.cell_edit(cx).edits.len(), 1);
        })
    });
}

#[gpui::test]
fn deleting_is_refused_in_compare_mode_where_rows_are_not_dataset_rows(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.compare = Some(std::sync::Arc::new(bookie_gpui::model::Diff {
                    summary: bookie_gpui::model::DiffSummary::default(),
                    rows: Vec::new(),
                    capped: false,
                }))
            });
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
            view.request_delete(cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Leave compare mode before deleting rows");
        assert!(view.save.pending.is_none());
    });
    assert_eq!(order_count(&path), "6");
}

#[gpui::test]
fn under_a_filter_the_row_you_see_selected_is_the_row_that_is_deleted(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
            view.set_mode(
                crate::Mode::Filtered {
                    kept: std::sync::Arc::new(vec![1, 3, 4]),
                },
                cx,
            );
            view.click_row(1, false, cx);
        })
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.request_delete(cx)));
    settle_saving(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    settle_saving(cx);
    assert_eq!(
        remaining_ids(&path),
        "1,2,3,5,6",
        "the second visible row is source row 3 (id 4), and only that row is deleted"
    );
}

#[gpui::test]
fn a_delete_the_guard_denies_leaves_every_row_in_place(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, true);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
            view.click_row(0, false, cx);
        })
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.request_delete(cx)));
    settle_saving(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(
            view.status.starts_with("Could not save") && view.status.contains("read-only"),
            "{}",
            view.status
        );
    });
    assert_eq!(remaining_ids(&path), "1,2,3,4,5,6");
}

fn remaining_ids(path: &std::path::Path) -> String {
    use bookie_gpui::live::{LiveSession, Origin};
    use bookie_gpui::model::CellText;
    use bookie_gpui::source::ResultSource;
    let live = LiveSession::open(&Origin::File(path.to_path_buf())).expect("open");
    live.run_query("SELECT group_concat(id) FROM (SELECT id FROM orders ORDER BY id)", 10)
        .expect("ids")
        .row(0)[0]
        .display()
}

fn fill_insert_field(view: &gpui::Entity<GridView>, cx: &mut gpui::VisualTestContext, name: &str, text: &str) {
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let field = view
                .insert
                .fields
                .iter()
                .find(|field| field.name == name)
                .unwrap_or_else(|| panic!("no field named {name}"));
            field.input.update(cx, |input, cx| input.set_content(text, cx));
        })
    });
}

#[gpui::test]
fn a_new_row_is_filled_in_reviewed_then_inserted_and_the_table_shows_it(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    cx.simulate_keystrokes("ctrl-n");
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        let names: Vec<&str> = view.insert.fields.iter().map(|field| field.name.as_str()).collect();
        assert_eq!(
            names,
            ["customer", "total", "paid", "note"],
            "the key the database assigns is not asked for"
        );
        assert!(view.insert.open);
    });

    fill_insert_field(&view, cx, "customer", "Zed");
    fill_insert_field(&view, cx, "total", "4.5");
    fill_insert_field(&view, cx, "paid", "1");
    cx.update(|_, cx| view.update(cx, |view, cx| view.review_insert(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        let pending = view
            .save
            .pending
            .as_ref()
            .unwrap_or_else(|| panic!("no review: {}", view.status));
        assert_eq!(pending.title, "Insert 1 row into orders?");
        assert_eq!(pending.confirm, "Insert");
        assert!(pending.plan.preview.contains("INSERT"), "{}", pending.plan.preview);
        assert!(pending.plan.preview.contains("'Zed'"), "{}", pending.plan.preview);
    });
    assert_eq!(order_count(&path), "6", "nothing is inserted before the user confirms");

    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.save.banner, Some(("Inserted 1 row".to_string(), false)));
        assert!(!view.insert.open, "the form closes once the row is saved");
        assert_eq!(view.grid(cx).source.total(), 7, "the grid reloaded with the new row");
    });
    assert_eq!(order_count(&path), "7");
    assert_eq!(saved_customer(&path, 7), "Zed");
}

#[gpui::test]
fn replacing_text_stages_pending_edits_and_changes_the_database_only_when_saved(cx: &mut TestAppContext) {
    let path = orders();
    let before = saved_customer(&path, 1);
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            assert!(view.replace_enabled(cx));
            view.open_replace_bar(cx);
            assert!(view.replace.open);
            view.replace
                .find
                .clone()
                .expect("find field")
                .update(cx, |input, cx| input.set_content(&before, cx));
            view.replace
                .with
                .clone()
                .expect("replace field")
                .update(cx, |input, cx| input.set_content("Replaced", cx));
            view.apply_replace(cx);
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(!view.replace.open, "{}", view.status);
        assert!(view.status.starts_with("Replaced "), "{}", view.status);
        assert!(
            !view.cell_edit(cx).edits.is_empty(),
            "the replacement is a pending edit"
        );
        assert!(
            view.cell_edit(cx)
                .edits
                .values()
                .all(|cell| bookie_gpui::model::CellText::display(cell).contains("Replaced"))
        );
    });
    assert_eq!(
        saved_customer(&path, 1),
        before,
        "nothing is written before the review is confirmed"
    );
}

#[gpui::test]
fn closing_replace_cancels_pending_changes(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.open_replace_bar(cx);
            view.replace
                .find
                .clone()
                .unwrap()
                .update(cx, |input, cx| input.set_content("a", cx));
            view.replace
                .with
                .clone()
                .unwrap()
                .update(cx, |input, cx| input.set_content("changed", cx));
            view.apply_replace(cx);
            view.close_replace_bar();
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(!view.replace.open);
        assert!(
            view.cell_edit(cx).edits.is_empty(),
            "closing must not stage a late replacement"
        );
    });
}

#[gpui::test]
fn replacement_does_not_overwrite_a_newer_edit(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.open_replace_bar(cx);
            view.replace
                .find
                .clone()
                .unwrap()
                .update(cx, |input, cx| input.set_content("a", cx));
            view.replace
                .with
                .clone()
                .unwrap()
                .update(cx, |input, cx| input.set_content("changed", cx));
            view.apply_replace(cx);
            view.update_cell_edit(cx, |edit| {
                edit.edits.insert((0, 1), bookie_core::Value::Text("newer".into()))
            });
            view.edits_changed();
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cell_edit(cx).edits.len(), 1);
        assert_eq!(
            view.status,
            "Replacement cancelled because the result or inputs changed"
        );
        assert_eq!(
            view.cell_edit(cx).edits.get(&(0, 1)),
            Some(&bookie_core::Value::Text("newer".into()))
        );
    });
}

#[gpui::test]
fn a_replacement_over_the_size_budget_leaves_pending_edits_unchanged(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let oversized = bookie_core::Value::Text("a".repeat(17 * 1024 * 1024));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| edit.edits.insert((0, 1), oversized.clone()));
            view.edits_changed();
            view.open_replace_bar(cx);
            view.replace
                .find
                .clone()
                .unwrap()
                .update(cx, |input, cx| input.set_content("a", cx));
            view.replace
                .with
                .clone()
                .unwrap()
                .update(cx, |input, cx| input.set_content("changed", cx));
            view.apply_replace(cx);
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(
            view.status.starts_with("No cells were changed"),
            "status: {}",
            view.status
        );
        assert!(
            view.notices
                .items
                .iter()
                .any(|notice| notice.kind == crate::notifications::NoticeKind::Error
                    && notice.text.starts_with("No cells were changed")),
            "a refused replacement is kept in the notification centre"
        );
        assert_eq!(view.cell_edit(cx).edits.len(), 1);
        assert_eq!(view.cell_edit(cx).edits.get(&(0, 1)), Some(&oversized));
        assert!(
            view.replace.open,
            "the bar stays open so the user can narrow the search"
        );
    });
}

#[gpui::test]
fn replacing_in_active_column_requires_an_active_cell(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.open_replace_bar(cx);
            view.update_grid(cx, |grid| grid.cell_cursor = None);
            view.replace.active_column_only = true;
            view.replace
                .find
                .clone()
                .unwrap()
                .update(cx, |input, cx| input.set_content("a", cx));
            view.replace
                .with
                .clone()
                .unwrap()
                .update(cx, |input, cx| input.set_content("changed", cx));
            view.apply_replace(cx);
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(
            view.cell_edit(cx).edits.is_empty(),
            "no selected column must not replace across all columns"
        );
        assert_eq!(view.status, "Select a cell to replace in its column");
    });
}

#[gpui::test]
fn replacing_with_no_search_text_changes_nothing_and_says_so(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.open_replace_bar(cx);
            view.apply_replace(cx);
        })
    });
    view.read_with(cx, |view, cx| {
        assert!(view.replace.open, "the bar stays open so the text can be typed");
        assert_eq!(view.status, "Type the text to find");
        assert!(view.cell_edit(cx).edits.is_empty());
    });
}

#[gpui::test]
fn duplicating_a_row_opens_the_new_row_form_filled_with_that_rows_values(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 1, column: 0 })
            });
            assert!(view.duplicate_active_row_enabled(cx));
            view.duplicate_active_row(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.insert.open, "{}", view.status);
        let source_row = view.source_row(view.base(cx) + 1, cx);
        let expected = view.grid(cx).source.row(source_row);
        let names = view.column_names(cx);
        for field in &view.insert.fields {
            let position = names.iter().position(|name| *name == field.name).expect("column");
            let want = match &expected[position] {
                bookie_core::Value::Null => String::new(),
                other => bookie_gpui::model::CellText::display(other),
            };
            assert_eq!(field.input.read(cx).content().to_string(), want, "{}", field.name);
        }
        assert!(view.insert.prefill.is_none(), "the prefill is used up");
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.cancel_insert_form(cx)));
    assert_eq!(order_count(&path), "6", "duplicating inserts nothing until confirmed");
}

#[gpui::test]
fn a_value_that_does_not_fit_stops_the_review_keeps_the_form_and_cells_stay_locked(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_insert_form(cx)));
    settle_saving(cx);
    assert!(
        cx.debug_bounds("bar-dialog").is_some(),
        "the new row form opens as a dialog over the grid"
    );
    fill_insert_field(&view, cx, "total", "not a number");
    cx.update(|_, cx| view.update(cx, |view, cx| view.review_insert(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(view.status.starts_with("Cannot save: total"), "{}", view.status);
        assert!(view.save.pending.is_none());
        assert!(view.insert.open, "the form stays so the value can be fixed");
    });

    cx.update(|window, cx| view.update(cx, |view, cx| view.start_edit(0, 1, window, cx)));
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).active.is_none());
        assert_eq!(view.status, "Finish or cancel the open form before editing cells");
    });

    cx.update(|_, cx| view.update(cx, |view, cx| view.cancel_insert_form(cx)));
    view.read_with(cx, |view, _| {
        assert!(!view.insert.open && view.insert.fields.is_empty())
    });
    assert_eq!(order_count(&path), "6");
}

#[gpui::test]
fn a_column_read_that_finishes_after_the_table_changed_does_not_open_a_form_for_the_old_table(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_insert_form(cx)));
    cx.update(|_, cx| view.update(cx, |view, _| view.edits_changed()));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(!view.insert.open, "a form for a table the user has left is never shown");
        assert!(!view.insert.loading);
    });
}

#[gpui::test]
fn a_denied_insert_keeps_the_form_and_what_was_typed_and_leaves_the_table_alone(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, true);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_insert_form(cx)));
    settle_saving(cx);
    fill_insert_field(&view, cx, "customer", "Denied");
    cx.update(|_, cx| view.update(cx, |view, cx| view.review_insert(cx)));
    settle_saving(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert!(
            view.status.starts_with("Could not save") && view.status.contains("read-only"),
            "{}",
            view.status
        );
        assert!(view.insert.open, "the form stays so the user can try again");
        let typed = view
            .insert
            .fields
            .iter()
            .find(|field| field.name == "customer")
            .expect("field");
        assert_eq!(typed.input.read(cx).content(), "Denied", "what was typed is kept");
    });
    assert_eq!(order_count(&path), "6");
}

#[gpui::test]
fn saving_and_deleting_are_refused_while_the_new_row_form_is_open(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_insert_form(cx)));
    settle_saving(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.click_row(0, false, cx);
            view.request_delete(cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Finish or cancel the open form first");
        assert!(view.save.pending.is_none());
    });
}

fn csv_file(name: &str, text: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("bookie-gpui-{name}-{}.csv", uuid::Uuid::new_v4()));
    std::fs::write(&path, text).unwrap();
    path
}

fn set_import_path(view: &gpui::Entity<GridView>, cx: &mut gpui::VisualTestContext, path: &std::path::Path) {
    let text = path.display().to_string();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let input = view
                .import
                .input
                .clone()
                .expect("the path field exists once the bar opened");
            input.update(cx, |input, cx| input.set_content(&text, cx));
        })
    });
}

#[gpui::test]
fn an_excel_file_is_reviewed_like_a_csv_file(cx: &mut TestAppContext) {
    let path = orders();
    let workbook = tempfile::Builder::new()
        .suffix(".xlsx")
        .tempfile()
        .expect("create a private workbook fixture");
    std::fs::write(
        workbook.path(),
        include_bytes!("../../tests/fixtures/import_two_rows.xlsx"),
    )
    .expect("write the workbook fixture");
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_import_bar(cx)));
    set_import_path(&view, cx, workbook.path());
    cx.update(|_, cx| view.update(cx, |view, cx| view.review_import(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        let pending = view
            .save
            .pending
            .as_ref()
            .unwrap_or_else(|| panic!("no review: {}", view.status));
        assert_eq!(pending.title, "Import 2 rows into orders?");
        assert!(
            pending.plan.preview.contains("customer, total"),
            "{}",
            pending.plan.preview
        );
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("bar-dialog").is_some(),
        "the review opens as a dialog over the grid"
    );
    assert_eq!(order_count(&path), "6", "nothing is imported before the user confirms");
}

#[gpui::test]
fn a_csv_file_is_reviewed_then_imported_in_one_transaction_and_the_table_shows_the_rows(cx: &mut TestAppContext) {
    use bookie_core::Value;
    use bookie_gpui::live::{LiveSession, Origin};
    use bookie_gpui::source::ResultSource;

    let path = orders();
    let file = csv_file("rows", "total,ignored,customer\n1.5,x,CsvOne\n2.5,y,CsvTwo\n");
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_import_bar(cx)));
    view.read_with(cx, |view, _| assert!(view.import.open));
    set_import_path(&view, cx, &file);
    cx.update(|_, cx| view.update(cx, |view, cx| view.review_import(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        let pending = view
            .save
            .pending
            .as_ref()
            .unwrap_or_else(|| panic!("no review: {}", view.status));
        assert_eq!(pending.title, "Import 2 rows into orders?");
        assert_eq!(pending.confirm, "Import");
        assert!(
            pending.plan.preview.contains("customer, total"),
            "{}",
            pending.plan.preview
        );
        assert!(
            pending.plan.preview.contains("ignored"),
            "the unmatched field is reported: {}",
            pending.plan.preview
        );
    });
    let table = view.read_with(cx, |view, _| view.grid_table().clone());
    view.update(cx, |view, _| {
        view.table_sizes = bookie_app_services::table_sizes::SizeIndex::new(vec![bookie_core::TableSize {
            comment: None,
            estimated_rows: Some(6),
            schema: table.schema.clone(),
            name: table.name.clone(),
            bytes: 0,
        }]);
    });
    assert_eq!(order_count(&path), "6", "nothing is imported before the user confirms");

    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.save.banner, Some(("Imported 2 rows".to_string(), false)));
        assert!(!view.import.open, "the bar closes once the rows are saved");
        assert_eq!(view.grid(cx).source.total(), 8);
        assert!(
            view.table_sizes.stats(table.schema.as_deref(), &table.name).is_none(),
            "a successful import does not leave the old row estimate visible"
        );
    });
    assert_eq!(order_count(&path), "8");
    let stored = LiveSession::open(&Origin::File(path.to_path_buf()))
        .unwrap()
        .run_query(
            "SELECT customer, total FROM orders WHERE customer IN ('CsvOne', 'CsvTwo') ORDER BY customer",
            10,
        )
        .unwrap();
    assert_eq!(stored.total(), 2);
    assert_eq!(stored.row(0), vec![Value::Text("CsvOne".into()), Value::Float(1.5)]);
    assert_eq!(stored.row(1), vec![Value::Text("CsvTwo".into()), Value::Float(2.5)]);
    std::fs::remove_file(&file).ok();
}

#[gpui::test]
fn keyboard_actions_target_the_import_review_before_the_path_form(cx: &mut TestAppContext) {
    let path = orders();
    let file = csv_file(
        "keyboard-import",
        "customer,total,ignored\nEnterOne,1.5,x\nEnterTwo,2.5,y\n",
    );
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });

    cx.update(|_, cx| view.update(cx, |view, cx| view.open_import_bar(cx)));
    set_import_path(&view, cx, &file);
    cx.update(|_, cx| view.update(cx, |view, cx| view.review_import(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.top_surface(cx), Some(Surface::SaveReview));
        assert!(view.save.pending.is_some());
    });

    cx.simulate_keystrokes("escape");
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.save.pending.is_none(), "Escape cancels the visible review");
        assert!(view.import.open, "the path form remains available for correction");
        assert_eq!(view.top_surface(cx), Some(Surface::Import));
        assert_eq!(view.status, "Canceled the import; no rows were imported");
    });
    assert_eq!(order_count(&path), "6", "canceling the review imports no rows");

    set_import_path(&view, cx, &file);
    cx.update(|_, cx| view.update(cx, |view, cx| view.review_import(cx)));
    settle_saving(cx);
    cx.update(|window, cx| window.render_frame(cx));
    cx.simulate_keystrokes("enter");
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert!(
            view.save.pending.is_none(),
            "Enter confirms the visible review: {}",
            view.status
        );
        assert!(!view.import.open, "the path form closes after import");
        assert_eq!(view.grid(cx).source.total(), 8);
    });
    assert_eq!(order_count(&path), "8");
    std::fs::remove_file(&file).ok();
}

#[gpui::test]
fn a_missing_or_unmatched_file_stops_the_review_keeps_the_bar_and_locks_editing(cx: &mut TestAppContext) {
    let path = orders();
    let unmatched = csv_file("unmatched", "alpha,beta\n1,2\n");
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_import_bar(cx)));
    set_import_path(&view, cx, std::path::Path::new("/no/such/file.csv"));
    cx.update(|_, cx| view.update(cx, |view, cx| view.review_import(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(view.status.starts_with("Cannot save:"), "{}", view.status);
        assert!(view.save.pending.is_none());
        assert!(view.import.open, "the bar stays so the path can be fixed");
    });

    set_import_path(&view, cx, &unmatched);
    cx.update(|_, cx| view.update(cx, |view, cx| view.review_import(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(
            view.status.contains("no column of this table matches"),
            "{}",
            view.status
        );
    });

    cx.update(|window, cx| view.update(cx, |view, cx| view.start_edit(0, 1, window, cx)));
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).active.is_none());
        assert_eq!(view.status, "Finish or cancel the open form before editing cells");
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.cancel_import_bar(cx)));
    view.read_with(cx, |view, _| assert!(!view.import.open));
    assert_eq!(order_count(&path), "6");
    std::fs::remove_file(&unmatched).ok();
}

fn set_structure_text(view: &gpui::Entity<GridView>, cx: &mut gpui::VisualTestContext, text: &str) {
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let input = view.structure.input.clone().expect("the structure bar has an input");
            input.update(cx, |input, cx| input.set_content(text, cx));
        })
    });
}

fn scalar_text(view: &gpui::Entity<GridView>, cx: &mut gpui::VisualTestContext, sql: &str) -> String {
    use bookie_gpui::model::CellText;
    use bookie_gpui::source::ResultSource;
    view.read_with(cx, |view, _| {
        let live = view.live.as_ref().expect("a live session");
        live.run_query(sql, 10).expect("query").row(0)[0].display()
    })
}

fn table_columns_of(view: &gpui::Entity<GridView>, cx: &mut gpui::VisualTestContext) -> String {
    scalar_text(
        view,
        cx,
        "SELECT COALESCE(group_concat(name), '') FROM pragma_table_info('orders')",
    )
}

#[gpui::test]
fn a_column_is_added_renamed_and_dropped_only_after_each_change_is_reviewed(cx: &mut TestAppContext) {
    use bookie_app_services::structure_change_plan::StructureChangeKind::{AddColumn, DropColumn, RenameColumn};
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    let before = table_columns_of(&view, cx);
    let mut prior = before.clone();
    for (kind, text, expected) in [
        (AddColumn, "flag INTEGER", "flag"),
        (RenameColumn, "flag marker", "marker"),
        (DropColumn, "marker", ""),
    ] {
        cx.update(|_, cx| view.update(cx, |view, cx| view.open_structure_bar(kind, cx)));
        view.read_with(cx, |view, _| assert!(view.structure.open));
        set_structure_text(&view, cx, text);
        cx.update(|_, cx| view.update(cx, |view, cx| view.review_structure(cx)));
        settle_saving(cx);
        view.read_with(cx, |view, _| {
            let pending = view
                .save
                .pending
                .as_ref()
                .unwrap_or_else(|| panic!("no review: {}", view.status));
            assert!(
                pending.title.contains(text.split_whitespace().next().unwrap()),
                "{}",
                pending.title
            );
            assert_ne!(pending.confirm, "Apply", "the button says what it does");
            assert!(pending.plan.preview.contains("ALTER TABLE"), "{}", pending.plan.preview);
        });
        assert_eq!(
            table_columns_of(&view, cx),
            prior,
            "nothing changes before the user confirms"
        );
        cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
        settle_saving(cx);
        view.read_with(cx, |view, _| {
            assert!(!view.structure.open, "the bar closes once applied");
            assert!(
                view.save.banner.as_ref().is_some_and(|(_, error)| !error),
                "{:?}",
                view.save.banner
            );
        });
        let columns = table_columns_of(&view, cx);
        prior = columns.clone();
        if expected.is_empty() {
            assert_eq!(columns, before);
        } else {
            assert!(columns.contains(expected), "{columns}");
        }
    }
}

#[gpui::test]
fn a_bad_structure_request_is_refused_before_any_review_and_keeps_the_bar(cx: &mut TestAppContext) {
    use bookie_app_services::structure_change_plan::StructureChangeKind::DropColumn;
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_structure_bar(DropColumn, cx)));
    set_structure_text(&view, cx, "no_such_column");
    cx.update(|_, cx| view.update(cx, |view, cx| view.review_structure(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(view.save.pending.is_none());
        assert!(view.structure.open);
        assert!(view.status.contains("no column named"), "{}", view.status);
        assert!(view.form_open(), "editing stays locked while the bar is open");
    });
}

#[gpui::test]
fn a_save_that_finishes_after_the_reload_was_cancelled_still_frees_every_write_feature(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            let generation = view.save.generation;
            view.save.busy = true;
            view.save.active_generation = Some(generation);
            view.finish_save(
                (id, view.grid_table().clone()),
                generation,
                "Saved".into(),
                Ok((
                    write,
                    Ok(bookie_core::TransactionExecResult {
                        rows_affected: vec![1],
                        messages: bookie_core::ServerMessages::default(),
                    }),
                )),
                cx,
            );
            view.invalidate_background();
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(
            !view.save.busy,
            "the write is done, so the save is no longer running: {}",
            view.status
        );
    });
}

#[gpui::test]
fn a_successful_save_shows_its_server_messages_in_the_message_log(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    let mut messages = bookie_core::ServerMessages::default();
    messages.push(bookie_core::ServerMessage::new(
        bookie_core::MessageSeverity::Notice,
        Some("00000".into()),
        "saved row 7",
    ));

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            let generation = view.save.generation;
            view.save.busy = true;
            view.save.active_generation = Some(generation);
            view.finish_save(
                (id, view.grid_table().clone()),
                generation,
                "Saved".into(),
                Ok((
                    write,
                    Ok(bookie_core::TransactionExecResult {
                        rows_affected: vec![1],
                        messages,
                    }),
                )),
                cx,
            );
        })
    });
    settle_saving(cx);

    view.read_with(cx, |view, _| {
        assert!(
            view.panel
                .messages
                .entries()
                .iter()
                .any(|message| message.text.contains("saved row 7")),
            "the successful save's server notice should be visible"
        );
    });
}

#[gpui::test]
fn a_stale_save_completion_does_not_attach_messages_to_newer_editor_state(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    let mut messages = bookie_core::ServerMessages::default();
    messages.push(bookie_core::ServerMessage::new(
        bookie_core::MessageSeverity::Notice,
        None,
        "stale save notice 404",
    ));

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.busy = true;
            let generation = view.save.generation;
            view.save.active_generation = Some(generation);
            view.edits_changed();
            view.finish_save(
                (id, view.grid_table().clone()),
                generation,
                "Saved".into(),
                Ok((
                    write,
                    Ok(bookie_core::TransactionExecResult {
                        rows_affected: vec![1],
                        messages,
                    }),
                )),
                cx,
            );
        })
    });

    view.read_with(cx, |view, _| {
        assert!(!view.save.busy, "the obsolete save no longer owns the busy state");
        assert!(
            view.panel
                .messages
                .entries()
                .iter()
                .all(|message| !message.text.contains("stale save notice 404")),
            "a stale save notice must not appear in the newer editor state"
        );
    });
}

#[gpui::test]
fn opening_a_table_or_running_a_query_is_refused_while_a_save_is_writing(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.save.busy = true;
            assert!(view.reject_view_edits(cx));
            view.run_sql("SELECT 1".into(), cx);
            assert!(view.status.contains("A save is running"), "{}", view.status);
        })
    });
}

fn orders_indexes_of(view: &gpui::Entity<GridView>, cx: &mut gpui::VisualTestContext) -> String {
    scalar_text(
        view,
        cx,
        "SELECT COALESCE(group_concat(name), '') FROM pragma_index_list('orders') WHERE origin = 'c'",
    )
}

#[gpui::test]
fn a_unique_index_is_reviewed_created_then_dropped_by_its_live_name_only_on_confirm(cx: &mut TestAppContext) {
    use bookie_app_services::structure_change_plan::StructureChangeKind::{AddIndex, DropIndex};
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_structure_bar(AddIndex, cx)));
    set_structure_text(&view, cx, "unique by_customer id, customer");
    cx.update(|_, cx| view.update(cx, |view, cx| view.review_structure(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        let pending = view
            .save
            .pending
            .as_ref()
            .unwrap_or_else(|| panic!("no review: {}", view.status));
        assert_eq!(pending.title, "Create unique index by_customer on orders?");
        assert!(
            pending.plan.preview.contains("CREATE UNIQUE INDEX"),
            "{}",
            pending.plan.preview
        );
    });
    assert_eq!(
        orders_indexes_of(&view, cx),
        "",
        "nothing is created before the user confirms"
    );
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    settle_saving(cx);
    assert_eq!(orders_indexes_of(&view, cx), "by_customer");

    cx.update(|_, cx| view.update(cx, |view, cx| view.open_structure_bar(DropIndex, cx)));
    set_structure_text(&view, cx, "no_such_index");
    cx.update(|_, cx| view.update(cx, |view, cx| view.review_structure(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(view.save.pending.is_none());
        assert!(view.status.contains("no index named"), "{}", view.status);
    });
    set_structure_text(&view, cx, "BY_CUSTOMER");
    cx.update(|_, cx| view.update(cx, |view, cx| view.review_structure(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        let pending = view
            .save
            .pending
            .as_ref()
            .unwrap_or_else(|| panic!("no review: {}", view.status));
        assert_eq!(pending.title, "Drop index BY_CUSTOMER on orders?");
        assert!(pending.plan.preview.contains("by_customer"), "{}", pending.plan.preview);
    });
    assert_eq!(
        orders_indexes_of(&view, cx),
        "by_customer",
        "nothing is dropped before the user confirms"
    );
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    settle_saving(cx);
    assert_eq!(orders_indexes_of(&view, cx), "");
}

#[gpui::test]
fn the_structure_panel_lists_columns_indexes_and_keys_of_the_open_table_and_closes_on_request(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| view.update(cx, |view, cx| view.show_structure(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        let text = view
            .structure
            .info
            .as_deref()
            .unwrap_or_else(|| panic!("no panel: {}", view.status));
        assert!(text.starts_with("Columns ("), "{text}");
        assert!(text.contains("customer"), "{text}");
        assert!(text.contains("Indexes (") && text.contains("Foreign keys ("), "{text}");
        assert!(!view.structure_info_enabled(cx), "one panel at a time");
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.open_structure_bar(
                bookie_app_services::structure_change_plan::StructureChangeKind::AddColumn,
                cx,
            )
        })
    });
    view.read_with(cx, |view, _| {
        assert!(view.structure.info.is_none(), "a change bar replaces the panel")
    });
}

#[gpui::test]
fn only_a_table_rename_asks_for_a_reconnect_after_it_is_applied(cx: &mut TestAppContext) {
    use bookie_app_services::structure_change_plan::StructureChangeKind::{AddColumn, RenameTable};
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    for (kind, text, expected) in [(RenameTable, "invoices", true), (AddColumn, "flag INTEGER", false)] {
        cx.update(|_, cx| view.update(cx, |view, cx| view.open_structure_bar(kind, cx)));
        set_structure_text(&view, cx, text);
        cx.update(|_, cx| view.update(cx, |view, cx| view.review_structure(cx)));
        settle_saving(cx);
        view.read_with(cx, |view, _| {
            let pending = view
                .save
                .pending
                .as_ref()
                .unwrap_or_else(|| panic!("no review: {}", view.status));
            assert_eq!(pending.reconnect.is_some(), expected, "{}", pending.title);
            assert!(!expected || pending.reconnect.as_ref().is_some_and(|table| table.name == "invoices"));
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.cancel_save(cx)));
        cx.update(|_, cx| view.update(cx, |view, cx| view.cancel_structure_bar(cx)));
    }
}

#[gpui::test]
fn resolving_an_outcome_is_offered_for_a_writable_connection_and_not_while_the_panel_is_open(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    view.read_with(cx, |view, _| {
        assert!(view.resolve_enabled());
        assert!(view.resolve_panel_is_closed());
    });
    cx.update(|_, cx| view.update(cx, |view, _| view.resolve.open = true));
    view.read_with(cx, |view, _| assert!(!view.resolve_enabled()));
}

#[gpui::test]
fn resolving_an_outcome_is_available_without_an_open_connection(cx: &mut TestAppContext) {
    let (view, cx) = add_rooted_grid(cx, |window, cx| GridView::new_home(Instant::now(), window, cx));
    view.read_with(cx, |view, _| {
        assert!(view.live.is_none());
        assert!(view.resolve_enabled());
    });
    cx.update(|_, cx| view.update(cx, |view, _| view.resolve.busy = true));
    view.read_with(cx, |view, _| assert!(!view.resolve_enabled()));
}

#[test]
fn a_blocked_save_points_to_the_resolve_action_and_other_errors_are_left_alone() {
    let blocked =
        "Blocked by policy: governed writes are disabled because a prior audit outcome could not be persisted";
    assert!(crate::save_ui::with_resolve_hint(blocked).contains("Resolve unknown write outcome"));
    assert_eq!(crate::save_ui::with_resolve_hint("duplicate key"), "duplicate key");
}

fn set_export_path(view: &gpui::Entity<GridView>, cx: &mut gpui::VisualTestContext, path: &std::path::Path) {
    let text = path.display().to_string();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let input = view
                .export
                .file
                .input
                .clone()
                .expect("the path field exists once the bar opened");
            input.update(cx, |input, cx| input.set_content(&text, cx));
        })
    });
}

fn set_export_format(
    view: &gpui::Entity<GridView>,
    cx: &mut gpui::VisualTestContext,
    format: bookie_core::export::ResultFormat,
) {
    cx.update(|_, cx| view.update(cx, |view, _| view.export.file.format = format));
}

#[gpui::test]
fn sqlite_sql_file_export_replays_with_a_generated_column(cx: &mut TestAppContext) {
    use bookie_core::{ConnectOptions, Value};

    let directory = TestDirectory::new("sqlite-sql-generated");
    let source = directory.file("source.sqlite");
    let target = directory.file("target.sqlite");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let registry = drivers_registry::default_registry();
    let sqlite = registry.get("sqlite").expect("SQLite driver");
    let schema = "CREATE TABLE orders (id INTEGER PRIMARY KEY, amount INTEGER NOT NULL, doubled INTEGER GENERATED ALWAYS AS (amount * 2) STORED)";
    for path in [&source, &target] {
        std::fs::File::create(path).unwrap();
        runtime.block_on(async {
            let conn = sqlite
                .connect(ConnectOptions {
                    database: path.to_string_lossy().into_owned(),
                    ..Default::default()
                })
                .await
                .unwrap();
            conn.execute(schema).await.unwrap();
            if path == &source {
                conn.execute("INSERT INTO orders (id, amount) VALUES (10, 21)")
                    .await
                    .unwrap();
            }
            conn.close().await.unwrap();
        });
    }

    let (view, cx) = saving_view(cx, &source);
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_export_file_bar(cx)));
    set_export_format(&view, cx, bookie_core::export::ResultFormat::Sql);
    let output = directory.file("orders.sql");
    set_export_path(&view, cx, &output);
    cx.update(|_, cx| view.update(cx, |view, cx| view.write_export_file(cx)));
    let sql = read_when_written(&view, cx, &output, |text| text.contains("INSERT"));

    runtime.block_on(async {
        let conn = sqlite
            .connect(ConnectOptions {
                database: target.to_string_lossy().into_owned(),
                ..Default::default()
            })
            .await
            .unwrap();
        conn.execute(&sql).await.expect("exported INSERT must replay");
        let result = conn.query("SELECT id, amount, doubled FROM orders").await.unwrap();
        assert_eq!(result.rows, vec![vec![Value::Int(10), Value::Int(21), Value::Int(42)]]);
        conn.close().await.unwrap();
    });
}

#[gpui::test]
fn sql_file_export_refuses_an_unverified_table_layout(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let directory = TestDirectory::new("sql-export-without-metadata");
    let output = directory.file("orders.sql");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.live.as_ref().unwrap().forget_columns();
            view.open_export_file_bar(cx);
        })
    });
    set_export_format(&view, cx, bookie_core::export::ResultFormat::Sql);
    set_export_path(&view, cx, &output);
    cx.update(|_, cx| view.update(cx, |view, cx| view.write_export_file(cx)));
    view.read_with(cx, |view, _| {
        assert!(view.export.file.error.is_some());
    });
    assert!(!output.exists());
}

#[gpui::test]
fn sqlite_csv_export_keeps_declared_columns_readable(cx: &mut TestAppContext) {
    use bookie_core::ConnectOptions;
    let path = orders();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let registry = drivers_registry::default_registry();
        let conn = registry
            .get("sqlite")
            .unwrap()
            .connect(ConnectOptions {
                database: path.to_string_lossy().to_string(),
                ..Default::default()
            })
            .await
            .unwrap();
        conn.execute("UPDATE orders SET note = 'bookie:sqlite-any:v1:text:original' WHERE id = 2")
            .await
            .unwrap();
        conn.execute("ALTER TABLE orders ADD COLUMN flexible").await.unwrap();
        conn.execute("UPDATE orders SET flexible = CASE id WHEN 1 THEN 7 ELSE '007' END")
            .await
            .unwrap();
    });
    let (view, cx) = saving_view(cx, &path);
    let directory = TestDirectory::new("sqlite-csv-types");
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_export_file_bar(cx)));
    set_export_format(&view, cx, bookie_core::export::ResultFormat::Csv);
    let target = directory.file("orders");
    set_export_path(&view, cx, &target);
    cx.update(|_, cx| view.update(cx, |view, cx| view.write_export_file(cx)));
    let csv = directory.file("orders.csv");
    let written = read_when_written(&view, cx, &csv, |text| text.lines().count() >= 6);
    let lines: Vec<_> = written.lines().collect();
    assert!(
        lines[1].starts_with("1,Ada,10.5,1,first,"),
        "declared columns should be readable: {written}"
    );
    assert!(
        lines[1].ends_with("bookie:sqlite-any:v1:integer:7"),
        "unknown columns retain integer types: {written}"
    );
    assert!(
        lines[2].contains("bookie:sqlite-any:v1:text:bookie:sqlite-any:v1:text:original"),
        "tag-like literal text must survive reimport: {written}"
    );
    assert!(
        lines[2].ends_with("bookie:sqlite-any:v1:text:007"),
        "unknown columns retain text types: {written}"
    );

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.open_export_file_bar(cx);
            view.export.file.csv_restore_types = false;
        })
    });
    let target = directory.file("plain.csv");
    set_export_path(&view, cx, &target);
    cx.update(|_, cx| view.update(cx, |view, cx| view.write_export_file(cx)));
    let plain = read_when_written(&view, cx, &target, |text| text.lines().count() >= 6);
    let lines: Vec<_> = plain.lines().collect();
    assert!(lines[1].ends_with(",7"), "{plain}");
    assert!(lines[2].ends_with(",007"), "{plain}");
    assert!(lines[2].contains("bookie:sqlite-any:v1:text:original"), "{plain}");
    assert!(!plain.contains("bookie:sqlite-any:v1:text:bookie:"), "{plain}");
}

#[gpui::test]
fn export_uses_the_selected_scope_and_format_and_never_overwrites_a_file(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let directory = std::env::temp_dir().join(format!("bookie-export-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.selection = Some(bookie_gpui::selection::Selection { anchor: 0, focus: 0 })
            });
        })
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_export_file_bar(cx)));
    view.read_with(cx, |view, _| assert!(view.export.file.open));

    set_export_format(&view, cx, bookie_core::export::ResultFormat::JsonLines);
    let selected = directory.join("selected");
    set_export_path(&view, cx, &selected);
    cx.update(|_, cx| view.update(cx, |view, cx| view.write_export_file(cx)));
    let jsonl = directory.join("selected.jsonl");
    let written = read_when_written(&view, cx, &jsonl, |text| !text.is_empty());
    assert_eq!(written.lines().count(), 1, "selected rows only: {written}");
    let value: serde_json::Value = serde_json::from_str(written.lines().next().unwrap()).unwrap();
    assert!(value["id"].is_number(), "JSON keeps the database number type: {value}");
    view.read_with(cx, |view, _| {
        assert!(!view.export.file.open && view.status.starts_with("Wrote 1 row "))
    });

    cx.update(|_, cx| view.update(cx, |view, cx| view.open_export_file_bar(cx)));
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            view.export.file.scope = crate::export_file_ui::ExportScope::CurrentPage;
        })
    });
    set_export_format(&view, cx, bookie_core::export::ResultFormat::JsonLines);
    let page = directory.join("page");
    set_export_path(&view, cx, &page);
    cx.update(|_, cx| view.update(cx, |view, cx| view.write_export_file(cx)));
    let page_path = directory.join("page.jsonl");
    let written = read_when_written(&view, cx, &page_path, |text| text.lines().count() >= 6);
    assert_eq!(written.lines().count(), 6, "{written}");
    assert!(written.lines().next().unwrap().starts_with('{'), "{written}");
    view.read_with(cx, |view, _| {
        assert!(!view.export.file.open && view.status.starts_with("Wrote 6 rows"))
    });

    cx.update(|_, cx| view.update(cx, |view, cx| view.open_export_file_bar(cx)));
    set_export_format(&view, cx, bookie_core::export::ResultFormat::Sql);
    let sql = directory.join("rows.sql");
    set_export_path(&view, cx, &sql);
    cx.update(|_, cx| view.update(cx, |view, cx| view.write_export_file(cx)));
    let inserts = read_when_written(&view, cx, &sql, |text| text.contains("INSERT INTO"));
    assert!(inserts.contains("INSERT INTO"), "a table exports as SQL inserts");

    cx.update(|_, cx| view.update(cx, |view, cx| view.open_export_file_bar(cx)));
    set_export_format(&view, cx, bookie_core::export::ResultFormat::JsonLines);
    set_export_path(&view, cx, &jsonl);
    cx.update(|_, cx| view.update(cx, |view, cx| view.write_export_file(cx)));
    view.read_with(cx, |view, _| {
        assert!(view.status.contains("already exists"), "{}", view.status);
        assert!(view.export.file.open, "the bar stays so another name can be typed");
    });
    set_export_path(&view, cx, &directory.join("rows.txt"));
    cx.update(|_, cx| view.update(cx, |view, cx| view.write_export_file(cx)));
    view.read_with(cx, |view, _| assert!(view.status.contains(".jsonl"), "{}", view.status));
    assert!(!directory.join("rows.txt").exists());
    std::fs::remove_dir_all(&directory).ok();
}

#[gpui::test]
fn dropping_the_table_needs_its_exact_name_then_reviews_the_statement_and_reconnects(cx: &mut TestAppContext) {
    use bookie_app_services::structure_change_plan::StructureChangeKind::DropTable;
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_structure_bar(DropTable, cx)));
    set_structure_text(&view, cx, "order");
    cx.update(|_, cx| view.update(cx, |view, cx| view.review_structure(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(view.save.pending.is_none());
        assert!(view.status.contains("exactly"), "{}", view.status);
        assert!(view.structure.open, "the bar stays so the name can be fixed");
    });
    set_structure_text(&view, cx, "orders");
    cx.update(|_, cx| view.update(cx, |view, cx| view.review_structure(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        let pending = view
            .save
            .pending
            .as_ref()
            .unwrap_or_else(|| panic!("no review: {}", view.status));
        assert_eq!(pending.confirm, "Drop table");
        assert_eq!(
            crate::save_ui::confirm_kind(pending.destructive),
            crate::surfaces::ButtonKind::Destructive
        );
        assert!(pending.plan.preview.contains("DROP TABLE"), "{}", pending.plan.preview);
        assert!(pending.reconnect.is_some(), "the open table is gone afterwards");
    });
    assert_eq!(order_count(&path), "6", "nothing is dropped before the user confirms");
}

#[gpui::test]
fn show_create_table_fills_the_panel_with_a_create_statement(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| view.update(cx, |view, cx| view.show_create_table(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        let text = view
            .structure
            .info
            .as_deref()
            .unwrap_or_else(|| panic!("no panel: {}", view.status));
        assert!(text.starts_with("CREATE TABLE"), "{text}");
        assert!(text.contains("customer"), "{text}");
    });
}

#[gpui::test]
fn named_filters_round_trip_quick_filters_and_table_rules(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let directory = TestDirectory::new("saved-filters");
    let store = directory.file("filters.json");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.saved_filters = crate::saved_filters_ui::SavedFilters::at(store.clone());
            view.filters(cx)
                .filter
                .clone()
                .update(cx, |input, cx| input.set_content("customer = Ada", cx));
            view.save_current_filter_as("only ada", cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert!(view.status.contains("Saved the filter"), "{}", view.status);
        let notice = &view.notices.items[0];
        assert_eq!(notice.kind, crate::notifications::NoticeKind::Success);
        assert_eq!(notice.text, view.status);
        assert_eq!(view.saved_filters.names, vec!["only ada".to_string()]);
    });

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.filters(cx)
                .filter
                .clone()
                .update(cx, |input, cx| input.set_content("", cx));
        })
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.apply_saved_filter("only ada", cx)));
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.current_filter_text(cx), "customer = Ada");
        assert!(view.filters(cx).filter_visible);
        assert_eq!(
            view.dataset_count(cx),
            2,
            "only the two Ada rows remain: {}",
            view.status
        );
    });

    let unshowable = bookie_app_services::named_filter_presets::NamedFilterPresetsStore::load_at(store.clone());
    let id = view.read_with(cx, |view, _| {
        view.live
            .as_ref()
            .and_then(|live| live.saved.as_ref().map(|(id, _)| *id))
            .unwrap()
    });
    let between = bookie_core::FilterSet {
        combinator: bookie_core::filter::Combinator::Or,
        rules: vec![
            bookie_core::FilterRule {
                column: "total".into(),
                op: bookie_core::FilterOp::Between,
                value: Some(bookie_core::FilterValue::Pair("1".into(), "5".into())),
            },
            bookie_core::FilterRule {
                column: "customer".into(),
                op: bookie_core::FilterOp::Eq,
                value: Some(bookie_core::FilterValue::Single("Grace".into())),
            },
        ],
        extra_sql: None,
    };
    unshowable.save(id, None, "orders", "range", between.clone()).unwrap();
    unshowable.flush().unwrap();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.saved_filters = crate::saved_filters_ui::SavedFilters::at(store.clone());
            view.filters(cx)
                .filter
                .clone()
                .update(cx, |input, cx| input.set_content_quiet("", cx));
            view.apply_saved_filter("range", cx);
        })
    });
    until_with_context(&view, cx, "applying the saved range", |view, cx| {
        view.table_where(view.grid_table(), cx).contains("BETWEEN")
    });
    view.read_with(cx, |view, cx| assert_eq!(view.dataset_count(cx), 3));
    cx.update(|_, cx| view.update(cx, |view, cx| view.save_current_filter_as("range copy", cx)));
    let reloaded = bookie_app_services::named_filter_presets::NamedFilterPresetsStore::load_at(store.clone());
    assert_eq!(reloaded.load(id, None, "orders", "range copy"), Some(between));

    cx.update(|_, cx| view.update(cx, |view, cx| view.load_where("id = 1".into(), cx)));
    until_with_context(&view, cx, "replacing the rule with raw SQL", |view, cx| {
        view.table_where(view.grid_table(), cx) == "id = 1"
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.save_current_filter_as("stale range", cx)));
    view.read_with(cx, |view, _| {
        assert!(!view.saved_filters.names.iter().any(|name| name == "stale range"));
    });

    cx.update(|_, cx| view.update(cx, |view, cx| view.delete_saved_filter("only ada", cx)));
    view.read_with(cx, |view, _| {
        assert!(view.status.contains("Deleted the filter"), "{}", view.status);
        let notice = &view.notices.items[0];
        assert_eq!(notice.kind, crate::notifications::NoticeKind::Success);
        assert_eq!(notice.text, view.status);
        assert_eq!(
            view.saved_filters.names,
            vec!["range".to_string(), "range copy".to_string()]
        );
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let rules = bookie_app_services::simple_filter::simple_filter_set(
                "customer",
                bookie_app_services::simple_filter::SimpleOp::Eq,
                "Grace",
            );
            view.apply_filter_set(rules, cx);
        })
    });
    until_with_context(&view, cx, "applying the server equality rule", |view, cx| {
        view.table_where(view.grid_table(), cx).contains("Grace")
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.save_current_filter_as("server grace", cx);
            view.clear_where(cx);
        })
    });
    until_with_context(&view, cx, "clearing the server filter", |view, cx| {
        view.table_where(view.grid_table(), cx).is_empty()
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.saved_filters = crate::saved_filters_ui::SavedFilters::at(store.clone());
            view.apply_saved_filter("server grace", cx);
        })
    });
    until_with_context(&view, cx, "restoring the rule on the server", |view, cx| {
        view.table_where(view.grid_table(), cx).contains("Grace")
    });
    view.read_with(cx, |view, cx| assert!(view.current_filter_text(cx).is_empty()));
}

#[gpui::test]
fn a_saved_filter_keeps_the_trailing_space_of_its_text(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let directory = TestDirectory::new("saved-filters-exact");
    let store = directory.file("filters.json");
    let id = view.read_with(cx, |view, _| {
        view.live
            .as_ref()
            .and_then(|live| live.saved.as_ref().map(|(id, _)| *id))
            .unwrap()
    });
    let seeded = bookie_app_services::named_filter_presets::NamedFilterPresetsStore::load_at(store.clone());
    let padded = bookie_app_services::simple_filter::simple_filter_set(
        "customer",
        bookie_app_services::simple_filter::SimpleOp::Eq,
        "Ada ",
    );
    seeded.save(id, None, "orders", "padded", padded).unwrap();
    seeded.flush().unwrap();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.saved_filters = crate::saved_filters_ui::SavedFilters::at(store.clone());
            view.apply_saved_filter("padded", cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.dataset_count(cx),
            0,
            "\"Ada \" with its space matches no row: {}",
            view.status
        );
    });
    std::fs::remove_file(&store).ok();
}

#[gpui::test]
fn one_value_is_staged_on_every_selected_row_of_the_active_column(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_set_cells_bar(cx)));
    view.read_with(cx, |view, cx| {
        assert!(!view.cell_edit(cx).set.open, "nothing selected yet")
    });

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.selection = Some(crate::Selection { anchor: 0, focus: 2 })
            });
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
            view.open_set_cells_bar(cx);
            let input = view
                .cell_edit(cx)
                .set
                .input
                .clone()
                .expect("the field exists once the bar opened");
            input.update(cx, |input, cx| input.set_content("bulk", cx));
            view.apply_set_cells(false, cx);
        })
    });
    view.read_with(cx, |view, cx| {
        assert!(!view.cell_edit(cx).set.open, "{}", view.status);
        assert_eq!(view.cell_edit(cx).edits.len(), 3, "{}", view.status);
        assert!(
            view.cell_edit(cx)
                .edits
                .values()
                .all(|cell| *cell == bookie_gpui::model::Cell::Text("bulk".into()))
        );
        assert!((0..3).all(|row| view.cell_edit(cx).edits.contains_key(&(row, 1))));
    });
}

#[gpui::test]
fn the_selected_rows_are_summarised_per_numeric_column(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| view.update(cx, |view, cx| view.show_selection_stats(cx)));
    view.read_with(cx, |view, cx| assert!(!view.selection_stats_enabled(cx)));

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.selection = Some(crate::Selection { anchor: 0, focus: 2 })
            });
            view.show_selection_stats(cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert!(
            view.status.contains("id: count 3, min 1, max 3, sum 6"),
            "{}",
            view.status
        );
        assert!(
            !view.status.contains("customer"),
            "text columns are not summarised: {}",
            view.status
        );
    });
}

#[gpui::test]
fn the_status_bar_sums_the_cursor_column_of_the_selected_rows(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.selection = Some(crate::Selection { anchor: 0, focus: 2 })
            });
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 0 })
            });
            let items = view.selection_stat_items(cx);
            assert_eq!(
                items,
                vec![
                    ("Count", "3".to_string()),
                    ("Sum", "6".to_string()),
                    ("Avg", "2".to_string()),
                    ("Min", "1".to_string()),
                    ("Max", "3".to_string()),
                ]
            );
            assert_eq!(view.selection_stat_items(cx), items);
            assert_eq!(view.selection_stats_computations(), 1);
            cx.notify();
        })
    });
    cx.update(|_, cx| view.update(cx, |_, cx| cx.notify()));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("selection-stat-Sum").is_some(),
        "the sum is drawn in the status bar"
    );

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
            assert!(view.selection_stat_items(cx).is_empty(), "a text column has no stats");
        })
    });

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 0 })
            });
            view.update_grid(cx, |grid| {
                grid.selection = Some(crate::Selection { anchor: 0, focus: 1 })
            });
            let items = view.selection_stat_items(cx);
            assert_eq!(items[1], ("Sum", "3".to_string()));
            assert_eq!(view.selection_stats_computations(), 3);

            view.update_cell_edit(cx, |edit| edit.edits.insert((0, 0), bookie_core::Value::Int(10)));
            view.edits_changed();
            let edited_items = view.selection_stat_items(cx);
            assert_eq!(edited_items[1], ("Sum", "12".to_string()));
            assert_eq!(view.selection_stats_computations(), 4);

            view.update_grid(cx, |grid| {
                grid.selection = Some(crate::Selection { anchor: 1, focus: 1 })
            });
            assert!(view.selection_stat_items(cx).is_empty(), "one row is not summarised");
        })
    });
}

#[gpui::test]
fn selection_stats_drop_edits_cleared_by_a_reload_after_save(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.selection = Some(crate::Selection { anchor: 0, focus: 1 })
            });
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 0 })
            });
            view.update_cell_edit(cx, |edit| edit.edits.insert((0, 0), bookie_core::Value::Int(10)));
            view.edits_changed();
            assert_eq!(view.selection_stat_items(cx)[1], ("Sum", "12".to_string()));
            {
                let table = view.grid_table().clone();
                view.reload_after_save(table, "Saved".into(), cx);
            }
            assert_eq!(view.selection_stat_items(cx)[1], ("Sum", "3".to_string()));
        })
    });
}

#[gpui::test]
fn a_post_save_reload_finished_on_the_query_tab_still_refreshes_the_table(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let before = view.read_with(cx, |view, cx| view.shown_table_pane(cx).read(cx).view.source.clone());
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            {
                let table = view.grid_table().clone();
                view.reload_after_save(table, "Saved".into(), cx);
            }
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((0, 0), bookie_gpui::model::Cell::Text("query edit".into()))
            });
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert!(
            !std::sync::Arc::ptr_eq(&before, &view.shown_table_pane(cx).read(cx).view.source),
            "{}",
            view.status
        );
        assert_eq!(view.cell_edit(cx).edits.len(), 1, "the query edit is kept");
    });
}

#[gpui::test]
fn a_post_save_reload_survives_tab_switch_and_tool_work(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let before = view.read_with(cx, |view, cx| view.shown_table_pane(cx).read(cx).view.source.clone());
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            {
                let table = view.grid_table().clone();
                view.reload_after_save(table, "Saved".into(), cx);
            }
            let reload = view.loads.cancel.clone();
            let table = view.grid_table().clone();
            view.tabs.open_home();
            view.sync_grid_owner(cx);
            view.tabs.open_table(&table);
            view.sync_grid_owner(cx);
            assert!(
                !reload.is_cancelled(),
                "switching tabs must leave the post-save reload running"
            );
            view.begin_background(Work::Tool(crate::ToolKind::Tcp), cx, |_| (), |_, ()| {});
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert!(!std::sync::Arc::ptr_eq(
            &before,
            &view.shown_table_pane(cx).read(cx).view.source
        ));
        assert!(!view.save.busy);
        assert_eq!(view.status, "Saved");
    });
}

#[gpui::test]
fn a_table_load_does_not_activate_its_tab_after_switching_to_query(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let before_table_source = view.read_with(cx, |view, cx| view.shown_table_pane(cx).read(cx).view.source.clone());
    let customers = TableInfo {
        schema: None,
        name: "customers".into(),
    };
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_table_named(&customers, window, cx);
            view.tabs.open_query();
            view.sync_grid_owner(cx);
        })
    });
    let query_source = view.read_with(cx, |view, cx| view.grid(cx).source.clone());
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(*view.tabs.current(), bookie_gpui::shell::Tab::Query);
        assert!(view.grid_is_query);
        assert_eq!(view.grid_table().name, "orders");
        assert!(
            view.tabs
                .items
                .contains(&bookie_gpui::shell::Tab::Table(customers.clone()))
        );
        assert!(std::sync::Arc::ptr_eq(
            &before_table_source,
            &view.shown_table_pane(cx).read(cx).view.source
        ));
        let loaded = view.table_pane_for(&customers).expect("customers has its own grid");
        assert!(bookie_gpui::source::ResultSource::total(loaded.read(cx).view.source.as_ref()) > 0);
        assert!(std::sync::Arc::ptr_eq(&query_source, &view.grid(cx).source));
    });
}

#[gpui::test]
fn a_table_load_finished_away_from_its_tab_keeps_pending_edits_on_their_table(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let customers = TableInfo {
        schema: None,
        name: "customers".into(),
    };
    cx.update(|window, cx| view.update(cx, |view, cx| view.open_table_named(&customers, window, cx)));
    queue_edit(&view, cx, "edited while loading");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.active = 0;
            view.sync_grid_owner(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid_table().name, "orders");
        assert_eq!(view.cell_edit(cx).edits.len(), 1);
        assert!(
            view.tabs
                .items
                .contains(&bookie_gpui::shell::Tab::Table(customers.clone()))
        );
        let loaded = view.table_pane_for(&customers).expect("customers has its own grid");
        assert!(loaded.read(cx).cell_edit.edits.is_empty());
        assert_eq!(
            view.status, "Loading customers…",
            "an off-tab load must not rewrite the status"
        );
        assert!(
            !view.notices.items.iter().any(|notice| notice.text.contains("was not")),
            "nothing is refused"
        );
    });
}

#[gpui::test]
fn a_table_load_does_not_replace_a_different_active_table(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let before_table_source = view.read_with(cx, |view, cx| view.shown_table_pane(cx).read(cx).view.source.clone());
    let customers = TableInfo {
        schema: None,
        name: "customers".into(),
    };
    let other = bookie_gpui::shell::Tab::Table(TableInfo {
        schema: None,
        name: "other_table".into(),
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_table_named(&customers, window, cx);
            view.tabs.items.push(other.clone());
            view.tabs.active = view.tabs.items.len() - 1;
            view.sync_grid_owner(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(*view.tabs.current(), other);
        assert_eq!(view.grid_table().name, "orders");
        assert!(std::sync::Arc::ptr_eq(
            &before_table_source,
            &view.shown_table_pane(cx).read(cx).view.source
        ));
    });
}

#[gpui::test]
fn a_post_save_reload_reports_mismatch_without_leaving_home(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let before = view.read_with(cx, |view, cx| view.shown_table_pane(cx).read(cx).view.source.clone());
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.save.checks.push(bookie_gpui::save_check::CellCheck {
                key: vec![("id".into(), bookie_gpui::model::Cell::Int(1))],
                column: "customer".into(),
                value: bookie_gpui::model::Cell::Text("Expected customer".into()),
            });
            {
                let table = view.grid_table().clone();
                view.reload_after_save(table, "Saved".into(), cx);
            }
            view.tabs.open_home();
            view.sync_grid_owner(cx);
            view.status = "Home status".into();
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(*view.tabs.current(), bookie_gpui::shell::Tab::Home);
        assert!(!view.save.busy);
        assert_eq!(view.status, "Home status");
        assert!(!std::sync::Arc::ptr_eq(
            &before,
            &view.shown_table_pane(cx).read(cx).view.source
        ));
        assert!(
            view.notices
                .items
                .iter()
                .any(|notice| notice.kind == crate::notifications::NoticeKind::Error
                    && notice.text.contains("different value")),
            "a read-back mismatch must be reported after switching to Home"
        );
    });
}

#[gpui::test]
fn an_unavailable_post_save_reload_is_reported_after_switching_tabs(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_grid_table(bookie_gpui::shell::table_info("missing_table"));
            view.save.checks.push(bookie_gpui::save_check::CellCheck {
                key: vec![("id".into(), bookie_gpui::model::Cell::Int(1))],
                column: "customer".into(),
                value: bookie_gpui::model::Cell::Text("Expected customer".into()),
            });
            {
                let table = view.grid_table().clone();
                view.reload_after_save(table, "Saved".into(), cx);
            }
            view.tabs.open_home();
            view.sync_grid_owner(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert_eq!(*view.tabs.current(), bookie_gpui::shell::Tab::Home);
        assert!(view.notices.items.iter().any(|notice| {
            notice.kind == crate::notifications::NoticeKind::Error
                && notice.text.contains("missing_table")
                && notice.text.contains("not checked")
        }));
    });
}

#[gpui::test]
fn health_reports_are_offered_only_on_postgres(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            assert!(!view.health_supported());
            assert!(view.health_actions().is_empty());
            view.show_health_report(bookie_core::HealthReport::TableVacuum, cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert!(view.status.contains("PostgreSQL"), "{}", view.status)
    });
}

#[gpui::test]
fn searching_every_table_for_a_value_reports_the_matching_rows_in_messages(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.open_value_search_bar(cx);
            let input = view
                .value_search
                .input
                .clone()
                .expect("the field exists once the bar opened");
            input.update(cx, |input, cx| input.set_content("Ada", cx));
            view.run_value_search(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        let lines: Vec<&str> = view
            .panel
            .messages
            .entries()
            .iter()
            .map(|entry| entry.text.as_str())
            .collect();
        assert!(
            lines
                .iter()
                .any(|line| line.contains("orders") && line.contains("matching row")),
            "{lines:?}"
        );
        assert!(!view.value_search.open);
    });
}

#[gpui::test]
fn cancelling_a_queued_schema_export_does_not_create_a_file(cx: &mut TestAppContext) {
    let fixture = orders();
    let (view, cx) = saving_view(cx, &fixture);
    let directory = TestDirectory::new("cancel-schema-export");
    let target = directory.file("schema.mmd");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.open_schema_diagram_bar(cx);
            view.search.diagram.input.as_ref().unwrap().update(cx, |input, cx| {
                input.set_content(&target.to_string_lossy(), cx);
            });
            view.write_schema_diagram(cx);
            assert!(view.close_top_surface(cx));
        });
    });
    until(&view, cx, "the export settles", |view| {
        view.status.starts_with("Wrote ") || view.status.starts_with("Canceled the diagram export")
    });
    assert!(!target.exists(), "cancelled export created a file");
}

#[gpui::test]
fn the_schema_diagram_is_written_to_a_new_file_in_the_format_of_its_extension(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let directory = std::env::temp_dir().join(format!("bookie-diagram-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let target = directory.join("schema.mmd");
    let type_path = |view: &gpui::Entity<GridView>, cx: &mut gpui::VisualTestContext, file: &std::path::Path| {
        let text = file.display().to_string();
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.open_schema_diagram_bar(cx);
                let input = view
                    .search
                    .diagram
                    .input
                    .clone()
                    .expect("the field exists once the bar opened");
                input.update(cx, |input, cx| input.set_content(&text, cx));
                view.write_schema_diagram(cx);
            })
        });
    };
    type_path(&view, cx, &target);
    let written = read_when_written(&view, cx, &target, |text| text.starts_with("erDiagram"));
    let status = view.read_with(cx, |view, _| view.status.clone());
    assert!(
        written.starts_with("erDiagram") && written.contains("orders") && written.contains("customers"),
        "file: {written:?}; status: {status}"
    );
    view.read_with(cx, |view, _| assert!(!view.search.diagram.open, "{}", view.status));
    view.read_with(cx, |view, _| {
        assert!(
            view.notices.items.iter().any(|notice| {
                notice.kind == crate::notifications::NoticeKind::Success && notice.text == view.status
            })
        );
    });

    type_path(&view, cx, &target);
    view.read_with(cx, |view, _| {
        assert!(view.status.contains("already exists"), "{}", view.status)
    });
    type_path(&view, cx, &directory.join("schema.png"));
    view.read_with(cx, |view, _| assert!(view.status.contains(".mmd"), "{}", view.status));
    type_path(&view, cx, &directory.join("missing").join("schema.mmd"));
    until(&view, cx, "the diagram export fails", |view| {
        view.status.starts_with("Could not export the diagram:")
    });
    view.read_with(cx, |view, _| {
        assert!(
            view.notices
                .items
                .iter()
                .any(|notice| { notice.kind == crate::notifications::NoticeKind::Error && notice.text == view.status })
        );
    });
    std::fs::remove_dir_all(&directory).ok();
}

#[gpui::test]
fn pasting_an_original_value_clears_the_last_edit_and_reports_no_pending_changes(cx: &mut TestAppContext) {
    use bookie_gpui::model::CellText;
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let original = view.read_with(cx, |view, cx| view.grid(cx).source.row(0)[1].display());
    for text in ["changed by test", original.as_str()] {
        cx.update(|_, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_string()));
            view.update(cx, |view, cx| {
                view.update_grid(cx, |grid| {
                    grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
                });
                view.paste_cells(cx);
            });
        });
    }
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).edits.is_empty());
        assert_eq!(view.status, "No pending changes");
    });
}

#[gpui::test]
fn pasting_clipboard_rows_stages_them_down_the_column_from_the_active_cell(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("Zed\nYan".into()));
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
            view.paste_cells(cx);
        })
    });
    view.read_with(cx, |view, cx| {
        let edits = &view.cell_edit(cx).edits;
        assert_eq!(
            edits.get(&(0, 1)),
            Some(&bookie_gpui::model::Cell::Text("Zed".into())),
            "{}",
            view.status
        );
        assert_eq!(edits.get(&(1, 1)), Some(&bookie_gpui::model::Cell::Text("Yan".into())));
        assert_eq!(edits.len(), 2);
    });
    cx.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("a\tb\tc\td\te\tf".into()));
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| edit.edits.clear());
            view.paste_cells(cx);
        })
    });
    view.read_with(cx, |view, cx| {
        assert!(view.status.starts_with("Nothing was pasted"), "{}", view.status);
        assert!(view.cell_edit(cx).edits.is_empty());
    });
}

#[gpui::test]
fn a_structured_rule_filters_the_table_in_place(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
            view.open_filter_rule_bar(cx);
            let column = view.filters(cx).rule.column.clone().expect("column field");
            assert_eq!(
                column.read(cx).content().to_string(),
                "customer",
                "the active column is prefilled"
            );
            let value = view.filters(cx).rule.value.clone().expect("value field");
            value.update(cx, |input, cx| input.set_content("Ada", cx));
            view.run_filter_rule(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert!(!view.filters(cx).rule.open);
        assert!(view.runs(cx).slots.is_empty(), "no result tab: {}", view.status);
        assert!(!view.grid_is_query, "the table itself is filtered");
        assert_eq!(
            view.grid(cx).source.total(),
            2,
            "two orders belong to Ada: {}",
            view.status
        );
        assert!(view.table_where(view.grid_table(), cx).contains("Ada"));
    });
}

#[gpui::test]
fn a_refused_switch_to_the_query_grid_starts_no_filter_or_dictionary_read(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
            view.open_filter_rule_bar(cx);
            let value = view.filters(cx).rule.value.clone().expect("value field");
            value.update(cx, |input, cx| input.set_content("Ad\\a", cx));
            view.structure.open = true;
            view.run_filter_rule(cx);
            view.show_data_dictionary(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert!(!view.grid_is_query);
        assert!(view.runs(cx).slots.is_empty(), "{}", view.status);
        assert!(std::sync::Arc::ptr_eq(
            &view.grid(cx).source,
            &view.shown_table_pane(cx).read(cx).view.source
        ));
        assert_eq!(view.status, "Finish or cancel the save before switching grids");
    });
}

#[gpui::test]
fn the_schema_diagram_opens_in_its_own_tab_with_one_card_per_table(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_schema_diagram(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert_eq!(
            *view.tabs.current(),
            bookie_gpui::shell::Tab::Diagram,
            "{}",
            view.status
        );
        let diagram = view.search.diagram.view.as_ref().expect("a diagram was built");
        assert_eq!(diagram.scene.cards.len(), 2, "orders and customers");
        assert!(!diagram.needs_fit, "the first frame fits the diagram to the window");
        assert!(diagram.zoom > 0.0 && diagram.zoom <= 1.0, "{}", diagram.zoom);
    });
}

#[gpui::test]
fn closing_a_loading_schema_diagram_does_not_reopen_its_tab(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    view.update(cx, |view, cx| {
        view.open_schema_diagram(cx);
        assert!(view.search.diagram.loading);
        assert_eq!(*view.tabs.current(), bookie_gpui::shell::Tab::Diagram);
        view.close_tab(view.tabs.active, cx);
    });
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(!view.tabs.items.contains(&bookie_gpui::shell::Tab::Diagram));
        assert!(view.search.diagram.view.is_none());
    });
}

#[gpui::test]
fn diagram_selection_opens_structure_and_can_open_export_in_place(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    view.update(cx, |view, cx| view.open_schema_diagram(cx));
    settle_saving(cx);

    let export = cx.debug_bounds("diagram-export").expect("the diagram has export");
    cx.simulate_click(export.center(), Default::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("bar-dialog").is_some());
    let cancel = cx
        .debug_bounds("cancel-schema-diagram")
        .expect("the dialog offers Cancel");
    cx.simulate_click(cancel.center(), Default::default());
    cx.run_until_parked();

    let card = cx.debug_bounds("diagram-card-0").expect("the first table has a card");
    cx.simulate_click(card.center(), Default::default());
    cx.run_until_parked();
    let structure = cx
        .debug_bounds("diagram-open-structure")
        .expect("the selected table has Structure");
    cx.simulate_click(structure.center(), Default::default());
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.grid_table().name, "customers");
        assert!(view.structure.info.is_some());
    });
}

#[gpui::test]
fn schema_diagram_export_uses_a_vertical_file_form(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.simulate_resize(gpui::size(gpui::px(900.0), gpui::px(650.0)));
    view.update(cx, |view, cx| view.open_schema_diagram_bar(cx));
    cx.run_until_parked();

    let dialog = cx.debug_bounds("bar-dialog").expect("the export form is a dialog");
    let title = cx
        .debug_bounds("schema-diagram-export-title")
        .expect("the form has a title");
    let file = cx
        .debug_bounds("schema-diagram-export-file")
        .expect("the form shows the file row");
    let actions = cx
        .debug_bounds("schema-diagram-export-actions")
        .expect("the form shows its actions");
    assert!(title.origin.y < file.origin.y, "the title precedes the file row");
    assert!(file.origin.y < actions.origin.y, "the file row precedes the actions");
    assert!(
        actions.origin.y + actions.size.height <= dialog.origin.y + dialog.size.height,
        "the actions fit inside the dialog: {actions:?} {dialog:?}"
    );
}

#[gpui::test]
fn the_schema_export_destination_names_what_is_wrong(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let dir = tempfile::tempdir().expect("dir");
    let taken = dir.path().join("taken.mmd");
    std::fs::write(&taken, "x").expect("existing file");
    let fresh = dir.path().join("fresh.dbml");
    let cases = [
        ("", "Type a file name ending in .mmd, .mermaid or .dbml"),
        ("diagram.txt", "Use a file name ending in .mmd, .mermaid or .dbml"),
        (
            taken.to_str().expect("utf8"),
            "That file already exists; choose a new file name",
        ),
    ];
    for (typed, message) in cases {
        view.update(cx, |view, _| {
            assert!(view.diagram_destination(typed).is_none(), "{typed}");
            assert_eq!(view.status, message);
        });
    }
    view.update(cx, |view, _| {
        assert!(view.diagram_destination(fresh.to_str().expect("utf8")).is_some());
    });
}

#[gpui::test]
fn the_add_row_footer_is_clickable_with_many_fields(cx: &mut TestAppContext) {
    use gpui::AppContext;
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.simulate_resize(gpui::size(gpui::px(900.0), gpui::px(600.0)));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.insert.open = true;
            view.insert.fields = (0..60)
                .map(|column| crate::grid::insert_ui::InsertField {
                    nullable: false,
                    explicit_null: false,
                    name: format!("Column {column}"),
                    input: cx.new(|cx| crate::TextInput::new("", cx)),
                })
                .collect();
            cx.notify();
        })
    });
    settle_saving(cx);
    let cancel = cx
        .debug_bounds("cancel-insert")
        .expect("Cancel is visible with many fields");
    cx.simulate_click(cancel.center(), Default::default());
    settle_saving(cx);
    view.read_with(cx, |view, _| assert!(!view.insert.open));
}

#[gpui::test]
fn backups_are_offered_only_on_postgres_and_a_refused_bar_stays_closed(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            assert!(view.backup_actions().iter().all(|action| !action.enabled));
            view.open_backup_bar(false, cx);
            view.open_backup_bar(true, cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert!(!view.search.backup.open);
        assert!(view.status.contains("PostgreSQL"), "{}", view.status);
    });
}

#[gpui::test]
fn a_running_restore_exposes_cancel_until_the_tool_is_stopping(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let cancel = tokio_util::sync::CancellationToken::new();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.search.backup.running = Some(cancel.clone());
            cx.notify();
        })
    });
    settle_saving(cx);
    let stop = cx
        .debug_bounds("stop-backup-job")
        .expect("the running tool has a Cancel button");
    cx.simulate_click(stop.center(), Default::default());
    settle_saving(cx);
    assert!(cancel.is_cancelled());
    assert!(cx.debug_bounds("stop-backup-job").is_none());
}

#[gpui::test]
fn escape_stops_a_running_restore_without_dismissing_its_progress(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let cancel = tokio_util::sync::CancellationToken::new();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.search.backup.running = Some(cancel.clone());
            cx.notify();
        })
    });
    settle_saving(cx);
    cx.simulate_keystrokes("escape");
    settle_saving(cx);
    assert!(cancel.is_cancelled());
    assert!(cx.debug_bounds("bar-dialog").is_some());
}

#[gpui::test]
fn refreshing_reloads_the_table_but_never_throws_pending_edits_away(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    queue_edit(&view, cx, "pending");
    cx.update(|_, cx| view.update(cx, |view, cx| view.refresh_table(cx)));
    view.read_with(cx, |view, cx| {
        assert!(view.status.contains("pending edits"), "{}", view.status);
        assert_eq!(view.cell_edit(cx).edits.len(), 1, "the edit is kept");
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| edit.edits.clear());
            view.refresh_table(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.status, "Refreshed the table");
        assert_eq!(view.dataset_count(cx), 6, "the six fixture rows are loaded again");
    });
}

#[gpui::test]
fn refresh_reuses_the_table_sort_and_keeps_rows_if_reload_fails(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let table = view.grid_table().clone();
            view.remember_table_sort(
                &table,
                Some(bookie_app_services::sort_keys::SortKeys::single("customer", false)),
                cx,
            );
            view.refresh_table(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert!(
            view.status.contains("Server-side table sorting is not available"),
            "{}",
            view.status
        );
        assert_eq!(view.dataset_count(cx), 6, "failed reload keeps the existing rows");
        assert_eq!(
            view.table_sort(view.grid_table(), cx).unwrap().keys()[0].column,
            "customer"
        );
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let table = view.grid_table().clone();
            view.reload_after_save(table, "Saved".into(), cx)
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert!(
            view.status.contains("Server-side table sorting is not available"),
            "{}",
            view.status
        );
        assert_eq!(view.dataset_count(cx), 6);
    });
    let orders = bookie_gpui::shell::table_info("orders");
    let customers = bookie_gpui::shell::table_info("customers");
    cx.update(|window, cx| view.update(cx, |view, cx| view.open_table_named(&customers, window, cx)));
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid_table(), &customers);
        assert!(view.table_sort(&customers, cx).is_none());
        assert_eq!(view.table_sort(&orders, cx).unwrap().keys()[0].column, "customer");
    });
    let generation = view.read_with(cx, |view, _| view.loads.generation);
    cx.update(|window, cx| view.update(cx, |view, cx| view.open_table_named(&orders, window, cx)));
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid_table(), &orders, "switching back shows the kept table");
        assert_eq!(view.loads.generation, generation, "switching back does not reload");
        assert_eq!(view.dataset_count(cx), 6);
        assert_eq!(view.table_sort(&orders, cx).unwrap().keys()[0].column, "customer");
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.remember_table_sort(&orders, None, cx);
            view.refresh_table(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid_table(), &orders);
        assert!(view.table_sort(&orders, cx).is_none());
        assert_eq!(view.status, "Refreshed the table");
    });
}

#[gpui::test]
fn opening_a_sql_file_does_not_replace_text_typed_while_it_was_reading(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.search.sql_file.opened = Some("SELECT 'from file'".into());
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT 'draft'", window, cx));
            view.apply_opened_sql(window, cx);
        });
    });
    view.read_with(cx, |view, cx| {
        assert_eq!(view.sql_input(cx).read(cx).value(), "SELECT 'draft'");
        assert!(view.status.contains("query"), "{}", view.status);
    });
}

#[gpui::test]
fn a_sql_file_opens_into_the_editor_and_the_editor_text_saves_to_a_new_file(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let directory = std::env::temp_dir().join(format!("bookie-sqlfiles-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let script = directory.join("in.sql");
    std::fs::write(&script, "SELECT 'from file';\n").unwrap();

    let type_path =
        |view: &gpui::Entity<GridView>, cx: &mut gpui::VisualTestContext, saving: bool, file: &std::path::Path| {
            let text = file.display().to_string();
            cx.update(|_, cx| {
                view.update(cx, |view, cx| {
                    view.open_sql_file_bar(saving, cx);
                    let input = view.search.sql_file.input.clone().expect("the path field");
                    input.update(cx, |input, cx| input.set_content(&text, cx));
                    view.run_sql_file(cx);
                })
            });
            settle_saving(cx);
        };
    type_path(&view, cx, false, &script);
    cx.update(|window, cx| view.update(cx, |view, cx| view.apply_opened_sql(window, cx)));
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.sql_input(cx).read(cx).value().to_string(),
            "SELECT 'from file';\n",
            "{}",
            view.status
        );
    });

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT 'edited';", window, cx));
        })
    });
    let saved = directory.join("out");
    type_path(&view, cx, true, &saved);
    let out = directory.join("out.sql");
    assert_eq!(
        read_when_written(&view, cx, &out, |text| !text.is_empty()),
        "SELECT 'edited';"
    );
    type_path(&view, cx, true, &directory.join("out.sql"));
    view.read_with(cx, |view, _| {
        assert!(view.status.contains("already exists"), "{}", view.status)
    });
    std::fs::remove_dir_all(&directory).ok();
}

#[gpui::test]
fn switching_connections_cancels_the_chart_find_and_count_work_of_the_old_one(cx: &mut TestAppContext) {
    let path = orders();
    let other = orders();
    let (view, cx) = saving_view(cx, &path);
    let next = writable_table(&other);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let before = (view.charts.generation, view.scans.generation, view.counts.generation);
            view.attach_live(next, cx);
            assert!(
                view.charts.generation > before.0,
                "a chart read of the old connection is cancelled"
            );
            assert!(
                view.scans.generation > before.1,
                "a find scan of the old connection is cancelled"
            );
            assert!(
                view.counts.generation > before.2,
                "a count of the old connection is cancelled"
            );
        })
    });
}

#[gpui::test]
fn switching_connections_forgets_the_plan_and_the_tab_history_of_the_old_one(cx: &mut TestAppContext) {
    use bookie_gpui::shell::{ResultView, Tab};
    let path = orders();
    let other = orders();
    let (view, cx) = saving_view(cx, &path);
    let next = writable_table(&other);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.search
                .closed
                .remember(Tab::Table(bookie_gpui::shell::table_info("customers")));
            view.search.recent.observe(&Tab::Query);
            view.search.recent.observe(&Tab::Settings);
            view.panel.plan = vec![bookie_app_services::explain_plan::PlanNode {
                depth: 0,
                title: "Seq Scan on orders".into(),
                cost: None,
                rows: None,
                actual_rows: None,
                details: Vec::new(),
            }];
            view.panel.view = ResultView::Plan;
            view.attach_live(next, cx);
            assert!(view.panel.plan.is_empty());
            assert_ne!(view.panel.view, ResultView::Plan);
            assert_eq!(view.search.closed.len(), 0);
            assert!(view.search.recent.previous().is_none());
        })
    });
}

#[gpui::test]
fn clicking_another_table_tab_keeps_the_current_tab_when_the_switch_is_refused(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    queue_edit(&view, cx, "Pending");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let current = view.tabs.active;
            view.tabs.open_table(&bookie_gpui::shell::table_info("customers"));
            let other = view.tabs.active;
            view.tabs.active = current;
            view.select_tab(other, window, cx);
            assert_eq!(view.tabs.active, current, "{}", view.status);
            assert_eq!(view.cell_edit(cx).edits.len(), 1);
        })
    });
}

#[gpui::test]
fn a_closed_tab_can_be_reopened(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            assert!(view.closed_tab_actions().iter().all(|action| !action.enabled));
            view.tabs.open_query();
            let index = view.tabs.active;
            view.close_tab(index, cx);
            assert!(view.closed_tab_actions().iter().all(|action| action.enabled));
            assert_ne!(*view.tabs.current(), bookie_gpui::shell::Tab::Query);
            cx.notify();
        })
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.reopen_closed_tab(window, cx)));
    view.read_with(cx, |view, _| {
        assert_eq!(*view.tabs.current(), bookie_gpui::shell::Tab::Query);
        assert!(
            view.closed_tab_actions().iter().all(|action| !action.enabled),
            "the entry is used up"
        );
    });
}

#[gpui::test]
fn closing_a_table_tab_loads_the_table_that_becomes_active(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let customers = TableInfo {
        schema: None,
        name: "customers".into(),
    };
    cx.update(|window, cx| view.update(cx, |view, cx| view.open_table_named(&customers, window, cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert_eq!(*view.grid_table(), customers, "{}", view.status)
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let index = view.tabs.active;
            view.close_tab(index, cx);
            view.show_current_table(window, cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        let bookie_gpui::shell::Tab::Table(shown) = view.tabs.current().clone() else {
            panic!("a table tab is active");
        };
        assert_eq!(shown.name, "orders");
        assert_eq!(
            *view.grid_table(),
            shown,
            "the grid now holds the table whose tab is shown"
        );
    });
}

#[gpui::test]
fn exporting_every_table_is_refused_without_a_consistent_snapshot(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            assert!(view.tables_export_actions().iter().all(|action| !action.enabled));
            view.open_tables_export_bar(cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert!(!view.search.tables_export.open);
        assert!(view.status.contains("consistent snapshot"), "{}", view.status);
    });
}

#[gpui::test]
fn reconnecting_refreshes_the_table_list_and_never_with_pending_edits(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, _cx| {
            assert!(
                view.reconnect_actions().iter().all(|action| !action.enabled),
                "no origin is known yet"
            );
            view.search.origin = Some(bookie_gpui::live::Origin::File(path.to_path_buf()));
            assert!(view.reconnect_actions().iter().all(|action| action.enabled));
        })
    });
    queue_edit(&view, cx, "pending");
    cx.update(|_, cx| view.update(cx, |view, cx| view.reconnect_now(cx)));
    view.read_with(cx, |view, cx| {
        assert!(view.status.contains("pending edits"), "{}", view.status);
        assert_eq!(view.cell_edit(cx).edits.len(), 1);
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| edit.edits.clear());
            view.tabs.open_query();
            view.reconnect_now(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Connected", "{}", view.status);
        assert_eq!(view.tabs.items.len(), 2, "the extra tab was closed by the reconnect");
        assert_eq!(view.catalog.tables.len(), 2);
    });
}

#[gpui::test]
fn disconnecting_is_refused_while_edits_are_pending_and_offered_only_when_connected(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    view.read_with(cx, |view, _| {
        assert!(
            view.disconnect_actions().iter().all(|action| action.enabled),
            "a connection is open"
        );
    });
    queue_edit(&view, cx, "pending");
    cx.update(|_, cx| view.update(cx, |view, cx| view.disconnect(cx)));
    view.read_with(cx, |view, cx| {
        assert!(view.status.contains("pending edits"), "{}", view.status);
        assert_eq!(
            view.cell_edit(cx).edits.len(),
            1,
            "the edit is kept and the app is still running"
        );
    });
}

#[test]
fn a_decision_made_elsewhere_is_reported_as_such_and_other_failures_keep_their_text() {
    use bookie_app_services::unknown_outcomes::{OutcomeDecision, UnknownOutcomeError};
    let status =
        |result: Result<(), UnknownOutcomeError>, decision| crate::resolve_ui::decision_status(&result, decision);
    assert_eq!(
        status(Err(UnknownOutcomeError::NoLongerUnresolved), OutcomeDecision::Committed),
        "That write was already decided elsewhere; the list was reloaded"
    );
    assert_eq!(
        status(
            Err(UnknownOutcomeError::Rejected("a reason is required".into())),
            OutcomeDecision::Committed
        ),
        "Could not record the decision: a reason is required"
    );
    assert!(status(Ok(()), OutcomeDecision::StillUnknown).contains("still unknown"));
    assert!(status(Ok(()), OutcomeDecision::RolledBack).contains("accepts writes again"));
}

#[gpui::test]
fn showing_referencing_rows_runs_the_child_query_and_a_plain_column_opens_nothing(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    let cancel = tokio_util::sync::CancellationToken::new();
    write
        .apply(
            &bookie_core::TableInfo {
                schema: None,
                name: "orders".into(),
            },
            &bookie_app_services::write_capabilities::TableWriteIntent::Other,
            &[(
                "CREATE TABLE notes(id INTEGER PRIMARY KEY, order_id INTEGER REFERENCES orders(id), body TEXT)".into(),
                Vec::new(),
            )],
            &[],
            &cancel,
        )
        .ok()
        .expect("create the child table");
    write
        .apply(
            &bookie_core::TableInfo {
                schema: None,
                name: "orders".into(),
            },
            &bookie_app_services::write_capabilities::TableWriteIntent::Other,
            &[(
                "INSERT INTO notes(order_id, body) VALUES (1, 'first note'), (1, 'second note')".into(),
                Vec::new(),
            )],
            &[],
            &cancel,
        )
        .ok()
        .expect("insert child rows");

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
        })
    });
    settle_saving(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.go_to_referenced_row(cx)));
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert!(!view.grid_is_query, "a column that is no foreign key opens nothing");
        assert_eq!(view.grid(cx).source.total(), 6);
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 0 })
            });
        })
    });
    settle_saving(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.show_referencing_rows(cx)));
    until_with_context(&view, cx, "the referencing rows open", |view, cx| {
        view.grid_is_query && view.grid(cx).source.total() == 2
    });
    view.read_with(cx, |view, cx| {
        assert!(view.grid_is_query, "the result opens in the query grid");
        assert_eq!(view.grid(cx).source.total(), 2, "the result contains both child rows");
    });
}

#[gpui::test]
fn paste_skips_a_hidden_middle_column(cx: &mut TestAppContext) {
    use bookie_gpui::source::ResultSource;
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("first\tsecond".into()));
        view.update(cx, |view, cx| {
            let id = view
                .live
                .as_ref()
                .and_then(|live| live.writable)
                .expect("writable connection");
            view.save.write = Some((id, write));
            let count = view.grid(cx).source.columns().len();
            view.table(cx).update(cx, |table, cx| {
                table
                    .delegate_mut()
                    .set_hidden_columns(count, std::collections::HashSet::from([2, 3]));
                table.refresh(cx);
            });
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
            view.paste_cells(cx);
        });
    });
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).edits.contains_key(&(0, 1)), "{}", view.status);
        assert!(!view.cell_edit(cx).edits.contains_key(&(0, 2)), "hidden column changed");
        assert!(view.cell_edit(cx).edits.contains_key(&(0, 4)), "{}", view.status);
    });
    cx.simulate_keystrokes("ctrl-s");
    settle_saving(cx);
    view.read_with(cx, |view, _| assert!(view.save.pending.is_some(), "{}", view.status));
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    settle_saving(cx);
    let saved = writable_table(&path);
    assert_eq!(saved.row(0)[1], bookie_gpui::model::Cell::Text("first".into()));
    assert_eq!(saved.row(0)[4], bookie_gpui::model::Cell::Text("second".into()));
    let fixture = orders();
    let original = writable_table(&fixture);
    assert_eq!(saved.row(0)[2], original.row(0)[2]);
    assert_eq!(saved.row(0)[3], original.row(0)[3]);
}

#[gpui::test]
fn paste_after_a_hidden_column_uses_the_clicked_pinned_scrolled_column(cx: &mut TestAppContext) {
    use bookie_gpui::model::CellText;
    use bookie_gpui::source::ResultSource;
    use gpui_kit::component::table::{ColumnFixed, TableDelegate};

    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.simulate_resize(gpui::size(gpui::px(350.0), gpui::px(720.0)));
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));

    let menu = cx.update(|window, _| window.find_by_label("Actions for id").bounds());
    cx.simulate_click(menu.center(), Default::default());
    cx.run_until_parked();
    let pin = cx.update(|window, _| window.find_by_label("Pin through id").bounds());
    cx.simulate_click(pin.center(), Default::default());
    cx.run_until_parked();
    view.read_with(cx, |view, app| {
        assert_eq!(
            view.table(app).read(app).delegate().column(0, app).fixed,
            Some(ColumnFixed::Left)
        );
    });

    cx.update(|window, cx| view.update(cx, |view, cx| view.hide_column(2, "total", window, cx)));
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        view.table(cx).update(cx, |table, cx| table.scroll_to_col(2, cx))
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    cx.update(|window, _| {
        assert!(
            window.find(("col-header", 0usize)).visible(),
            "pinned column is outside the viewport"
        );
        assert!(
            window.find(("col-header", 2usize)).visible(),
            "scrolled column is outside the viewport"
        );
    });

    let cell = cx.update(|window, _| window.find(crate::ui_tests::table_cell_id(0, 2)).bounds());
    cx.simulate_click(cell.center(), Default::default());
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).cell_cursor.map(|cursor| cursor.column), Some(3));
    });

    let write = write_session(&path, false);
    cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("0\tpasted note".into())));
    view.update(cx, |view, _cx| {
        let id = view
            .live
            .as_ref()
            .and_then(|live| live.writable)
            .expect("writable connection");
        view.save.write = Some((id, write));
    });
    cx.simulate_keystrokes("secondary-v");
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).edits.contains_key(&(0, 3)), "{}", view.status);
        assert!(view.cell_edit(cx).edits.contains_key(&(0, 4)), "{}", view.status);
        assert!(!view.cell_edit(cx).edits.contains_key(&(0, 2)), "hidden column changed");
    });

    cx.simulate_keystrokes("ctrl-s");
    settle_saving(cx);
    view.read_with(cx, |view, _| assert!(view.save.pending.is_some(), "{}", view.status));
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    settle_saving(cx);
    let saved = writable_table(&path).row(0);
    let fixture = orders();
    let original = writable_table(&fixture).row(0);
    assert_eq!(saved[3].display(), "0");
    assert_eq!(saved[4].display(), "pasted note");
    assert_eq!(saved[2], original[2]);
}

#[gpui::test]
fn grid_paste_shortcut_stages_clipboard_values(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("Shortcut value".into()));
        view.update(cx, |view, cx| {
            view.tabs.open_table(&view.grid_table().clone());
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
        });
    });
    cx.simulate_keystrokes("secondary-v");
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.cell_edit(cx).edits.get(&(0, 1)),
            Some(&bookie_gpui::model::Cell::Text("Shortcut value".into())),
            "{}",
            view.status
        );
    });
}

#[gpui::test]
fn paste_shortcut_in_filter_does_not_edit_grid(cx: &mut TestAppContext) {
    use gpui::Focusable;
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|window, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("filter text".into()));
        view.update(cx, |view, cx| {
            view.tabs.open_table(&view.grid_table().clone());
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
            view.update_filters(cx, |filters| filters.filter_visible = true);
            window.focus(&view.filters(cx).filter.read(cx).focus_handle(cx), cx);
        });
    });
    cx.simulate_keystrokes("secondary-v");
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).edits.is_empty());
        assert_eq!(view.filters(cx).filter.read(cx).content().to_string(), "filter text");
    });
}

#[gpui::test]
fn a_saved_edit_is_verified_by_re_reading_the_row(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    queue_edit(&view, cx, "Verified");
    cx.simulate_keystrokes("secondary-s");
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.save.pending.as_ref().map(|p| p.checks.len()), Some(1))
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    until(&view, cx, "the save is verified or fails", |view| {
        view.status.contains("verified") || view.status.contains("Could not")
    });
    view.read_with(cx, |view, _| {
        assert!(
            view.status.contains("verified by re-reading the rows"),
            "{}",
            view.status
        );
        assert!(view.save.checks.is_empty(), "the checks are used once");
    });
    assert_eq!(saved_customer(&path, 1), "Verified");
}

#[gpui::test]
fn a_saved_edit_is_verified_even_when_it_leaves_the_filter(cx: &mut TestAppContext) {
    use bookie_gpui::model::Cell;

    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
            view.open_filter_rule_bar(cx);
            let value = view.filters(cx).rule.value.clone().expect("filter value");
            value.update(cx, |input, cx| input.set_content("Ada", cx));
            view.run_filter_rule(cx);
        })
    });
    until_with_context(&view, cx, "the table filter is applied", |view, cx| {
        view.grid(cx).source.total() == 2
    });
    view.read_with(cx, |view, cx| assert_eq!(view.grid(cx).source.row(0)[0], Cell::Int(1)));

    queue_edit(&view, cx, "Verified");
    cx.simulate_keystrokes("secondary-s");
    until(&view, cx, "the save review opens", |view| view.save.pending.is_some());
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    until(&view, cx, "the save and grid refresh complete", |view| !view.save.busy);

    assert_eq!(saved_customer(&path, 1), "Verified");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).source.total(), 1);
        assert!(view.status.contains("verified by re-reading"), "{}", view.status);
    });
}

#[gpui::test]
fn a_query_grid_edit_does_not_block_the_reload_after_a_table_save(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    queue_edit(&view, cx, "Checked");
    cx.simulate_keystrokes("secondary-s");
    settle_saving(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.query_pane(cx).update(cx, |pane, _| {
                pane.cell_edit
                    .edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text("query draft".into()))
            });
            view.confirm_save(cx);
        })
    });
    until(&view, cx, "the save finishes", |view| !view.save.busy);
    view.read_with(cx, |view, cx| {
        assert!(!view.save.busy, "{}", view.status);
        assert!(view.status.contains("verified by re-reading"), "{}", view.status);
        assert_eq!(
            view.query_pane(cx).read(cx).cell_edit.edits.len(),
            1,
            "the query draft stays"
        );
        assert!(
            !view
                .notices
                .items
                .iter()
                .any(|notice| notice.kind == crate::notifications::NoticeKind::Error),
            "the old rows must not be compared with the saved values: {}",
            view.status
        );
    });
    assert_eq!(saved_customer(&path, 1), "Checked");
}

#[gpui::test]
fn cells_stay_locked_until_the_table_reloads_after_a_save(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            let generation = view.save.generation;
            view.save.busy = true;
            view.save.active_generation = Some(generation);
            view.finish_save(
                (id, view.grid_table().clone()),
                generation,
                "Saved".into(),
                Ok((
                    write,
                    Ok(bookie_core::TransactionExecResult {
                        rows_affected: vec![1],
                        messages: bookie_core::ServerMessages::default(),
                    }),
                )),
                cx,
            );
            assert!(view.save.busy, "the reload after the save is still running");
            view.start_edit(0, 1, window, cx);
            assert!(view.cell_edit(cx).active.is_none(), "{}", view.status);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, _| assert!(!view.save.busy, "{}", view.status));
}

#[gpui::test]
fn failed_save_and_discard_clear_verification_records(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let check = bookie_gpui::save_check::CellCheck {
        key: vec![("id".into(), bookie_gpui::model::Cell::Int(1))],
        column: "customer".into(),
        value: bookie_gpui::model::Cell::Text("stale".into()),
    };
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.save.checks = vec![check.clone()];
            let generation = view.save.generation;
            view.finish_save(
                (uuid::Uuid::new_v4(), view.grid_table().clone()),
                generation,
                "Saved".into(),
                Err("offline".into()),
                cx,
            );
        });
    });
    view.read_with(cx, |view, _| assert!(view.save.checks.is_empty()));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.save.checks = vec![check];
            view.discard_view_edits(cx);
        });
    });
    view.read_with(cx, |view, _| assert!(view.save.checks.is_empty()));
}

#[gpui::test]
fn paste_into_a_read_only_query_result_does_not_stage_edits(cx: &mut TestAppContext) {
    use bookie_gpui::live::{LiveSession, Origin};

    let path = orders();
    let session = LiveSession::open(&Origin::File(path.to_path_buf())).expect("open SQLite fixture");
    let result = std::sync::Arc::new(
        session
            .run_query("SELECT customer FROM orders", 100)
            .expect("query result"),
    );
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| GridView::with_source(result.clone(), Instant::now(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, cx| assert!(!view.grid(cx).source.editable()));
    cx.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("not editable".into()));
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 0 })
            });
            view.paste_cells(cx);
        });
    });
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).edits.is_empty(), "{}", view.status);
        assert!(view.status.contains("cannot be edited"), "{}", view.status);
    });
}

#[gpui::test]
fn csv_export_uses_the_chosen_separator_null_text_and_header(cx: &mut TestAppContext) {
    use bookie_core::export::CsvDelimiter;
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let directory = std::env::temp_dir().join(format!("bookie-export-csv-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_export_file_bar(cx)));
    set_export_format(&view, cx, bookie_core::export::ResultFormat::Csv);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.export.file.scope = crate::export_file_ui::ExportScope::CurrentPage;
            view.export.file.csv_delimiter = CsvDelimiter::Semicolon;
            view.export.file.csv_header = false;
            if let Some(input) = view.export.file.csv_null.clone() {
                input.update(cx, |input, cx| input.set_content("NULL", cx));
            }
        })
    });
    let options = view.read_with(cx, |view, cx| view.export_csv_options(cx));
    assert_eq!(options.delimiter, CsvDelimiter::Semicolon);
    assert_eq!(options.null_marker.as_deref(), Some("NULL"));
    assert!(!options.null_to_empty && !options.header_row);
    let target = directory.join("page");
    set_export_path(&view, cx, &target);
    cx.update(|_, cx| view.update(cx, |view, cx| view.write_export_file(cx)));
    let csv = directory.join("page.csv");
    let written = read_when_written(&view, cx, &csv, |text| text.lines().count() >= 6);
    let first = written.lines().next().unwrap();
    assert!(
        first.contains(';') && !first.contains(','),
        "rows use the chosen separator: {first}"
    );
    assert!(!first.starts_with("id"), "the header row was left out: {first}");
    std::fs::remove_dir_all(&directory).ok();
}

#[gpui::test]
fn the_import_dialog_offers_a_separator_and_null_text(cx: &mut TestAppContext) {
    use bookie_core::export::CsvDelimiter;
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_import_bar(cx)));
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    for selector in [
        "import-form",
        "import-separator",
        "import-null",
        "import-encoding",
        "import-quote",
        "import-header",
    ] {
        assert!(cx.debug_bounds(selector).is_some(), "{selector} is shown");
    }
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.import.encoding = Some(bookie_core::import::CsvImportEncoding::Windows1252);
            view.import.quote = Some(bookie_core::import::CsvImportQuote::Single);
            view.import.has_header = Some(true);
            view.import.delimiter = Some(CsvDelimiter::Pipe);
            if let Some(input) = view.import.null_input.clone() {
                input.update(cx, |input, cx| input.set_content("NULL", cx));
            }
        })
    });
    let choices = view.read_with(cx, |view, cx| view.import_choices(cx));
    assert_eq!(choices.delimiter, Some(CsvDelimiter::Pipe));
    assert_eq!(choices.null_marker, "NULL");
    assert_eq!(
        choices.encoding,
        Some(bookie_core::import::CsvImportEncoding::Windows1252)
    );
    assert_eq!(choices.quote, Some(bookie_core::import::CsvImportQuote::Single));
    assert_eq!(choices.has_header, Some(true));
    for (file, separator) in [("orders.XLSX", false), ("orders.xls", false), ("orders.csv", true)] {
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                if let Some(input) = view.import.input.clone() {
                    input.update(cx, |input, cx| input.set_content(file, cx));
                }
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
        assert_eq!(cx.debug_bounds("import-separator").is_some(), separator, "{file}");
        assert_eq!(cx.debug_bounds("import-encoding").is_some(), separator, "{file}");
    }
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.live = view.live.as_ref().map(|live| live.with_driver_id("redis"));
            cx.notify();
        })
    });
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.debug_bounds("import-null").is_none(),
        "Redis cannot import null markers"
    );
    assert_eq!(view.read_with(cx, |view, cx| view.import_choices(cx).null_marker), "");
}

#[gpui::test]
fn closing_over_pending_edits_asks_and_escape_keeps_the_window(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text("Changed".into()))
            });
        })
    });
    assert!(!cx.simulate_close(), "pending edits must not close the window silently");
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("close-confirm-dialog").is_some());
    view.read_with(cx, |view, _| assert!(view.close_confirm));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, cx| {
        assert!(!view.close_confirm);
        assert_eq!(view.cell_edit(cx).edits.len(), 1, "keeping the window keeps the edits");
        assert_eq!(view.status, "Kept the window open");
    });
    assert!(cx.debug_bounds("close-confirm-dialog").is_none());
}

#[gpui::test]
fn the_in_app_close_control_asks_before_discarding_edits(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text("Changed".into()))
            });
        })
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.request_window_close(window, cx)));
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.debug_bounds("close-confirm-dialog").is_some(),
        "the in-app Close control must use the same close guard as the window manager"
    );
    view.read_with(cx, |view, cx| {
        assert!(view.close_confirm);
        assert_eq!(
            view.cell_edit(cx).edits.len(),
            1,
            "the edits stay until the user chooses"
        );
    });
}

#[gpui::test]
fn the_in_app_close_control_blocks_while_a_save_is_running(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| view.update(cx, |view, _| view.save.busy = true));
    cx.update(|window, cx| view.update(cx, |view, cx| view.request_window_close(window, cx)));
    view.read_with(cx, |view, _| {
        assert!(!view.close_confirm);
        assert_eq!(
            view.status,
            "A save is running; wait for it to finish before closing the window"
        );
    });
}

#[gpui::test]
fn edits_held_by_another_run_tab_also_ask_before_the_window_closes(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.add_run(None, cx);
            view.update_runs(cx, |runs| {
                runs.slots[0]
                    .edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text("In a run tab".into()));
            });
        })
    });
    view.read_with(cx, |view, cx| assert!(view.cell_edit(cx).edits.is_empty()));
    assert!(!cx.simulate_close(), "edits in a run tab must not be dropped silently");
    view.read_with(cx, |view, _| assert!(view.close_confirm));
}

#[gpui::test]
fn the_import_bar_offers_a_browse_button_for_the_file(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_import_bar(cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("browse-import-file").is_some());
}

#[gpui::test]
fn a_missing_import_file_says_why_inside_the_import_dialog(cx: &mut TestAppContext) {
    let path = orders();
    let directory = TestDirectory::new("missing-import");
    let missing = directory.file("missing.csv");
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_import_bar(cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("import-error").is_none());
    let input = view.read_with(cx, |view, _| view.import.input.clone().expect("import path input"));
    let missing_path = missing.to_string_lossy().into_owned();
    input.update(cx, |input, cx| input.set_content(&missing_path, cx));
    cx.update(|_, cx| view.update(cx, |view, cx| view.review_import(cx)));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("import-error").is_some(),
        "a non-empty path that cannot be read is explained in the dialog"
    );
    view.read_with(cx, |view, _| {
        assert!(
            view.import.error.as_deref().is_some_and(|error| !error.is_empty()),
            "the import error is retained while the form stays open"
        );
        assert!(view.import.open, "a failed review keeps the import form open");
    });
}

fn rows_after_two_conditions(cx: &mut TestAppContext, any: bool) -> u64 {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
            view.open_filter_rule_bar(cx);
            view.filters(cx)
                .rule
                .value
                .clone()
                .expect("value field")
                .update(cx, |input, cx| input.set_content("Ada", cx));
            view.add_filter_condition(cx);
            view.set_condition_column(0, "customer", cx);
            view.filters(cx).rule.extra[0]
                .value
                .clone()
                .update(cx, |input, cx| input.set_content("nobody-has-this-name", cx));
            view.update_filters(cx, |filters| filters.rule.any = any);
            view.run_filter_rule(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, cx| view.grid(cx).source.total())
}

#[gpui::test]
fn a_second_condition_narrows_the_result_when_all_must_match(cx: &mut TestAppContext) {
    assert_eq!(rows_after_two_conditions(cx, false), 0);
}

#[gpui::test]
fn a_second_condition_widens_the_result_when_any_may_match(cx: &mut TestAppContext) {
    assert_eq!(
        rows_after_two_conditions(cx, true),
        2,
        "the two Ada orders match the first condition"
    );
}

#[gpui::test]
fn extra_conditions_are_added_drawn_and_removed(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.simulate_resize(gpui::size(gpui::px(1100.0), gpui::px(900.0)));
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_filter_rule_bar(cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("add-filter-condition").is_some());
    assert!(cx.debug_bounds("filter-condition-0").is_none());
    cx.update(|_, cx| view.update(cx, |view, cx| view.add_filter_condition(cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("filter-condition-0").is_some());
    assert!(
        cx.debug_bounds("Any condition").is_some(),
        "the match switch appears with two conditions"
    );
    cx.update(|_, cx| view.update(cx, |view, cx| view.remove_filter_condition(0, cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("filter-condition-0").is_none());
    assert!(cx.debug_bounds("Any condition").is_none());
}

#[gpui::test]
fn a_rule_value_that_cannot_be_written_safely_still_runs_as_a_result(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
            view.open_filter_rule_bar(cx);
            view.filters(cx)
                .rule
                .value
                .clone()
                .expect("value field")
                .update(cx, |input, cx| input.set_content("A\\da", cx));
            view.run_filter_rule(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.runs(cx).slots.len(), 1, "{}", view.status);
        assert!(view.table_where(view.grid_table(), cx).is_empty());
    });
}

#[gpui::test]
fn the_rule_dialog_puts_its_buttons_in_a_footer_below_every_condition(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.simulate_resize(gpui::size(gpui::px(1100.0), gpui::px(900.0)));
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_filter_rule_bar(cx)));
    cx.update(|_, cx| view.update(cx, |view, cx| view.add_filter_condition(cx)));
    cx.run_until_parked();
    let first = cx.debug_bounds("filter-condition-first").expect("the first condition");
    let second = cx.debug_bounds("filter-condition-0").expect("the second condition");
    let run = cx.debug_bounds("run-filter-rule").expect("the Filter button");
    let cancel = cx.debug_bounds("cancel-filter-rule").expect("the Cancel button");
    assert_eq!(
        first.size.width, second.size.width,
        "every condition row has the same width"
    );
    assert!(run.origin.y > second.origin.y, "Filter is below the last condition");
    assert!(
        run.right() <= second.right(),
        "the Filter button stays inside the dialog with two conditions"
    );
    assert!(
        cancel.origin.x < run.origin.x,
        "Cancel sits left of the primary Filter button"
    );
}

#[gpui::test]
fn the_rule_dialog_counts_its_conditions_and_can_hand_over_to_sql(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.simulate_resize(gpui::size(gpui::px(1100.0), gpui::px(900.0)));
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_filter_rule_bar(cx)));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.rule_header(cx), "Filter by rule · 1 condition")
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.add_filter_condition(cx)));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.rule_header(cx), "Filter by rule · 2 conditions")
    });
    let sql = cx.debug_bounds("rule-use-sql").expect("a table offers SQL as well");
    cx.simulate_click(sql.center(), Default::default());
    cx.run_until_parked();
    view.read_with(cx, |view, cx| assert!(!view.filters(cx).rule.open, "the dialog closes"));
    assert!(
        cx.debug_bounds("server-filter-row").is_some(),
        "the WHERE row takes over"
    );
}

#[gpui::test]
fn a_rule_that_fails_keeps_the_dialog_and_the_typed_conditions(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
            view.open_filter_rule_bar(cx);
            view.filters(cx)
                .rule
                .column
                .clone()
                .expect("column field")
                .update(cx, |input, cx| input.set_content("no_such_column", cx));
            view.filters(cx)
                .rule
                .value
                .clone()
                .expect("value field")
                .update(cx, |input, cx| input.set_content("Ada", cx));
            view.add_filter_condition(cx);
            view.run_filter_rule(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert!(
            view.filters(cx).rule.open,
            "an error leaves the dialog open: {}",
            view.status
        );
        assert_eq!(view.filters(cx).rule.extra.len(), 1, "the typed conditions are kept");
    });
}

#[gpui::test]
fn a_rule_opened_for_one_table_is_not_applied_to_another(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.open_filter_rule_bar(cx);
            view.set_grid_table(bookie_core::TableInfo {
                schema: None,
                name: "a_different_table".into(),
            });
            view.run_filter_rule(cx);
        })
    });
    view.read_with(cx, |view, cx| {
        assert!(!view.filters(cx).rule.open);
        assert_eq!(view.status, "The table changed; open the filter again");
        assert!(view.table_where(view.grid_table(), cx).is_empty());
    });
}

#[gpui::test]
fn sqlite_csv_export_can_leave_type_tags_off(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_export_file_bar(cx)));
    assert!(
        view.read_with(cx, |view, cx| view.export_csv_options(cx))
            .preserve_sqlite_result_types
    );
    cx.update(|_, cx| view.update(cx, |view, _| view.export.file.csv_restore_types = false));
    assert!(
        !view
            .read_with(cx, |view, cx| view.export_csv_options(cx))
            .preserve_sqlite_result_types
    );
}

#[gpui::test]
fn the_csv_type_tag_switch_does_not_change_other_formats(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_export_file_bar(cx)));
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            view.export.file.csv_restore_types = false;
            view.export.file.format = bookie_core::export::ResultFormat::Xlsx;
        })
    });
    assert!(
        view.read_with(cx, |view, cx| view.export_csv_options(cx))
            .preserve_sqlite_result_types
    );
}

#[gpui::test]
fn csv_export_offers_spreadsheet_safe_text_and_plain_numbers(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_export_file_bar(cx)));
    let defaults = view.read_with(cx, |view, cx| view.export_csv_options(cx));
    assert!(defaults.sanitize_formulas && !defaults.spare_plain_numbers);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            view.export.file.csv_safe_text = false;
            view.export.file.csv_plain_numbers = true;
        })
    });
    let changed = view.read_with(cx, |view, cx| view.export_csv_options(cx));
    assert!(!changed.sanitize_formulas && changed.spare_plain_numbers);
}

#[test]
fn a_save_is_in_flight_while_busy() {
    let mut save = crate::save_ui::SaveState::default();
    assert!(!save.in_flight());
    save.busy = true;
    assert!(save.in_flight());
}

#[gpui::test]
fn show_create_on_a_view_shows_the_view_definition(cx: &mut TestAppContext) {
    let path = orders();
    assert!(std::process::Command::new("python3")
        .args(["-c", "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.execute('CREATE VIEW big_orders AS SELECT id, customer FROM orders WHERE total > 10'); c.commit()"])
        .arg(path.as_ref())
        .status()
        .expect("add a view to the private fixture")
        .success());
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_grid_table(TableInfo {
                schema: None,
                name: "big_orders".into(),
            });
            view.show_create_table(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        let text = view
            .structure
            .info
            .as_deref()
            .unwrap_or_else(|| panic!("no panel: {}", view.status));
        assert!(text.starts_with("CREATE VIEW big_orders"), "{text}");
        assert!(text.contains("total > 10"), "{text}");
    });
}

#[gpui::test]
fn a_routine_definition_request_on_an_engine_without_routines_says_so(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let routine = bookie_core::CatalogObject {
        kind: bookie_core::CatalogObjectKind::Routine,
        schema: Some("main".into()),
        name: "total".into(),
        detail: Some("function(a integer)".into()),
    };
    cx.update(|_, cx| view.update(cx, |view, cx| view.show_object_definition(routine.clone(), cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(view.structure.info.is_none());
        assert!(
            view.status.contains("does not provide routine definitions"),
            "{}",
            view.status
        );
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.privacy_mode = true;
            view.show_object_definition(routine, cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Definitions are hidden in privacy mode");
    });
}

#[gpui::test]
fn an_older_panel_reply_cannot_replace_a_newer_one_and_privacy_hides_a_shown_definition(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let older = view.begin_info_request();
            let newer = view.begin_info_request();
            assert!(view.show_info(newer, "definition of b".into(), true));
            assert!(!view.show_info(older, "definition of a".into(), true));
            assert_eq!(view.structure.info.as_deref(), Some("definition of b"));

            view.toggle_privacy(cx);
            assert!(view.privacy_mode);
            assert!(view.structure.info.is_none(), "a shown definition is hidden");
            view.toggle_privacy(cx);

            let summary = view.begin_info_request();
            assert!(view.show_info(summary, "columns".into(), false));
            view.toggle_privacy(cx);
            assert_eq!(
                view.structure.info.as_deref(),
                Some("columns"),
                "a structure summary stays"
            );
        })
    });
}

#[gpui::test]
fn a_trigger_in_the_catalog_shows_its_definition(cx: &mut TestAppContext) {
    let path = orders();
    assert!(std::process::Command::new("python3")
        .args(["-c", "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.execute(\"CREATE TRIGGER stamp_orders AFTER UPDATE ON orders BEGIN SELECT 1; END\"); c.commit()"])
        .arg(path.as_ref())
        .status()
        .expect("add a trigger to the private fixture")
        .success());
    let (view, cx) = saving_view(cx, &path);
    let trigger = bookie_core::CatalogObject {
        kind: bookie_core::CatalogObjectKind::Trigger,
        schema: None,
        name: "stamp_orders".into(),
        detail: Some("on orders".into()),
    };
    cx.update(|_, cx| view.update(cx, |view, cx| view.show_object_definition(trigger, cx)));
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        let text = view
            .structure
            .info
            .as_deref()
            .unwrap_or_else(|| panic!("no panel: {}", view.status));
        assert!(text.starts_with("CREATE TRIGGER stamp_orders"), "{text}");
        assert!(view.structure.info_private, "a definition is hidden by privacy mode");
    });
}
