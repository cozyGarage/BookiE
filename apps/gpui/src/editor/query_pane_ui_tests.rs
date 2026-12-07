use gpui::{Focusable, TestAppContext};
use gpui_kit::test::TestWindowExt as _;
use std::time::{Duration, Instant};

use crate::ui_tests::test_kit::{NARROW, WIDE};

#[gpui::test]
fn saved_snippets_can_be_found_and_inserted_from_the_palette(cx: &mut TestAppContext) {
    let (view, cx) = crate::ui_tests::open(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_snippets = Some(vec![
                bookie_app_services::snippets::Snippet {
                    name: "Count orders".into(),
                    body: "SELECT COUNT(*) FROM orders".into(),
                },
                bookie_app_services::snippets::Snippet {
                    name: "Find customer".into(),
                    body: "SELECT $0 FROM customers".into(),
                },
            ]);
            assert!(
                view.palette_actions(cx)
                    .iter()
                    .any(|action| action.id == "insert-snippet" && action.enabled)
            );
            view.run_palette_id("insert-snippet", window, cx);
            view.palette
                .input
                .update(cx, |input, cx| input.set_content("customer", cx));
            let items = view.picker_items(cx);
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].title, "Find customer");
            view.run_picker(window, cx);
            assert_eq!(view.sql_input(cx).read(cx).value(), "SELECT  FROM customers");
            assert_eq!(view.sql_input(cx).read(cx).selected_range(), 7..7);
        });
    });
}

#[gpui::test]
fn sql_snippets_navigate_and_edit_mirrored_tab_stops(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            cx.notify();
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.insert_sql_snippet("SELECT ${1:id} FROM ${2:table} WHERE ${1} = $0", window, cx);
        });
    });
    cx.update(|window, cx| window.render_frame(cx));
    cx.update(|window, cx| {
        let editor = view.read(cx).sql_input(cx);
        editor.update(cx, |editor, cx| editor.focus(window, cx));
        view.read_with(cx, |view, cx| {
            assert!(view.sql_input(cx).read(cx).focus_handle(cx).is_focused(window));
        });
    });
    view.read_with(cx, |view, cx| {
        let editor = view.sql_input(cx).read(cx);
        let value = editor.value().to_string();
        assert_eq!(&value[editor.selected_range()], "id");
    });
    cx.update(|_, cx| {
        view.read_with(cx, |view, _| {
            assert_eq!(
                view.sql_input(cx).read(cx).value().to_string(),
                "SELECT id FROM table WHERE id = "
            );
        });
    });

    cx.simulate_input("customer_id");
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.sql_input(cx).read(cx).value().to_string(),
            "SELECT customer_id FROM table WHERE customer_id = "
        );
    });
    cx.simulate_keystrokes("tab");
    view.read_with(cx, |view, cx| {
        let editor = view.sql_input(cx).read(cx);
        let value = editor.value().to_string();
        assert_eq!(&value[editor.selected_range()], "table");
    });
    cx.simulate_input("customers");
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.sql_input(cx).read(cx).value().to_string(),
            "SELECT customer_id FROM customers WHERE customer_id = "
        );
    });

    cx.simulate_keystrokes("tab");
    view.read_with(cx, |view, cx| {
        let editor = view.sql_input(cx).read(cx);
        let selection = editor.selected_range();
        assert_eq!(selection.start, selection.end);
        assert_eq!(selection.start, editor.value().to_string().len());
    });
    cx.simulate_keystrokes("shift-tab");
    view.read_with(cx, |view, cx| {
        let editor = view.sql_input(cx).read(cx);
        let value = editor.value().to_string();
        assert_eq!(&value[editor.selected_range()], "customers");
    });
}

fn assert_results_panel_state(
    view: &gpui::Entity<crate::GridView>,
    cx: &mut gpui::VisualTestContext,
    expected_open: bool,
    selected_run: usize,
) {
    view.read_with(cx, |view, cx| {
        assert_eq!(view.panel.open, expected_open);
        assert_eq!(view.runs(cx).active, selected_run);
        assert_eq!(view.runs(cx).slots.len(), 2, "toggling does not rerun SQL");
    });
}

