use gpui::TestAppContext;
use gpui_kit::test::TestWindowExt as _;
use std::time::Duration;

use super::run_target;
use crate::ui_tests::open;

const SCRIPT: &str = "SELECT 1;\nSELECT 2;\nSELECT 3;";

#[test]
fn the_statement_under_the_caret_is_the_one_to_run() {
    assert_eq!(run_target(SCRIPT, "postgres", 3, 3..3).as_deref(), Ok("SELECT 1"));
    assert_eq!(run_target(SCRIPT, "postgres", 14, 14..14).as_deref(), Ok("SELECT 2"));
    let end = SCRIPT.len();
    assert_eq!(run_target(SCRIPT, "postgres", end, end..end).as_deref(), Ok("SELECT 3"));
}

#[test]
fn a_selection_wins_over_the_caret_statement() {
    assert_eq!(run_target(SCRIPT, "postgres", 19, 10..19).as_deref(), Ok("SELECT 2;"));
    assert_eq!(run_target(SCRIPT, "postgres", 3, 7..9).as_deref(), Ok("1;"));
}

#[test]
fn a_blank_selection_or_script_has_nothing_to_run() {
    assert!(run_target("   \n  ", "postgres", 2, 2..2).is_err());
    assert!(run_target("", "postgres", 0, 0..0).is_err());
    assert!(
        run_target(SCRIPT, "postgres", 0, 9..10).is_err(),
        "a selected newline is blank"
    );
}

#[test]
fn an_unterminated_statement_is_refused_rather_than_guessed() {
    let error = run_target("SELECT 'oops", "postgres", 4, 4..4).unwrap_err();
    assert!(error.contains("complete statement"), "{error}");
}

#[test]
fn error_location_uses_server_character_offsets_only_for_unchanged_buffer() {
    let sql = "SELECT 'é';\nSELECT missing";
    let pos = sql.chars().position(|c| c == 'm').unwrap() + 1;
    assert_eq!(super::error_location(sql, sql, pos), Some((1, 7)));
    assert_eq!(super::error_location("changed", sql, pos), None);
    assert_eq!(super::error_location(sql, sql, 0), None);
    assert_eq!(super::error_location(sql, sql, 999), None);
    let emoji_sql = "SELECT '🎉', missing";
    let emoji_pos = emoji_sql.chars().position(|c| c == 'm').unwrap() + 1;
    assert_eq!(super::error_location(emoji_sql, emoji_sql, emoji_pos), Some((0, 12)));
}

#[test]
fn error_token_selects_an_identifier_on_character_boundaries() {
    let sql = "SELECT 🎉, naïve FROM t";
    let pos = sql.chars().position(|c| c == 'n').unwrap() + 1;
    assert_eq!(&sql[super::error_token(sql, pos).unwrap()], "naïve");
    assert_eq!(&sql[super::error_token(sql, pos + 2).unwrap()], "naïve");
    let sql = "SELECT :long_name, value::text";
    assert_eq!(&sql[super::error_token(sql, 8).unwrap()], ":long_name");
    assert_eq!(&sql[super::error_token(sql, 25).unwrap()], ":");
    assert_eq!(&sql[super::error_token(sql, 26).unwrap()], ":");
    assert!(super::error_token(sql, 0).is_none());
}

#[test]
fn source_range_tracks_selection_and_duplicate_caret_statements() {
    let sql = "SELECT 1;\nSELECT 1;";
    let range = super::run_source_range(sql, "postgres", 12, 12..12).unwrap();
    assert_eq!(&sql[range.clone()], "SELECT 1");
    assert_eq!(range.start, 10);
    let range = super::run_source_range("  SELECT x  ", "postgres", 0, 0..12).unwrap();
    assert_eq!(range, 2..10);
    assert!(super::run_source_range("é", "postgres", 0, 1..2).is_none());
}

#[test]
fn transaction_boundaries_are_confirmed_without_matching_literals_or_batches() {
    for (sql, driver) in [
        ("BEGIN", "postgres"),
        ("START TRANSACTION", "mysql"),
        ("BEGIN TRAN", "mssql"),
        ("COMMIT", "sqlite"),
        ("ROLLBACK", "postgres"),
    ] {
        assert!(super::transaction_boundary(sql, driver).is_some(), "{driver}: {sql}");
    }
    for (sql, driver) in [
        ("SELECT 'BEGIN'", "postgres"),
        ("SELECT 1; COMMIT", "postgres"),
        ("UPDATE orders SET status = 'done'", "sqlite"),
    ] {
        assert!(super::transaction_boundary(sql, driver).is_none(), "{driver}: {sql}");
    }
}

#[gpui::test]
fn a_caret_transaction_boundary_waits_for_explicit_confirmation(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx).update(cx, |editor, cx| {
                editor.set_value("BEGIN", window, cx);
                editor.set_cursor_position(gpui_kit::component::input::Position::new(0, 2), window, cx);
            });
            view.run_statement_at_cursor(cx);
        });
    });
    cx.run_until_parked();

    view.read_with(cx, |view, cx| {
        assert!(view.transaction_confirm.is_some());
        assert!(view.panel.running.is_none(), "BEGIN must not run before confirmation");
        assert_eq!(view.top_surface(cx), Some(crate::ui::keys::Surface::TransactionConfirm));
    });
    assert!(cx.debug_bounds("transaction-confirm-dialog").is_some());

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.transaction_confirm.is_none());
        assert!(
            view.panel.running.is_none(),
            "cancelling must not dispatch the statement"
        );
        assert_eq!(view.status, "Transaction command was not run");
    });

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.run_statement_at_cursor(cx);
            cx.notify();
        });
        window.render_frame(cx);
    });
    assert!(cx.debug_bounds("transaction-confirm-dialog").is_some());
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.transaction_confirm.is_none());
        assert!(view.panel.running.is_none());
        assert!(
            view.status.contains("Blocked by policy")
                && view.status.contains("Use Begin transaction in the editor toolbar"),
            "confirmation dispatches through PolicyGuard without bypassing its transaction-session refusal: {}",
            view.status
        );
        assert_eq!(
            view.active_result_messages(cx).entries().len(),
            1,
            "the refusal is recorded in query output"
        );
    });
}

#[gpui::test]
fn a_selected_lone_transaction_boundary_also_waits_for_confirmation(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx).update(cx, |editor, cx| {
                editor.set_value("SELECT 1;\nCOMMIT;", window, cx);
                editor.set_selected_range(10..16, cx);
                assert_eq!(editor.selected_value().as_ref(), "COMMIT");
            });
            view.run_at_cursor(cx);
        });
    });
    cx.run_until_parked();

    view.read_with(cx, |view, _| {
        assert!(
            view.transaction_confirm.is_some(),
            "a selected COMMIT must be confirmed"
        );
        assert!(view.panel.running.is_none(), "COMMIT must not run before confirmation");
    });
}

#[gpui::test]
fn the_run_button_names_and_runs_the_unfocused_selection_in_both_layouts(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;

    let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
    cx.simulate_keystrokes("ctrl-t");
    for width in [760.0, 1500.0] {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(800.0)));
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.sql_input(cx).update(cx, |editor, cx| {
                    editor.set_value("SELECT 1;\nCOMMIT;", window, cx);
                    editor.set_selected_range(10..16, cx);
                });
                window.focus(&view.table_focus(cx), cx);
                assert!(!view.sql_input(cx).read(cx).has_selection_focus(window, cx));
            });
            window.render_frame(cx);
        });
        let run = cx.update(|window, _| {
            window
                .try_find_by_label("Run selection")
                .expect("the primary action names its scope")
                .bounds()
        });
        cx.simulate_click(run.center(), Default::default());
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            let pending = view
                .transaction_confirm
                .as_ref()
                .expect("selected COMMIT needs confirmation");
            assert_eq!(pending.sql, "COMMIT");
            assert!(view.panel.running.is_none());
        });
        cx.update(|_, cx| view.update(cx, |view, cx| view.cancel_transaction_boundary(cx)));
    }
}

#[gpui::test]
fn clicking_a_statement_marker_uses_the_normal_transaction_confirmation_path(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx).update(cx, |editor, cx| {
                editor.set_value("BEGIN;\nSELECT 2;", window, cx);
            });
        });
    });
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.sql_mark_revision(cx).statement_ranges().len(), 2)
    });
    cx.update(|window, cx| window.render_frame(cx));

    let marker = cx
        .debug_bounds("run-statement-marker-0")
        .expect("the first statement has a gutter marker");
    cx.simulate_click(marker.center(), Default::default());
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.transaction_confirm.is_some());
        assert!(
            view.panel.running.is_none(),
            "clicking a marker must not bypass confirmation"
        );
        assert_eq!(view.sql_input(cx).read(cx).cursor_position().line, 0);
    });
}