#[gpui::test]
fn a_long_running_batch_is_announced_once_and_remains_stoppable(cx: &mut TestAppContext) {
    let (view, cx) = crate::ui_tests::open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.status = "Running…".into();
            view.track_running_query_from(Instant::now() - Duration::from_secs(31), cx);
        })
    });

    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.status.contains("still running"), "{}", view.status);
        assert!(!view.status.contains("timeout"), "{}", view.status);
        assert!(view.can_stop_query());
        assert_eq!(view.notices.items.len(), 1);
        assert!(view.notices.items[0].text.contains("30 seconds"));
        assert!(!view.notices.items[0].text.contains("passed its"));
        assert_eq!(
            view.notices.items[0].kind,
            crate::notifications::NoticeKind::LongRunning
        );
    });

    cx.executor().advance_clock(Duration::from_secs(2));
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert_eq!(view.notices.items.len(), 1));
}

#[gpui::test]
fn a_long_running_notice_does_not_replace_a_newer_query_status(cx: &mut TestAppContext) {
    let (view, cx) = crate::ui_tests::open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.status = "Running…".into();
            view.track_running_query_from(Instant::now() - Duration::from_secs(31), cx);
            view.status = "Cancellation requested…".into();
        })
    });

    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Cancellation requested…");
        assert_eq!(view.notices.items.len(), 1);
    });
}

#[gpui::test]
fn a_long_running_query_status_stays_with_its_tab(cx: &mut TestAppContext) {
    let (view, cx) = crate::ui_tests::open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.status = "Running…".into();
            view.track_running_query_from(Instant::now() - Duration::from_secs(31), cx);
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));

    view.update(cx, |view, cx| {
        view.tabs.open_settings();
        view.sync_grid_owner(cx);
        cx.notify();
    });
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.status.is_empty(), "the long-running query status stays on Query");
        assert_eq!(view.notices.items.len(), 1, "the long-running notice remains visible");
    });
}

#[gpui::test]
fn the_query_toolbar_says_when_an_operation_outlives_the_read_deadline(cx: &mut TestAppContext) {
    use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};

    assert_eq!(
        crate::editor::query_pane::query_running_status_text(31, true, true),
        "Still running · 31 s"
    );
    assert_eq!(
        crate::editor::query_pane::query_running_status_text(31, true, false),
        "Still running · 31 s"
    );
    assert_eq!(
        crate::editor::query_pane::query_running_status_text(1, false, true),
        "1 s"
    );
    assert_eq!(
        crate::editor::query_pane::query_running_status_text(1, false, false),
        "Running · 1 s"
    );
    let (view, cx) = crate::ui_tests::open(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.run_until_parked();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.panel.running = Some((view.queries.generation, Instant::now() - Duration::from_secs(31)));
            cx.notify();
        })
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find_by_label("Stop").is_some());
    });
    assert!(cx.debug_bounds("query-running-status").is_some());
}

#[gpui::test]
fn hiding_results_cancels_explain_and_drops_its_late_result(cx: &mut TestAppContext) {
    let (view, cx) = crate::ui_tests::open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.begin_background(
                crate::Work::Query,
                cx,
                |_| (),
                |view, ()| view.status = "stale plan".into(),
            );
            view.panel.explaining = true;
            let cancel = view.queries.cancel.clone();
            view.toggle_results(cx);
            assert!(cancel.is_cancelled());
            assert!(!view.panel.explaining);
            assert_eq!(view.status, "Canceled the explain");
            assert!(!view.panel.open);
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert_eq!(view.status, "Canceled the explain"));
}

#[gpui::test]
fn ctrl_j_toggles_results_without_changing_the_selected_result(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::live_ui_tests::open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.add_run(None, cx);
            view.add_run(None, cx);
            view.select_run(0, cx);
            view.panel.open = true;
            view.sql_input(cx).update(cx, |editor, cx| editor.focus(window, cx));
        })
    });

    let selected = view.read_with(cx, |view, cx| view.runs(cx).active);
    cx.simulate_keystrokes("ctrl-j");
    cx.run_until_parked();
    assert_results_panel_state(&view, cx, false, selected);

    cx.update(|window, cx| {
        let focus = view.read(cx).table_focus(cx);
        window.focus(&focus, cx);
    });
    cx.simulate_keystrokes("ctrl-j");
    cx.run_until_parked();
    assert_results_panel_state(&view, cx, true, selected);
}