#[gpui::test]
fn statement_marker_is_centred_on_its_editor_line(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx).update(cx, |editor, cx| {
                editor.set_value("SELECT 1;\nSELECT 2;", window, cx);
            });
        });
    });
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    let marker = cx.debug_bounds("run-statement-marker-0").expect("marker");
    let (text, line_height) = view.read_with(cx, |view, cx| {
        let editor = view.sql_input(cx).read(cx);
        (
            editor.text_bounds().expect("text bounds"),
            editor.line_height().expect("line height"),
        )
    });
    let line_centre = text.origin.y + line_height / 2.0;
    assert!(
        (marker.center().y - line_centre).abs() < gpui::px(1.5),
        "marker centre {:?} vs first line centre {:?}",
        marker.center().y,
        line_centre
    );
    assert!(
        marker.right() + gpui::px(bookie_gpui::theme::size::GUTTER_MARKER_WIDTH) <= text.origin.x,
        "the marker {:?} stays left of the gutter bar and the text at {:?}",
        marker,
        text.origin.x
    );
}

#[gpui::test]
fn statement_marker_controls_stay_near_the_viewport(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx).update(cx, |editor, cx| {
                editor.set_value("SELECT 1;\n".repeat(500), window, cx);
                editor.set_selected_range(0..0, cx);
            });
        });
        window.render_frame(cx);
    });
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, cx| {
        assert_eq!(view.sql_mark_revision(cx).statement_ranges().len(), 500);
    });
    assert!(cx.debug_bounds("run-statement-marker-0").is_some());
    assert!(cx.debug_bounds("run-statement-marker-499").is_none());
}

#[test]
fn mapped_error_stays_inside_submitted_statement_and_unchanged_snapshot() {
    let editor = "SELECT 1;\nSELECT missing;\nSELECT later";
    let source = (editor.to_string(), 10..24);
    let (location, token) = super::mapped_error_location(editor, "SELECT missing", 8, Some(&source)).unwrap();
    assert_eq!(location, (1, 7));
    assert_eq!(&editor[token], "missing");
    assert!(super::mapped_error_location(editor, "SELECT missing", 15, Some(&source)).is_none());
    assert!(super::mapped_error_location("changed", "SELECT missing", 8, Some(&source)).is_none());
    let mismatched = (editor.to_string(), 0..8);
    assert!(super::mapped_error_location(editor, "SELECT missing", 8, Some(&mismatched)).is_none());
    let invalid = (editor.to_string(), 1..usize::MAX);
    assert!(super::mapped_error_location(editor, "SELECT missing", 8, Some(&invalid)).is_none());
}

#[test]
fn rewritten_parameter_error_maps_to_second_line_in_editor() {
    let editor = "SELECT :long_name,\n       missing FROM people";
    let parsed = bookie_core::extract_named_parameters(editor, "postgres");
    let server_position = parsed.sql.chars().position(|c| c == 'm').unwrap() + 1;
    let byte = parsed.source_byte_for_position(editor, server_position).unwrap();
    let original_position = editor[..byte].chars().count() + 1;
    let (location, token) = super::mapped_error_location(editor, editor, original_position, None).unwrap();
    assert_eq!(location, (1, 7));
    assert_eq!(&editor[token], "missing");
    assert!(super::mapped_error_location("changed", editor, original_position, None).is_none());
}

#[gpui::test]
fn error_mapping_selects_multiline_identifier_in_editor(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|window, cx| {
        let editor = view.read(cx).sql_input(cx);
        let sql = "SELECT 1;\nSELECT missing FROM t";
        let source = (sql.to_string(), 10..31);
        let (location, token) =
            crate::run_cursor_ui::mapped_error_location(sql, "SELECT missing FROM t", 8, Some(&source)).unwrap();
        editor.update(cx, |editor, cx| {
            editor.set_value(sql, window, cx);
            editor.set_cursor_position(
                gpui_kit::component::input::Position::new(location.0, location.1),
                window,
                cx,
            );
            editor.set_selected_range(token, cx);
            assert_eq!(editor.selected_value().as_ref(), "missing");
        });
    });
}

#[gpui::test]
fn clicking_go_to_error_selects_the_second_line_token(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let sql = "SELECT 1;\nSELECT missing FROM t";
            view.sql_input(cx)
                .update(cx, |editor, cx| editor.set_value(sql, window, cx));
            view.update_runs(cx, |runs| {
                let slot = &mut runs.slots[runs.active];
                slot.messages
                    .push(bookie_gpui::messages::MessageKind::Error, "missing column");
                let id = slot.messages.entries().last().unwrap().id;
                slot.error_location = Some((sql.into(), 18, id, None));
            });
            view.panel.view = bookie_gpui::shell::ResultView::Messages;
            view.panel.open = true;
            cx.notify();
        });
    });
    cx.run_until_parked();
    let bounds = cx.debug_bounds("go-to-query-error").expect("error action is visible");
    cx.simulate_click(bounds.center(), Default::default());
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.sql_input(cx).read(cx).selected_value().as_ref(), "missing")
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx).update(cx, |editor, cx| {
                editor.set_value("SELECT 1;\nSELECT x FROM t", window, cx)
            });
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.panel.view, bookie_gpui::shell::ResultView::Messages);
    });
    assert!(cx.debug_bounds("go-to-query-error").is_none());
}

#[gpui::test]
fn database_error_diagnostic_carries_the_token_and_clears_after_edit(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let sql = "SELECT missing FROM t";
            view.sql_input(cx)
                .update(cx, |editor, cx| editor.set_value(sql, window, cx));
            view.panel.error_location = Some((sql.into(), 8, 0, None));
            view.show_sql_diagnostic("Unknown column".into(), cx);
        });
    });
    view.read_with(cx, |view, cx| {
        let editor = view.sql_input(cx).read(cx);
        let diagnostic = editor.diagnostics().unwrap().iter().next().unwrap();
        assert_eq!(diagnostic.diagnostic.message, "Unknown column");
        assert_eq!(&editor.value().as_ref()[diagnostic.range.clone()], "missing");
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx).update(cx, |editor, cx| editor.focus(window, cx))
        });
    });
    cx.simulate_input(" ");
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let editor = view.sql_input(cx).read(cx);
        assert_ne!(editor.value().as_ref(), "SELECT missing FROM t");
        assert!(editor.diagnostics().unwrap().is_empty());
    });
}

#[gpui::test]
fn read_only_parse_failure_underlines_the_unrecognized_token(cx: &mut TestAppContext) {
    use crate::ui_tests::test_kit::until_with_context;

    let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
    let sql = "SELECCT id FROM orders";
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx)
                .update(cx, |editor, cx| editor.set_value(sql, window, cx));
        });
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.run_query(cx)));
    until_with_context(&view, cx, "the parse failure", |view, cx| {
        view.panel.running.is_none() && view.runs(cx).slots.last().is_some_and(|slot| slot.failure.is_some())
    });
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, cx| {
        let editor = view.sql_input(cx).read(cx);
        let diagnostic = editor.diagnostics().unwrap().iter().next().expect("parse diagnostic");
        assert_eq!(
            diagnostic.diagnostic.message,
            "Could not parse the statement near `SELECCT` (check it for a typo)"
        );
        assert_eq!(&editor.value().as_ref()[diagnostic.range.clone()], "SELECCT");
    });
}

#[gpui::test]
fn privacy_projects_the_editor_diagnostic_when_the_mode_changes(cx: &mut TestAppContext) {
    let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.run_until_parked();
    let raw = "private-db.example refused the query";
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let sql = "SELECT missing FROM t";
            view.sql_input(cx)
                .update(cx, |editor, cx| editor.set_value(sql, window, cx));
            view.panel.error_location = Some((sql.into(), 8, 0, None));
            view.show_sql_diagnostic(raw.into(), cx);
        });
    });
    for expected in [raw, "Database error details hidden", raw] {
        view.read_with(cx, |view, cx| {
            let diagnostic = view
                .sql_input(cx)
                .read(cx)
                .diagnostics()
                .unwrap()
                .iter()
                .next()
                .unwrap();
            assert_eq!(diagnostic.diagnostic.message, expected);
        });
        view.update(cx, |view, cx| view.toggle_privacy(cx));
        cx.run_until_parked();
    }
}

#[gpui::test]
fn privacy_hides_retained_activity_rows_and_preserves_normal_query_rows(cx: &mut TestAppContext) {
    use crate::ui_tests::test_kit::until_with_context;

    let (view, cx, _orders) = crate::ui_tests::live_ui_tests::open_live(cx);
    let activity = "SELECT 'private-db.example:56789' AS endpoint";
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            assert!(view.open_external_sql(activity, window, cx));
            view.search.sql_file.activity_sql = Some(activity.into());
            view.run_query(cx);
        });
    });
    until_with_context(&view, cx, "activity fixture result", |view, cx| {
        view.runs(cx).slots.len() == 1 && view.panel.running.is_none()
    });
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("grid-frame").is_some());

    view.update(cx, |view, cx| view.toggle_privacy(cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("activity-result-hidden").is_some());
    assert!(cx.debug_bounds("grid-frame").is_none());
    view.read_with(cx, |view, cx| assert_eq!(view.runs(cx).slots[0].run.rows, 1));

    view.update(cx, |view, cx| view.run_sql("SELECT id FROM orders".into(), cx));
    until_with_context(&view, cx, "ordinary query result", |view, cx| {
        view.runs(cx).slots.len() == 2 && view.panel.running.is_none()
    });
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("grid-frame").is_some());
    assert!(cx.debug_bounds("activity-result-hidden").is_none());

    view.update(cx, |view, cx| {
        view.activate_run(0, cx);
        view.toggle_privacy(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("grid-frame").is_some());
}