#[gpui::test]
fn format_rewrites_the_editor_with_the_shared_formatter_and_leaves_empty_text_alone(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::live_ui_tests::open_live(cx);
    let original = "select id, customer from orders where total > 1 order by id";
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value(original, window, cx));
            view.format_query(window, cx);
        })
    });
    let grammar = bookie_app_services::result_editability::grammar_for_driver("sqlite").expect("sqlite grammar");
    let expected = bookie_core::sql_format::format_script(
        original,
        grammar,
        bookie_core::sql_syntax::script::LexicalSettings::default_for(grammar),
    );
    view.read_with(cx, |view, cx| {
        assert_eq!(view.sql_input(cx).read(cx).value().to_string(), expected);
        assert_ne!(expected, original, "the formatter changes this statement");
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("  ", window, cx));
            view.status.clear();
            view.format_query(window, cx);
            assert!(view.status.is_empty(), "blank text is not formatted");
        })
    });
}

#[gpui::test]
fn a_blocked_explain_cannot_cancel_the_query_already_running(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::live_ui_tests::open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT id FROM orders", window, cx));
            view.run_query(cx);
            let query = view.queries.cancel.clone();
            view.save.busy = true;
            view.explain_query(cx);
            assert!(view.status.contains("save is running"));
            view.toggle_results(cx);
            assert!(!query.is_cancelled());
            assert!(!view.panel.explaining);
        });
    });
}

#[gpui::test]
fn replacement_load_does_not_inherit_explain_cancellation(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::live_ui_tests::open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT id FROM orders", window, cx));
            view.explain_query(cx);
            assert!(view.panel.explaining);
            let explain = view.queries.cancel.clone();
            view.run_query(cx);
            let query = view.queries.cancel.clone();
            view.toggle_results(cx);
            assert!(explain.is_cancelled());
            assert!(!query.is_cancelled());
            assert!(!view.panel.explaining);
        });
    });
}

#[gpui::test]
fn selecting_a_result_restores_its_statement_messages(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::live_ui_tests::open_live(cx);
    for sql in ["SELECT 701", "SELECT 802"] {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.sql_input(cx)
                    .update(cx, |input, cx| input.set_value(sql, window, cx));
                view.run_query(cx);
            });
        });
        cx.run_until_parked();
    }
    for (index, expected, other) in [(0, "SELECT 701", "SELECT 802"), (1, "SELECT 802", "SELECT 701")] {
        cx.update(|_, cx| view.update(cx, |view, cx| view.select_run(index, cx)));
        view.read_with(cx, |view, cx| {
            let entries = view.active_result_messages(cx).entries();
            assert!(
                entries.iter().any(|message| message.text.contains(expected)),
                "{entries:?}"
            );
            assert!(
                !entries.iter().any(|message| message.text.contains(other)),
                "{entries:?}"
            );
        });
    }
}

#[gpui::test]
fn selecting_an_older_result_leaves_the_query_running(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::live_ui_tests::open_live(cx);
    let selected = cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.add_run(None, cx);
            view.add_run(None, cx);
            assert_ne!(view.runs(cx).active, 0);
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT 7", window, cx));
            view.run_query(cx);
            view.select_run(0, cx);
            assert_eq!(view.status, view.runs(cx).slots[0].run.label());
            assert!(!view.queries.cancel.is_cancelled());
            view.runs(cx).slots[0].run.number
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        use bookie_gpui::model::Cell;
        let tab = &view.runs(cx).slots[view.runs(cx).active];
        assert_eq!(tab.run.number, selected);
        let latest = view.runs(cx).slots.last().unwrap().source.as_ref().unwrap();
        assert_eq!(latest.row(0), [Cell::Int(7)]);
    });
}

#[gpui::test]
fn a_query_can_show_its_result_after_the_last_older_result_is_closed(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::live_ui_tests::open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.add_run(None, cx);
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT 7", window, cx));
            view.run_query(cx);
            while !view.runs(cx).slots.is_empty() {
                view.close_run(0, cx);
            }
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).source.row(0), [bookie_gpui::model::Cell::Int(7)])
    });
}

#[gpui::test]
fn a_query_finishing_behind_another_result_replaces_the_running_status(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::live_ui_tests::open_live(cx);
    for (sql, failed) in [("SELECT 7", false), ("SELECT nope FROM orders", true)] {
        let running = cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.tabs.open_query();
                view.sync_grid_owner(cx);
                view.add_run(None, cx);
                view.add_run(None, cx);
                view.sql_input(cx)
                    .update(cx, |input, cx| input.set_value(sql, window, cx));
                view.run_query(cx);
                let running = view.status.clone();
                view.select_run(0, cx);
                running
            })
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_ne!(view.status, running, "{sql} left the running status");
            assert!(!view.status.is_empty());
            assert_eq!(view.status.contains("nope"), failed, "{}", view.status);
        });
    }
}

#[gpui::test]
fn a_completed_overdue_query_replaces_its_running_status(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::live_ui_tests::open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.add_run(None, cx);
            view.add_run(None, cx);
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT 7", window, cx));
            view.run_query(cx);
            view.status = "Query is still running after 30 seconds".into();
            view.select_run(0, cx);
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(!view.status.contains("still running"), "{}", view.status);
    });
}

#[gpui::test]
fn the_query_toolbar_keeps_its_tools_in_place_while_a_query_runs(cx: &mut TestAppContext) {
    use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
    let (view, cx) = crate::ui_tests::open(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.run_until_parked();
    for (width, tools) in [(NARROW, "SQL editor tools"), (WIDE, "SQL editor tools")] {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(800.0)));
        let mut positions = Vec::new();
        for (running, selected) in [(false, false), (true, false), (false, true)] {
            cx.update(|window, cx| {
                view.update(cx, |view, cx| {
                    view.panel.running = running.then(|| (view.queries.generation, std::time::Instant::now()));
                    view.sql_input(cx).update(cx, |input, cx| {
                        input.set_value("SELECT 1", window, cx);
                        if selected {
                            input.select_all(window, cx);
                        }
                    });
                    cx.notify();
                })
            });
            cx.run_until_parked();
            positions.push(cx.update(|window, cx| {
                window.render_frame(cx);
                window.find_by_label(tools).bounds().origin.x
            }));
        }
        assert!(
            positions.iter().all(|x| *x == positions[0]),
            "{tools} moved at {width}px: {positions:?}"
        );
    }
}

#[gpui::test]
fn ctrl_f_and_ctrl_h_in_the_editor_search_it_and_leave_the_grid_filter_closed(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::live_ui_tests::open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.update_filters(cx, |filters| filters.filter_visible = false);
            view.sql_input(cx).update(cx, |editor, cx| editor.focus(window, cx));
        })
    });
    for keys in ["ctrl-f", "ctrl-h"] {
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        assert!(
            !view.read_with(cx, |view, cx| view.filters(cx).filter_visible),
            "{keys} must not open the grid filter while the editor has focus"
        );
    }
}

#[gpui::test]
fn external_sql_preserves_the_open_query_until_it_is_closed(cx: &mut TestAppContext) {
    let (view, cx) = crate::ui_tests::open(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.set_sql_text("SELECT 'unsaved'", window, cx);
            view.load_favorite("SELECT 42", window, cx);
            assert_eq!(view.sql_input(cx).read(cx).value(), "SELECT 'unsaved'");
            assert!(view.status.contains("not empty"));
            assert!(!view.open_external_sql("DROP SCHEMA important", window, cx));
            assert_eq!(view.sql_input(cx).read(cx).value(), "SELECT 'unsaved'");
            view.set_sql_text("", window, cx);
            assert!(view.open_external_sql("SELECT 42", window, cx));
            assert_eq!(view.sql_input(cx).read(cx).value(), "SELECT 42");
        });
    });
}
