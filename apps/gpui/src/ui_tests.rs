use std::time::Instant;

use bookie_gpui::model::Cell;
use gpui::{TestAppContext, VisualTestContext};

use bookie_results::grid_cursor::Cursor;

use crate::palette_state::PaletteMode;
use crate::text_input;
use crate::ui_tests::test_kit::{MEDIUM, NARROW, WIDE, add_rooted_grid};
use crate::ui_theme::ThemeExt;
use crate::{GridView, Work};

mod accessibility_tree_tests;
mod failed_runs;
mod full_value_editor;
pub(crate) mod icon_tooltip_tests;
pub(crate) mod live_ui_tests;
pub(crate) mod overlay_ui_tests;
mod render_invalidation_tests;
mod screenshots;
mod scripted_race_tests;
mod state_isolation_tests;
pub(crate) mod status_bar_tests;
pub(crate) mod streamed_grid_tests;
pub(crate) mod table_tab_tests;
pub(crate) mod test_config;
pub(crate) mod test_kit;
mod themes;
pub(crate) mod window_identity_tests;

#[gpui::test]
fn reopened_table_ignores_an_older_field_load(cx: &mut TestAppContext) {
    use crate::sidebar_state::FieldState;
    use bookie_gpui::shell::table_info;

    let (view, cx) = open(cx);
    view.update(cx, |view, _| {
        let table = table_info("orders");
        let old = std::sync::Arc::new(());
        let current = std::sync::Arc::new(());
        view.sidebar
            .fields
            .push((table.clone(), FieldState::Loading(old.clone())));
        view.sidebar.fields.clear();
        view.sidebar
            .fields
            .push((table.clone(), FieldState::Loading(current.clone())));
        assert!(!view.sidebar.finish_field_load(&table, &old, Err("stale".into())));
        assert!(view.sidebar.finish_field_load(&table, &current, Ok(Vec::new())));
        assert!(!view.sidebar.finish_field_load(&table, &old, Err("stale".into())));
        assert!(matches!(view.sidebar.fields[0].1, FieldState::Loaded(_)));
    });
}

#[gpui::test]
fn reopened_catalog_ignores_the_previous_load(cx: &mut TestAppContext) {
    use crate::sidebar_state::ObjectState;
    use bookie_core::CatalogObjectKind;

    let (view, cx) = open(cx);
    view.update(cx, |view, _| {
        let old = std::sync::Arc::new(());
        let current = std::sync::Arc::new(());
        let other = std::sync::Arc::new(());
        view.sidebar
            .catalog
            .push((CatalogObjectKind::Sequence, ObjectState::Loading(old.clone())));
        view.sidebar.catalog.clear();
        view.sidebar
            .catalog
            .push((CatalogObjectKind::Sequence, ObjectState::Loading(current.clone())));
        view.sidebar
            .catalog
            .push((CatalogObjectKind::Role, ObjectState::Loading(other.clone())));
        assert!(
            !view
                .sidebar
                .finish_catalog_load(CatalogObjectKind::Sequence, &old, Err("stale".into()))
        );
        assert!(
            view.sidebar
                .finish_catalog_load(CatalogObjectKind::Role, &other, Ok(Vec::new()))
        );
        assert!(
            view.sidebar
                .finish_catalog_load(CatalogObjectKind::Sequence, &current, Ok(Vec::new()))
        );
        assert!(
            !view
                .sidebar
                .finish_catalog_load(CatalogObjectKind::Sequence, &old, Err("stale".into()))
        );
        assert!(matches!(view.sidebar.catalog[0].1, ObjectState::Loaded(_)));
    });
}

#[gpui::test]
fn a_disconnected_launch_shows_no_sample_data_or_fake_query_result(cx: &mut TestAppContext) {
    let (view, cx) = add_rooted_grid(cx, |window, cx| GridView::new_home(Instant::now(), window, cx));
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        assert!(matches!(view.tabs.current(), bookie_gpui::shell::Tab::Home));
        assert!(view.catalog.tables.is_empty());
        assert_eq!(view.grid(cx).source.total(), 0);
        assert!(view.runs(cx).slots.is_empty());
        view.run_sql("SELECT 1".into(), cx);
        assert!(view.runs(cx).slots.is_empty());
        assert!(view.status.contains("Connect"));
    });
    cx.run_until_parked();
}

#[gpui::test]
fn the_grid_footer_owns_row_counts_and_paging(cx: &mut TestAppContext) {
    let (_view, cx) = open(cx);
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("page-summary").is_some(),
        "row count is visible in the pager"
    );
    assert!(
        cx.debug_bounds("status-page").is_none(),
        "page size is not repeated in the footer"
    );
    assert!(
        cx.debug_bounds("page-size").is_some(),
        "the pager carries the page size"
    );
}

#[gpui::test]
fn paging_options_change_the_page_size_and_keep_the_visible_row(cx: &mut TestAppContext) {
    use gpui_kit::test::{TestQueryExt, TestWindowExt};

    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        view.update_grid(cx, |grid| grid.pager.next());
        cx.notify();
    });
    cx.run_until_parked();
    let options = cx.debug_bounds("page-size").expect("paging options are visible");
    cx.simulate_click(options.center(), Default::default());
    cx.run_until_parked();
    let choice = cx
        .update(|window, cx| {
            window.render_frame(cx);
            window
                .try_find_by_label("1,000 rows per page")
                .map(|node| node.bounds())
        })
        .expect("the menu offers a smaller page size");
    cx.simulate_click(choice.center(), Default::default());
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).pager.rows(), 1_000);
        assert_eq!(view.grid(cx).pager.range().0, 5_001);
    });
}

pub(crate) fn open(cx: &mut TestAppContext) -> (gpui::Entity<GridView>, &mut VisualTestContext) {
    cx.update(text_input::bind_keys);
    let (view, cx) = add_rooted_grid(cx, |window, cx| GridView::new(150_000, Instant::now(), window, cx));
    cx.update(|window, cx| {
        let focus = view.read(cx).table_focus(cx);
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    (view, cx)
}

#[gpui::test]
fn find_scope_and_grid_controls_fit_at_default_and_compact_widths(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_filters(cx, |filters| filters.filter_visible = true);
            cx.notify();
        })
    });
    for width in [1100.0, 720.0] {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(800.0)));
        cx.run_until_parked();
        let field = cx.debug_bounds("grid-find-field").expect("Find field is rendered");
        assert!(field.size.width >= gpui::px(160.0), "Find scope must fit at {width}px");
        assert!(
            field.origin.x >= gpui::px(0.0) && field.origin.x + field.size.width <= gpui::px(width),
            "Find field should remain visible without horizontal scrolling at {width}px"
        );
        let previous = cx
            .debug_bounds("find-prev")
            .expect("previous match control is rendered");
        assert!(
            field.origin.x + field.size.width <= previous.origin.x,
            "Find field should not overlap its navigation control at {width}px"
        );
        let pager = cx.debug_bounds("grid-pager").expect("pager is rendered");
        let actions = cx.debug_bounds("grid-actions").expect("actions are rendered");
        let grid = cx.debug_bounds("grid-table-viewport").expect("grid is rendered");
        let filter = cx.debug_bounds("loaded-row-filter").expect("loaded filter is rendered");
        assert!(actions.bottom() <= filter.top());
        assert!(filter.bottom() <= grid.top());
        assert!(grid.bottom() <= pager.top());
        assert!(pager.right() <= gpui::px(width));
    }
}

#[gpui::test]
fn a_valid_edit_is_applied_to_the_typed_cell_and_marked(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_edit(2, 3, window, cx)));
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("2026-02-03");
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.cell_edit(cx).edits.get(&(2, 3)),
            Some(&Cell::Date("2026-02-03".parse().unwrap()))
        );
        assert!(view.cell_edit(cx).active.is_none());
        assert!(view.status.contains("edited in this view only"));
    });
}

pub(crate) fn table_cell_id(row: usize, col: usize) -> gpui::ElementId {
    gpui::ElementId::from(("table-cell", ((row as u64) << 32) | col as u64))
}

#[gpui::test]
fn a_staged_edit_tints_its_cell_and_shows_the_pending_marker_until_discarded(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    let (view, cx) = open(cx);
    assert!(cx.debug_bounds("pending-edits-marker").is_none());
    assert!(cx.debug_bounds("edited-cell").is_none());
    let strip = cx.debug_bounds("grid-actions").expect("the grid strip is drawn");
    let first_cell = cx.update(|window, _| window.find(table_cell_id(0, 0)).bounds());
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_edit(2, 3, window, cx)));
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("2026-02-03");
    cx.simulate_keystrokes("enter");
    let marker = cx
        .debug_bounds("pending-edits-marker")
        .expect("the strip offers the count and Discard");
    assert!(
        marker.top() >= strip.top() && marker.bottom() <= strip.bottom(),
        "the marker sits in the grid strip"
    );
    assert_eq!(
        cx.update(|window, _| window.find(table_cell_id(0, 0)).bounds()).top(),
        first_cell.top(),
        "the grid does not move down"
    );
    assert!(cx.debug_bounds("edited-cell").is_some(), "the changed cell is tinted");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.discard_view_edits(cx);
            cx.notify();
        })
    });
    assert!(cx.debug_bounds("pending-edits-marker").is_none());
    assert!(cx.debug_bounds("edited-cell").is_none());
}

#[gpui::test]
fn the_query_toolbar_connection_chip_opens_the_connection_status(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.run_until_parked();
    let chip = cx
        .debug_bounds("query-connection-chip")
        .expect("the connection chip is drawn in the query toolbar");
    cx.simulate_click(chip.center(), Default::default());
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "No active database connection");
    });
}

#[gpui::test]
fn query_controls_and_result_views_fit_at_narrow_widths_in_both_themes(cx: &mut TestAppContext) {
    use gpui_kit::test::{TestQueryExt, TestWindowExt};

    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-t ctrl-enter");
    cx.run_until_parked();
    for dark in [false, true] {
        if dark {
            cx.simulate_keystrokes("ctrl-shift-p");
            cx.simulate_input("dark theme");
            cx.simulate_keystrokes("enter");
            cx.run_until_parked();
        }
        for (width, compact, sidebar_open) in [(NARROW, true, false), (MEDIUM, true, true), (WIDE, false, true)] {
            cx.update(|_, cx| {
                view.update(cx, |view, cx| {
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
            let results = cx.debug_bounds("results-header").expect("result header is visible");
            let toolbar_ids: &[&str] = if compact {
                &[
                    "run-statement",
                    "query-run-options",
                    "sql-editor-tools",
                    "query-file-menu",
                    "query-context-menu",
                ]
            } else {
                &[
                    "run-statement",
                    "run-query",
                    "sql-editor-tools",
                    "query-file-menu",
                    "query-connection-chip",
                ]
            };
            for id in toolbar_ids {
                let label = match *id {
                    "query-run-options" => "Run options",
                    "sql-editor-tools" => "SQL editor tools",
                    "query-file-menu" => "Open or save SQL files, export results or import a file",
                    "query-context-menu" => "Connection and database context",
                    _ => id,
                };
                let control = cx
                    .debug_bounds(id)
                    .or_else(|| cx.update(|window, _| window.try_find_by_label(label).map(|node| node.bounds())))
                    .unwrap_or_else(|| panic!("{id} at {width}px remains visible"));
                assert!(
                    control.origin.x >= toolbar.origin.x
                        && control.origin.x + control.size.width <= toolbar.origin.x + toolbar.size.width,
                    "{id} at {width}px"
                );
            }
            let result_ids: &[&str] = if compact {
                &["result-view-menu", "toggle-results"]
            } else {
                &["Table data", "Summary", "Messages", "toggle-results"]
            };
            for id in result_ids {
                let label = if *id == "result-view-menu" { "Result view" } else { id };
                let control = cx
                    .debug_bounds(id)
                    .or_else(|| cx.update(|window, _| window.try_find_by_label(label).map(|node| node.bounds())))
                    .unwrap_or_else(|| panic!("{id} at {width}px remains visible"));
                assert!(
                    control.origin.x >= results.origin.x
                        && control.origin.x + control.size.width <= results.origin.x + results.size.width,
                    "{id} at {width}px"
                );
            }
            if compact && !dark && width == 900.0 {
                view.update(cx, |view, cx| {
                    view.panel.running = Some((view.queries.generation, Instant::now()));
                    cx.notify();
                });
                cx.run_until_parked();
                let stop = cx.debug_bounds("stop-query").expect("Stop stays visible during a run");
                assert!(
                    stop.origin.x >= toolbar.origin.x
                        && stop.origin.x + stop.size.width <= toolbar.origin.x + toolbar.size.width
                );
                view.update(cx, |view, cx| {
                    view.panel.running = None;
                    cx.notify();
                });
                cx.run_until_parked();
                let options = cx
                    .debug_bounds("query-run-options")
                    .or_else(|| {
                        cx.update(|window, _| window.try_find_by_label("Run options").map(|node| node.bounds()))
                    })
                    .expect("run options are visible");
                cx.simulate_click(options.center(), Default::default());
                cx.run_until_parked();
                let run_items = cx.update(|window, cx| {
                    window.render_frame(cx);
                    ["Run selection", "Run statement", "Run all"].map(|label| window.try_find_by_label(label).is_some())
                });
                assert_eq!(run_items, [true, true, true]);
                cx.simulate_keystrokes("escape");
                let views = cx
                    .debug_bounds("result-view-menu")
                    .or_else(|| {
                        cx.update(|window, _| window.try_find_by_label("Result view").map(|node| node.bounds()))
                    })
                    .expect("view menu is visible");
                cx.simulate_click(views.center(), Default::default());
                cx.run_until_parked();
                let view_items = cx.update(|window, cx| {
                    window.render_frame(cx);
                    ["Table data", "Summary", "Messages"]
                        .map(|label| window.try_find_by_label(label).map(|item| item.checked() == Some(true)))
                });
                assert_eq!(view_items, [Some(true), Some(false), Some(false)]);
                cx.simulate_keystrokes("escape");
            }
        }
    }
}

#[gpui::test]
fn undo_and_redo_step_through_the_staged_edits_of_a_cell(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let edit = |cx: &mut gpui::VisualTestContext, text: &str| {
        cx.update(|window, cx| view.update(cx, |view, cx| view.start_edit(2, 3, window, cx)));
        cx.simulate_keystrokes("ctrl-a");
        cx.simulate_input(text);
        cx.simulate_keystrokes("enter");
    };
    let date = |text: &str| Some(Cell::Date(text.parse().unwrap()));
    edit(cx, "2026-02-03");
    edit(cx, "2026-03-04");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cell_edit(cx).edits.get(&(2, 3)).cloned(), date("2026-03-04"))
    });

    cx.simulate_keystrokes("ctrl-z");
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.cell_edit(cx).edits.get(&(2, 3)).cloned(),
            date("2026-02-03"),
            "back to the first edit"
        );
        assert_eq!(view.status, "Undid an edit");
    });
    cx.simulate_keystrokes("ctrl-z");
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).edits.is_empty(), "back to the original value")
    });
    cx.simulate_keystrokes("ctrl-z");
    view.read_with(cx, |view, _| assert_eq!(view.status, "Nothing to undo"));

    cx.simulate_keystrokes("ctrl-y ctrl-y");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cell_edit(cx).edits.get(&(2, 3)).cloned(), date("2026-03-04"))
    });
    cx.simulate_keystrokes("ctrl-y");
    view.read_with(cx, |view, _| assert_eq!(view.status, "Nothing to redo"));

    edit(cx, "2026-05-06");
    cx.simulate_keystrokes("ctrl-y");
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Nothing to redo", "a new edit drops the redo history");
    });
}

#[gpui::test]
fn closing_a_run_forgets_the_undo_history_so_redo_cannot_stage_an_edit_in_another_grid(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.add_run(None, cx);
        })
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_edit(2, 3, window, cx)));
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("2026-02-03");
    cx.simulate_keystrokes("enter");
    cx.simulate_keystrokes("ctrl-z");
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).edits.is_empty());
        assert_eq!(view.cell_edit(cx).redo.len(), 1, "the undone edit waits to be redone");
    });

    cx.update(|_, cx| view.update(cx, |view, cx| view.close_run(1, cx)));
    view.read_with(cx, |view, cx| {
        assert_eq!(view.runs(cx).slots.len(), 1, "the active run closed: {}", view.status)
    });
    cx.simulate_keystrokes("ctrl-y");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.status, "Nothing to redo", "the old grid's history is gone");
        assert!(
            view.cell_edit(cx).edits.is_empty(),
            "no value from the closed result was staged"
        );
    });
}

#[gpui::test]
fn a_staged_table_edit_and_its_undo_survive_a_visit_to_the_query_grid(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let changed = Cell::Text("staged in the table".into());
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            assert!(!view.grid_is_query);
            let table = view.tabs.active;
            view.record_edit((1, 1), changed.clone(), cx);
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            assert!(view.grid_is_query);
            assert!(view.cell_edit(cx).edits.is_empty() && view.cell_edit(cx).undo.is_empty());
            view.tabs.active = table;
            view.sync_grid_owner(cx);
            assert!(!view.grid_is_query);
            assert_eq!(view.cell_edit(cx).edits.get(&(1, 1)), Some(&changed));
            assert_eq!(view.cell_edit(cx).undo.len(), 1, "the table keeps its undo history");
            view.undo_edit(cx);
            assert!(view.cell_edit(cx).edits.is_empty());
        })
    });
}

#[gpui::test]
fn a_table_loaded_behind_the_query_grid_starts_with_its_own_undo_history(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        view.record_edit((0, 1), Cell::Text("X".into()), cx);
        view.undo_edit(cx);
        assert!(view.cell_edit(cx).edits.is_empty());
        assert_eq!(view.cell_edit(cx).redo.len(), 1);
        view.tabs.open_query();
        view.sync_grid_owner(cx);
        let other = bookie_gpui::shell::table_info("other_table");
        let source = view.shown_table_pane(cx).read(cx).view.source.clone();
        assert!(view.cache_loaded_table(other.clone(), source, cx));
        let table = &view.table_pane_for(&other).unwrap().read(cx).cell_edit;
        assert!(
            table.undo.is_empty() && table.redo.is_empty(),
            "the new table starts with no history"
        );
        assert_eq!(
            view.shown_table_pane(cx).read(cx).cell_edit.redo.len(),
            1,
            "the first table keeps its own history"
        );
    });
}

#[gpui::test]
fn query_and_table_edits_stay_in_their_own_grid(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let table_value = Cell::Text("table value".into());
    let query_value = Cell::Text("query value".into());
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let table = view.tabs.active;
            view.record_edit((1, 1), table_value.clone(), cx);
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.add_run(None, cx);
            view.record_edit((2, 1), query_value.clone(), cx);
            let query = &view.query_pane(cx).read(cx).cell_edit;
            assert_eq!(query.edits.len(), 1);
            assert_eq!(query.edits.get(&(2, 1)), Some(&query_value));
            assert_eq!(query.undo.len(), 1);
            let staged = &view.shown_table_pane(cx).read(cx).cell_edit;
            assert_eq!(staged.edits.len(), 1);
            assert_eq!(staged.edits.get(&(1, 1)), Some(&table_value));
            assert_eq!(staged.undo.len(), 1);

            view.undo_edit(cx);
            assert!(view.cell_edit(cx).edits.is_empty(), "undo only touches the query grid");
            assert_eq!(
                view.shown_table_pane(cx).read(cx).cell_edit.edits.get(&(1, 1)),
                Some(&table_value)
            );

            view.tabs.active = table;
            view.sync_grid_owner(cx);
            assert_eq!(view.cell_edit(cx).edits.len(), 1);
            assert_eq!(view.cell_edit(cx).edits.get(&(1, 1)), Some(&table_value));
        })
    });
}

#[gpui::test]
fn returning_an_edited_cell_to_its_original_value_clears_the_pending_change(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let original = view.grid(cx).source.row(1)[1].clone();
            let changed = Cell::Text("a different value".into());
            view.record_edit((1, 1), changed.clone(), cx);
            view.record_edit((1, 1), original, cx);
            assert!(view.cell_edit(cx).edits.is_empty());
            view.undo_edit(cx);
            assert_eq!(view.cell_edit(cx).edits.get(&(1, 1)), Some(&changed));
            view.redo_edit(cx);
            assert!(view.cell_edit(cx).edits.is_empty());
        })
    });
}

#[gpui::test]
fn the_undo_history_is_bounded_by_count_and_by_size(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            for n in 0..300 {
                view.record_edit((1, 1), Cell::Text(format!("edit {n}")), cx);
            }
        })
    });
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.cell_edit(cx).undo.len(),
            200,
            "only the latest 200 edits can be undone"
        );
        assert_eq!(
            view.cell_edit(cx).edits.get(&(1, 1)),
            Some(&Cell::Text("edit 299".into())),
            "trimming the history never changes the staged value"
        );
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.reset_edit_history(cx);
            for _ in 0..3 {
                view.record_edit((2, 1), Cell::Text("x".repeat(3 * 1024 * 1024)), cx);
            }
        })
    });
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.cell_edit(cx).undo.len(),
            1,
            "large values cannot pile up: only the latest edit is kept"
        );
    });
}

#[gpui::test]
fn confirming_an_untouched_null_cell_keeps_it_null(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let row = view
        .read_with(cx, |view, cx| {
            (0..12).find(|row| matches!(view.cell_at(*row, 2, cx), Cell::Null))
        })
        .expect("the synthetic data has a NULL state");
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_edit(row, 2, window, cx)));
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, cx| {
        assert!(
            view.cell_edit(cx).edits.is_empty(),
            "Enter on an untouched NULL staged an edit"
        );
        assert!(view.cell_edit(cx).active.is_none());
    });
}

#[test]
fn editing_a_cell_does_not_write_its_value_to_process_output() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "ui_tests::a_valid_edit_is_applied_to_the_typed_cell_and_marked",
            "--nocapture",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("2026-02-03"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("2026-02-03"));
}

#[gpui::test]
fn opening_a_query_reveals_its_tab_in_an_overflowing_workspace(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            for index in 0..15 {
                view.tabs
                    .open_table(&bookie_gpui::shell::table_info(&format!("table_{index}")));
            }
            cx.notify();
        });
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-t");
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.tabs.current(), &bookie_gpui::shell::Tab::Query);
        assert!(view.tab_scroll.offset().x < gpui::px(0.0));
    });
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("open home");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.tabs.current(), &bookie_gpui::shell::Tab::Home);
        assert_eq!(view.tab_scroll.offset().x, gpui::px(0.0));
    });
}

#[gpui::test]
fn an_invalid_edit_is_refused_and_keeps_the_editor_open(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_edit(2, 3, window, cx)));
    cx.simulate_keystrokes("ctrl-a");
    cx.simulate_input("2026-99-99");
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).edits.is_empty());
        assert!(view.cell_edit(cx).active.is_some());
        assert_eq!(view.status, "Not applied: not a date");
    });
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).active.is_none() && view.cell_edit(cx).edits.is_empty())
    });
}

#[gpui::test]
fn the_undecodable_cell_cannot_be_edited(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_edit(10, 3, window, cx)));
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).active.is_none());
        assert_eq!(view.status, "This cell cannot be edited");
    });
}

#[gpui::test]
fn the_find_field_takes_typed_text_and_enter_runs_the_search(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|window, cx| {
        let handle = view.read(cx).filters(cx).find.read(cx).focus_handle_for_tests();
        window.focus(&handle, cx);
    });
    cx.simulate_input("sample 149999");
    cx.simulate_keystrokes("enter");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.filters(cx).find.read(cx).content(), "sample 149999");
        assert_eq!(view.filters(cx).cursor.matches, vec![149_999]);
    });
}

#[gpui::test]
fn changing_find_text_discards_a_pending_search_result(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.filters(cx)
                .find
                .clone()
                .update(cx, |input, cx| input.set_content("Sample 7", cx));
            view.run_find(true, cx);
        });
    });
    let cancel = view.read_with(cx, |view, _| view.scans.cancel.clone());
    view.update(cx, |view, cx| {
        view.filters(cx)
            .find
            .clone()
            .update(cx, |input, cx| input.set_content("new search", cx))
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(cancel.is_cancelled());
    view.read_with(cx, |view, cx| assert!(view.filters(cx).cursor.matches.is_empty()));
}

#[gpui::test]
fn a_find_started_on_one_grid_never_lands_on_the_other(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let find = view.filters(cx).find.clone();
            find.update(cx, |input, cx| input.set_content("Sample 7", cx));
            view.run_find(true, cx);
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            assert!(view.grid_is_query);
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(
            view.filters(cx).cursor.matches.is_empty(),
            "the query grid got the table matches"
        );
        assert!(view.shown_table_pane(cx).read(cx).filters.cursor.matches.is_empty());
        assert_eq!(
            view.shown_table_pane(cx).read(cx).filters.find.read(cx).content(),
            "Sample 7"
        );
    });
}

fn flag() -> (std::rc::Rc<std::cell::Cell<bool>>, std::rc::Rc<std::cell::Cell<bool>>) {
    let flag = std::rc::Rc::new(std::cell::Cell::new(false));
    (flag.clone(), flag)
}

#[gpui::test]
fn starting_a_find_does_not_discard_a_pending_load(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let (applied, mark) = flag();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.begin_background(Work::Load, cx, |_| (), move |_, ()| mark.set(true));
            view.filters(cx)
                .find
                .clone()
                .update(cx, |input, cx| input.set_content("Sample 7", cx));
            view.run_find(true, cx);
            assert!(!view.loads.cancel.is_cancelled(), "a find must not cancel the load");
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(applied.get(), "the load result was dropped by a find");
}

#[gpui::test]
fn applying_a_filter_does_not_discard_a_pending_load(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let (applied, mark) = flag();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.begin_background(Work::Load, cx, |_| (), move |_, ()| mark.set(true));
            view.filters(cx)
                .filter
                .clone()
                .update(cx, |input, cx| input.set_content("label contains 7", cx));
            view.apply_filter(cx);
            assert!(!view.loads.cancel.is_cancelled(), "a filter must not cancel the load");
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(applied.get(), "the load result was dropped by a filter");
}

#[gpui::test]
fn clearing_a_filter_clears_its_expression_and_restores_all_rows(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        view.filters(cx)
            .filter
            .clone()
            .update(cx, |input, cx| input.set_content("label contains 7", cx));
        view.apply_filter(cx);
    });
    cx.run_until_parked();

    view.update(cx, |view, cx| view.clear_filter(cx));
    cx.run_until_parked();

    view.read_with(cx, |view, cx| {
        assert!(view.filters(cx).filter.read(cx).content().is_empty());
        assert!(matches!(view.grid(cx).mode, crate::Mode::All));
        assert!(view.status.is_empty());
    });
}

#[gpui::test]
fn switching_grid_owner_does_not_cancel_a_pending_table_load(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let (applied, mark) = flag();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.begin_background(Work::Load, cx, |_| (), move |_, ()| mark.set(true));
            let cancel = view.loads.cancel.clone();
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            assert!(
                !cancel.is_cancelled(),
                "switching grids must leave the table load running"
            );
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(applied.get(), "the table load result was dropped after switching grids");
}

#[gpui::test]
fn a_query_result_survives_switching_home_and_back(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let (applied, mark) = flag();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.begin_background(Work::Query, cx, |_| (), move |_, ()| mark.set(true));
            let query = view.queries.cancel.clone();
            view.tabs.open_home();
            view.sync_grid_owner(cx);
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            assert!(!query.is_cancelled(), "switching tabs must leave the query running");
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(applied.get(), "the query result was dropped after switching tabs");
}

#[gpui::test]
fn starting_a_tool_does_not_discard_a_pending_query(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let (applied, mark) = flag();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.begin_background(Work::Query, cx, |_| (), move |_, ()| mark.set(true));
            let query = view.queries.cancel.clone();
            view.begin_background(Work::Tool(crate::ToolKind::Tcp), cx, |_| (), |_, ()| {});
            assert!(!query.is_cancelled(), "a tool task must not cancel a query");
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(applied.get(), "the query result was dropped by a tool task");
}

#[gpui::test]
fn independent_tools_finish_and_replacing_one_cancels_only_its_own_work(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let (old_applied, old_mark) = flag();
    let (new_applied, new_mark) = flag();
    let (other_applied, other_mark) = flag();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.begin_background(
                Work::Tool(crate::ToolKind::Tcp),
                cx,
                |_| (),
                move |_, ()| old_mark.set(true),
            );
            let old = view.tool_jobs.get(&crate::ToolKind::Tcp).unwrap().cancel.clone();
            view.begin_background(
                Work::Tool(crate::ToolKind::Kafka),
                cx,
                |_| (),
                move |_, ()| other_mark.set(true),
            );
            let other = view.tool_jobs.get(&crate::ToolKind::Kafka).unwrap().cancel.clone();
            view.begin_background(
                Work::Tool(crate::ToolKind::Tcp),
                cx,
                |_| (),
                move |_, ()| new_mark.set(true),
            );
            assert!(old.is_cancelled());
            assert!(!other.is_cancelled());
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(!old_applied.get());
    assert!(new_applied.get());
    assert!(other_applied.get());
}

#[gpui::test]
fn invalidating_background_cancels_every_tool_kind(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let (applied, mark) = flag();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.begin_background(
                Work::Tool(crate::ToolKind::Tcp),
                cx,
                |_| (),
                move |_, ()| mark.set(true),
            );
            view.begin_background(Work::Tool(crate::ToolKind::Kafka), cx, |_| (), |_, ()| {});
            let tcp = view.tool_jobs.get(&crate::ToolKind::Tcp).unwrap().cancel.clone();
            let kafka = view.tool_jobs.get(&crate::ToolKind::Kafka).unwrap().cancel.clone();
            view.invalidate_background();
            assert!(tcp.is_cancelled());
            assert!(kafka.is_cancelled());
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(!applied.get());
}

#[gpui::test]
fn starting_a_tool_does_not_discard_a_pending_table_load(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let (applied, mark) = flag();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.begin_background(Work::Load, cx, |_| (), move |_, ()| mark.set(true));
            let load = view.loads.cancel.clone();
            view.begin_background(Work::Tool(crate::ToolKind::Tcp), cx, |_| (), |_, ()| {});
            assert!(!load.is_cancelled(), "a tool task must not cancel a table load");
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(applied.get(), "the table load result was dropped by a tool task");
}

#[gpui::test]
fn starting_a_table_load_does_not_discard_a_pending_tool(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let (applied, mark) = flag();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.begin_background(
                Work::Tool(crate::ToolKind::Tcp),
                cx,
                |_| (),
                move |_, ()| mark.set(true),
            );
            let tool = view.tool_jobs.get(&crate::ToolKind::Tcp).unwrap().cancel.clone();
            view.begin_background(Work::Load, cx, |_| (), |_, ()| {});
            assert!(!tool.is_cancelled(), "a table load must not cancel a tool task");
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(applied.get(), "the tool result was dropped by a table load");
}

#[gpui::test]
fn starting_a_load_discards_a_pending_scan(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let (applied, mark) = flag();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.begin_background(Work::Scan, cx, |_| (), move |_, ()| mark.set(true));
            let scan = view.scans.cancel.clone();
            view.begin_background(Work::Load, cx, |_| (), |_, ()| {});
            assert!(scan.is_cancelled(), "a scan of the old data must be cancelled");
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(!applied.get(), "a scan result for replaced data was applied");
}

#[gpui::test]
fn changing_filter_text_discards_a_pending_filter(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.filters(cx)
                .filter
                .clone()
                .update(cx, |input, cx| input.set_content("label contains 7", cx));
            view.apply_filter(cx);
        });
    });
    let cancel = view.read_with(cx, |view, _| view.scans.cancel.clone());
    view.update(cx, |view, cx| {
        view.filters(cx)
            .filter
            .clone()
            .update(cx, |input, cx| input.set_content("label contains 8", cx))
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(cancel.is_cancelled());
    view.read_with(cx, |view, cx| {
        assert!(matches!(view.grid(cx).mode, crate::Mode::All));
        assert_ne!(view.status, "Filtering…");
    });
}

#[gpui::test]
fn applying_an_empty_loaded_row_filter_is_a_no_op(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        view.update_filters(cx, |filters| filters.filter_visible = true);
        cx.notify();
    });
    cx.run_until_parked();

    for text in ["", "   "] {
        view.update(cx, |view, cx| {
            view.filters(cx)
                .filter
                .clone()
                .update(cx, |input, cx| input.set_content(text, cx));
        });
        cx.run_until_parked();
        let previous_status = view.read_with(cx, |view, _| view.status.clone());
        let apply = cx.debug_bounds("apply").expect("Apply button is visible");
        cx.simulate_click(apply.center(), Default::default());
        cx.run_until_parked();

        view.read_with(cx, |view, cx| {
            assert_eq!(view.status, previous_status);
            assert!(matches!(view.grid(cx).mode, crate::Mode::All));
        });
    }
}

#[gpui::test]
fn the_arrow_keys_move_the_active_cell_and_space_selects_its_row(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("down down right");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).cell_cursor, Some(Cursor { row: 2, column: 1 }));
        assert_eq!(view.status, "Row 3, label");
    });
    cx.simulate_keystrokes("space");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).selection.map(|s| s.count()), Some(1))
    });
    cx.simulate_keystrokes("shift-down shift-down");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).cell_cursor, Some(Cursor { row: 4, column: 1 }));
        assert_eq!(view.grid(cx).selection.map(|s| s.count()), Some(3));
        assert_eq!(view.grid(cx).selection.map(|s| s.anchor), Some(2));
        assert_eq!(view.grid(cx).selection.map(|s| s.focus), Some(4));
        assert_eq!(view.status, "3 rows selected");
    });
}

#[gpui::test]
fn shift_arrow_seeds_a_range_from_the_active_cell(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("down down");
    view.read_with(cx, |view, cx| {
        assert!(view.grid(cx).selection.is_none());
        assert_eq!(view.grid(cx).cell_cursor, Some(Cursor { row: 2, column: 0 }));
    });
    cx.simulate_keystrokes("shift-down");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).cell_cursor, Some(Cursor { row: 3, column: 0 }));
        assert_eq!(view.grid(cx).selection.map(|s| s.count()), Some(2));
        assert_eq!(view.grid(cx).selection.map(|s| s.anchor), Some(2));
        assert_eq!(view.grid(cx).selection.map(|s| s.focus), Some(3));
    });
}

#[gpui::test]
fn an_arrow_past_the_page_edge_takes_the_neighbouring_page(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.place_cursor(Some(Cursor { row: 4_998, column: 3 }), cx);
            assert!(!view.cross_page_edge("down", cx), "not the last row yet");
            view.place_cursor(Some(Cursor { row: 4_999, column: 3 }), cx);
            assert!(view.cross_page_edge("down", cx));
            assert_eq!(view.grid(cx).pager.page(), 1);
            assert_eq!(view.grid(cx).cell_cursor, Some(Cursor { row: 0, column: 3 }));
            assert!(view.cross_page_edge("up", cx));
            assert_eq!(view.grid(cx).pager.page(), 0);
            assert_eq!(view.grid(cx).cell_cursor, Some(Cursor { row: 4_999, column: 3 }));
            assert!(!view.cross_page_edge("left", cx));
        })
    });
}

#[gpui::test]
fn paging_keeps_the_active_cell_visible_and_updates_its_status(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        view.set_mode(
            crate::Mode::Filtered {
                kept: std::sync::Arc::new((0..100_001).collect()),
            },
            cx,
        );
        view.place_cursor(Some(Cursor { row: 4_999, column: 1 }), cx);
    });
    for _ in 0..20 {
        let next = cx.debug_bounds("next").expect("next page control is rendered");
        cx.simulate_click(next.center(), Default::default());
        cx.run_until_parked();
    }

    view.read_with(cx, |view, cx| {
        let cursor = Cursor { row: 0, column: 1 };
        assert_eq!(view.grid(cx).pager.page(), 20);
        assert_eq!(view.grid(cx).cell_cursor, Some(cursor));
        assert_eq!(view.status, cursor.label(&view.column_names(cx), view.base(cx)));
    });
}

#[gpui::test]
fn resizing_pages_keeps_an_active_cell_on_the_same_source_row(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        assert!(view.next_page(cx));
        view.place_cursor(Some(Cursor { row: 100, column: 1 }), cx);
    });
    let previous_status = view.read_with(cx, |view, _| view.status.clone());

    view.update(cx, |view, cx| view.resize_pages(20_000, cx));

    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).pager.page(), 0);
        assert_eq!(view.grid(cx).cell_cursor, Some(Cursor { row: 5_100, column: 1 }));
        assert_eq!(view.status, previous_status);
    });
}

#[gpui::test]
fn append_page_updates_do_not_rebase_a_continuous_grid_cursor(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        assert!(view.next_page(cx));
        view.continuous = true;
        view.place_cursor(Some(Cursor { row: 5_100, column: 1 }), cx);
        let status = view.status.clone();

        view.toggle_append_pages(cx);

        assert_eq!(view.grid(cx).cell_cursor, Some(Cursor { row: 5_100, column: 1 }));
        assert_eq!(view.status, status);
    });
}

#[gpui::test]
fn the_cursor_crosses_to_the_next_page_and_back(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-end");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).cell_cursor, Some(Cursor { row: 4_999, column: 3 }));
        assert_eq!(view.grid(cx).pager.page(), 0);
    });
    cx.simulate_keystrokes("down");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).pager.page(), 1);
        assert_eq!(view.grid(cx).cell_cursor, Some(Cursor { row: 0, column: 3 }));
    });
    cx.simulate_keystrokes("up");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).pager.page(), 0);
        assert_eq!(view.grid(cx).cell_cursor, Some(Cursor { row: 4_999, column: 3 }));
    });
}

#[gpui::test]
fn enter_on_the_active_cell_opens_the_editor_and_an_uneditable_cell_says_so(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("down right enter");
    view.read_with(cx, |view, cx| {
        let editing = view
            .cell_edit(cx)
            .active
            .as_ref()
            .expect("the label cell opens its editor");
        assert_eq!((editing.row, editing.column), (1, 1));
    });
    cx.simulate_keystrokes("escape");
    cx.simulate_keystrokes("home enter");
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).active.is_none());
        assert_eq!(view.status, "This cell cannot be edited");
    });
}

#[gpui::test]
fn the_palette_filters_runs_and_closes_on_escape(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-shift-p");
    view.read_with(cx, |view, _| assert!(view.palette.open));
    cx.simulate_input("last page");
    view.read_with(cx, |view, cx| {
        let labels: Vec<_> = view
            .palette_shown(cx)
            .into_iter()
            .map(|index| view.palette_actions(cx)[index].label.clone())
            .collect();
        assert_eq!(labels, ["Go to last page"]);
    });
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, cx| {
        assert!(!view.palette.open);
        assert_eq!(view.grid(cx).pager.page(), 29);
    });
    cx.simulate_keystrokes("ctrl-shift-p escape");
    view.read_with(cx, |view, _| assert!(!view.palette.open));
}

#[gpui::test]
fn a_command_run_from_the_palette_opens_first_next_time_with_matched_letters(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("last page");
    cx.simulate_keystrokes("enter");
    cx.simulate_keystrokes("ctrl-shift-p");
    view.read_with(cx, |view, cx| {
        let first = view
            .palette_shown(cx)
            .first()
            .map(|index| view.palette_actions(cx)[*index].id);
        assert_eq!(first, Some("last"));
    });
    cx.simulate_input("lpg");
    cx.run_until_parked();
    assert!(cx.debug_bounds("palette-command-label-0").is_some());
}

#[gpui::test]
fn modified_home_and_end_select_text_in_the_palette_input(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("sample");
    cx.simulate_keystrokes("shift-home");
    cx.simulate_input("start");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.palette.input.read(cx).content(), "start");
    });

    cx.update(|_, cx| {
        let input = view.read(cx).palette.input.clone();
        input.update(cx, |input, cx| input.set_content("sample", cx));
    });
    cx.simulate_keystrokes("ctrl-a left shift-end");
    cx.simulate_input("end");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.palette.input.read(cx).content(), "end");
    });
}

#[gpui::test]
fn the_quick_switcher_lists_tables_filters_them_and_opens_the_chosen_one(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-p");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.palette.input.read(cx).placeholder(), "Go to a table or favorite");
        assert!(view.palette.open && view.palette.mode == PaletteMode::Tables);
        assert_eq!(view.picker_items(cx).len(), view.catalog.tables.len());
    });
    cx.simulate_input("cust");
    view.read_with(cx, |view, cx| {
        let titles: Vec<_> = view.picker_items(cx).into_iter().map(|item| item.title).collect();
        assert_eq!(titles, ["customers"]);
    });
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, _| {
        assert!(!view.palette.open && view.palette.mode == PaletteMode::Commands);
        let customers = bookie_gpui::shell::table_info("customers");
        assert_eq!(*view.tabs.current(), bookie_gpui::shell::Tab::Table(customers));
    });
    cx.simulate_keystrokes("ctrl-shift-p");
    view.read_with(cx, |view, _| {
        assert!(
            view.palette.open && view.palette.mode == PaletteMode::Commands,
            "the command palette is separate"
        );
    });
}

#[gpui::test]
fn the_quick_switcher_shows_the_cached_column_match_reason(cx: &mut TestAppContext) {
    let (view, cx, _orders) = live_ui_tests::open_live(cx);
    let (live, table) = view.read_with(cx, |view, _| {
        (view.live.clone().expect("live session"), view.grid_table().clone())
    });
    live.table_columns(&table).expect("load the fixture columns");

    cx.simulate_keystrokes("ctrl-p");
    cx.simulate_input("paid");
    view.read_with(cx, |view, cx| {
        let items = view.picker_items(cx);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "orders");
        assert_eq!(items[0].subtitle, "Column: paid");
    });
}

#[gpui::test]
fn the_quick_switcher_shows_the_table_comment_match_reason(cx: &mut TestAppContext) {
    let (view, cx, _orders) = live_ui_tests::open_live(cx);
    view.update(cx, |view, _| {
        let table = view.grid_table();
        view.table_sizes = bookie_app_services::table_sizes::SizeIndex::new(vec![bookie_core::TableSize {
            schema: table.schema.clone(),
            name: table.name.clone(),
            bytes: 0,
            estimated_rows: None,
            comment: Some("Seven-year retention policy".into()),
        }]);
    });

    cx.simulate_keystrokes("ctrl-p");
    cx.simulate_input("retention");
    view.read_with(cx, |view, cx| {
        let items = view.picker_items(cx);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "orders");
        assert_eq!(items[0].subtitle, "Table comment");
    });
}

#[gpui::test]
fn the_quick_switcher_lists_favorites_first_and_opens_one_in_the_editor(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            view.favorites.list = vec![bookie_app_services::favorites::Favorite {
                id: uuid::Uuid::new_v4(),
                name: "Big orders".into(),
                sql: "SELECT * FROM orders WHERE total > 100".into(),
            }];
        })
    });
    cx.simulate_keystrokes("ctrl-p");
    view.read_with(cx, |view, cx| {
        let rows: Vec<_> = view
            .picker_items(cx)
            .into_iter()
            .map(|item| (item.title, item.subtitle))
            .collect();
        assert_eq!(rows[0], ("Big orders".to_string(), "Favorite".to_string()));
        assert_eq!(rows.len(), 1 + view.catalog.tables.len());
    });
    cx.simulate_input("big");
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, cx| {
        assert_eq!(*view.tabs.current(), bookie_gpui::shell::Tab::Query);
        assert_eq!(
            view.sql_input(cx).read(cx).value(),
            "SELECT * FROM orders WHERE total > 100"
        );
    });
}

#[gpui::test]
fn go_to_column_in_the_columns_menu_opens_the_column_picker(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(800.0)));
    cx.run_until_parked();
    use gpui_kit::test::TestQueryExt as _;
    let button = cx.update(|window, _| window.find_by_label("Columns").bounds());
    cx.simulate_click(button.center(), Default::default());
    cx.run_until_parked();
    let jump = cx.update(|window, _| window.find_by_label("Jump to column…").bounds());
    cx.simulate_click(jump.center(), Default::default());
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.palette.open && view.palette.mode == PaletteMode::Columns);
    });
}

#[gpui::test]
fn the_columns_button_appears_when_columns_are_hidden_and_restores_them(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(800.0)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("show-hidden-columns").is_none());
    cx.update(|window, cx| view.update(cx, |view, cx| view.hide_column(1, "label", window, cx)));
    cx.run_until_parked();
    let button = cx
        .debug_bounds("show-hidden-columns")
        .expect("hiding a column shows the Columns button");
    cx.simulate_click(button.center(), Default::default());
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("show-hidden-columns").is_none(),
        "every column is visible again"
    );
}

#[gpui::test]
fn jump_to_column_lists_the_columns_and_moves_the_cursor_to_the_chosen_one(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("down down");
    cx.simulate_keystrokes("ctrl-shift-j");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.palette.mode, PaletteMode::Columns);
        assert_eq!(view.picker_items(cx).len(), view.grid(cx).source.columns().len());
    });
    cx.simulate_input("lab");
    view.read_with(cx, |view, cx| {
        let titles: Vec<_> = view.picker_items(cx).into_iter().map(|item| item.title).collect();
        assert_eq!(titles, ["label"]);
    });
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.palette.mode, PaletteMode::Commands);
        let cursor = view.grid(cx).cell_cursor.expect("the cursor stays on a cell");
        assert_eq!((cursor.row, cursor.column), (2, 1), "same row, the label column");
    });
}

#[gpui::test]
fn reveal_in_sidebar_opens_the_sidebar_clears_the_search_and_expands_the_tables_schema(cx: &mut TestAppContext) {
    use bookie_results::sidebar_tree::{NodeKind, build_nodes};
    let (view, cx) = open(cx);
    let table = bookie_core::TableInfo {
        schema: Some("app".into()),
        name: "customers".into(),
    };
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let other = bookie_core::TableInfo {
                schema: Some("other".into()),
                name: "orders".into(),
            };
            view.catalog.tables = vec![table.clone(), other];
            let nodes = build_nodes(&view.catalog.tables, &[]);
            let schema = nodes
                .iter()
                .find(|node| node.kind == NodeKind::Schema && node.schema.as_deref() == Some("app"))
                .expect("the app schema node");
            view.sidebar.collapsed_schemas.toggle(&schema.key);
            view.sidebar.open = false;
            view.sidebar.search.update(cx, |input, cx| input.set_content("zzz", cx));
            view.tabs.open_table(&table);
            view.open_table_named(&table, window, cx);
        })
    });
    cx.simulate_keystrokes("ctrl-shift-l");
    view.read_with(cx, |view, cx| {
        assert!(view.sidebar.open, "the sidebar opens");
        assert_eq!(view.sidebar.search.read(cx).content(), "", "the search is cleared");
        assert!(
            view.sidebar.collapsed_schemas.keys().is_empty(),
            "the schema is expanded"
        );
        assert_eq!(view.status, "Revealed app.customers in the sidebar");
    });
}

#[gpui::test]
fn ctrl_digits_go_to_the_tab_at_that_strip_position(cx: &mut TestAppContext) {
    use bookie_gpui::shell::Tab;
    let (view, cx) = open(cx);
    view.update(cx, |view, _| {
        view.tabs.items = vec![Tab::Home, Tab::Query, Tab::History, Tab::Settings];
        view.tabs.active = 1;
    });
    cx.simulate_keystrokes("ctrl-2");
    view.read_with(cx, |view, _| assert_eq!(*view.tabs.current(), Tab::History));
    cx.simulate_keystrokes("ctrl-9");
    view.read_with(cx, |view, _| assert_eq!(*view.tabs.current(), Tab::Settings));
    cx.simulate_keystrokes("ctrl-1");
    view.read_with(cx, |view, _| assert_eq!(*view.tabs.current(), Tab::Query));
    cx.simulate_keystrokes("ctrl-5");
    view.read_with(cx, |view, _| {
        assert_eq!(*view.tabs.current(), Tab::Query);
        assert_eq!(view.status, "There is no tab 5");
    });
}

#[gpui::test]
fn the_shortcut_list_shows_every_command_with_its_keys_and_runs_the_chosen_one(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("f1");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.palette.mode, PaletteMode::Shortcuts);
        assert_eq!(view.picker_items(cx).len(), bookie_gpui::keymap::Command::ALL.len());
    });
    cx.simulate_input("column");
    view.read_with(cx, |view, cx| {
        let rows: Vec<_> = view
            .picker_items(cx)
            .into_iter()
            .map(|item| (item.title, item.subtitle))
            .collect();
        assert_eq!(rows, [("Jump to column…".to_string(), "Ctrl+Shift+J".to_string())]);
    });
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, _| {
        assert_eq!(view.palette.mode, PaletteMode::Columns, "the chosen command ran");
    });
}

#[gpui::test]
fn a_long_sidebar_scrolls_and_reveal_brings_the_open_table_into_view(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let tables: Vec<_> = (0..80)
        .map(|n| bookie_gpui::shell::table_info(&format!("t{n:02}")))
        .collect();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.catalog.tables = tables.clone();
            view.sidebar.open = true;
            view.tabs.open_table(&tables[70]);
            view.open_table_named(&tables[70], window, cx);
            cx.notify();
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.sidebar.scroll.is_scrollable(), "the tree overflows and can scroll");
    });
    assert!(cx.debug_bounds("sidebar-row-0").is_some(), "the first row is drawn");
    assert!(
        cx.debug_bounds("sidebar-guide-1").is_some(),
        "nested rows draw an indent guide for each open parent"
    );
    assert!(
        cx.debug_bounds("sidebar-row-72").is_none(),
        "rows below the fold are not built"
    );
    cx.simulate_keystrokes("ctrl-shift-l");
    cx.run_until_parked();
    assert!(cx.debug_bounds("sidebar-row-72").is_some(), "row 72 (t70) is revealed");
}

#[gpui::test]
fn a_narrow_sidebar_keeps_the_connection_row_inside_its_resize_boundary(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        view.sidebar.open = true;
        view.sidebar.width = 280.0;
        view.sidebar.connection_open = true;
        view.catalog.connection = "postgres · Long acceptance fixture connection title".into();
        cx.notify();
    });
    cx.run_until_parked();

    let row = cx.debug_bounds("sidebar-row-0").expect("connection row is rendered");
    let resize = cx.debug_bounds("sidebar-resize").expect("sidebar divider is rendered");
    assert!(
        row.right() <= resize.origin.x,
        "connection row should not extend under the sidebar divider: row={row:?}, resize={resize:?}"
    );
}

#[gpui::test]
fn favorites_are_saved_from_the_editor_listed_loaded_and_deleted(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let file = std::env::temp_dir().join(format!("bookie-gpui-favorites-{}.json", uuid::Uuid::new_v4()));
    let settle = |cx: &mut gpui::VisualTestContext| {
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
    };
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.favorites.path = Some(file.clone());
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT 1", window, cx));
        })
    });
    cx.simulate_keystrokes("ctrl-d");
    settle(cx);
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Saved favorite \u{201c}SELECT 1\u{201d}");
        assert_eq!(view.favorites.list.len(), 1);
        assert!(
            view.notices
                .items
                .iter()
                .any(|notice| notice.kind == crate::notifications::NoticeKind::Success && notice.text == view.status)
        );
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("", window, cx));
        })
    });
    cx.simulate_keystrokes("ctrl-shift-b");
    settle(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.palette.mode, PaletteMode::Favorites);
        let titles: Vec<_> = view.picker_items(cx).into_iter().map(|item| item.title).collect();
        assert_eq!(titles, ["SELECT 1"]);
    });
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.sql_input(cx).read(cx).value(),
            "SELECT 1",
            "the favorite fills the editor"
        );
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.run_palette_id("delete-favorite", window, cx)));
    settle(cx);
    view.read_with(cx, |view, _| assert_eq!(view.palette.mode, PaletteMode::DeleteFavorite));
    cx.simulate_keystrokes("enter");
    settle(cx);
    view.read_with(cx, |view, _| {
        assert!(view.favorites.list.is_empty(), "the favorite is gone");
        assert!(view.status.starts_with("Deleted favorite"), "{}", view.status);
        assert!(
            view.notices
                .items
                .iter()
                .any(|notice| notice.kind == crate::notifications::NoticeKind::Success && notice.text == view.status)
        );
    });
    std::fs::remove_file(&file).ok();
}

#[gpui::test]
fn favorite_storage_failures_are_reported_in_notifications(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let directory = tempfile::tempdir().unwrap();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.favorites.path = Some(directory.path().to_path_buf());
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT 1", window, cx));
            view.save_favorite(cx);
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.notices.items.iter().any(|notice| {
            notice.kind == crate::notifications::NoticeKind::Error && notice.text.contains("save the favorite")
        }));
    });
}

#[gpui::test]
fn the_palette_hides_actions_that_do_not_apply_and_arrows_pick_the_next_one(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-shift-p");
    view.read_with(cx, |view, cx| {
        let ids: Vec<_> = view
            .palette_shown(cx)
            .into_iter()
            .map(|index| view.palette_actions(cx)[index].id)
            .collect();
        assert!(!ids.contains(&"clear-filter") && !ids.contains(&"copy"));
        assert!(ids.contains(&"edit"));
        assert!(ids.contains(&"last"));
    });
    cx.simulate_keystrokes("down");
    view.read_with(cx, |view, _| assert_eq!(view.palette.index, 1));
    cx.simulate_keystrokes("up up");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.palette.index, view.palette_shown(cx).len() - 1)
    });
}

#[gpui::test]
fn the_palette_switches_between_the_light_and_dark_theme(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| assert!(!bookie_gpui::theme::Theme::current(cx).dark, "light is the default"));
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("dark theme");
    cx.simulate_keystrokes("enter");
    cx.update(|_, cx| assert!(bookie_gpui::theme::Theme::current(cx).dark));
    view.read_with(cx, |view, _| assert!(view.dark_mode));
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("light theme");
    cx.simulate_keystrokes("enter");
    cx.update(|_, cx| assert!(!bookie_gpui::theme::Theme::current(cx).dark));
}

#[gpui::test]
fn ctrl_b_hides_and_shows_the_sidebar(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.read_with(cx, |view, _| assert!(view.sidebar.open));
    cx.simulate_keystrokes("ctrl-b");
    view.read_with(cx, |view, _| assert!(!view.sidebar.open));
    cx.simulate_keystrokes("ctrl-b");
    view.read_with(cx, |view, _| assert!(view.sidebar.open));
}

#[gpui::test]
fn the_home_tab_has_no_grid_so_arrow_keys_do_nothing_until_the_table_tab_is_back(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("open home");
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, _| assert_eq!(view.tabs.active, 0));
    cx.simulate_keystrokes("ctrl-shift-p");
    view.read_with(cx, |view, cx| {
        let actions = view.palette_actions(cx);
        let visible: Vec<_> = view
            .palette_shown(cx)
            .into_iter()
            .map(|index| actions[index].id)
            .collect();
        for id in ["first", "find", "filter", "export-csv", "append-pages"] {
            assert!(!visible.contains(&id), "Home should hide grid command {id}");
        }
        assert!(
            visible.contains(&"resolve-outcome"),
            "outcome review is available from Home"
        );
    });
    cx.simulate_keystrokes("escape");
    let before = view.read_with(cx, |view, cx| view.grid(cx).cell_cursor);
    cx.simulate_keystrokes("down down");
    view.read_with(cx, |view, cx| assert_eq!(view.grid(cx).cell_cursor, before));
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("open synthetic");
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, _| assert!(view.shows_grid()));
    cx.simulate_keystrokes("ctrl-shift-p");
    view.read_with(cx, |view, cx| {
        let actions = view.palette_actions(cx);
        let visible: Vec<_> = view
            .palette_shown(cx)
            .into_iter()
            .map(|index| actions[index].id)
            .collect();
        assert!(visible.contains(&"first") && visible.contains(&"find"));
    });
    cx.simulate_keystrokes("escape");
    cx.simulate_keystrokes("down");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).cell_cursor.map(|c| c.row), Some(1))
    });
}

#[gpui::test]
fn leaving_the_table_for_home_and_back_keeps_its_cursor_and_moves_focus_to_the_window(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("down down down");
    let cursor = view.read_with(cx, |view, cx| view.grid(cx).cell_cursor);
    assert_eq!(cursor.map(|c| c.row), Some(3));
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("open home");
    cx.simulate_keystrokes("enter");
    cx.update(|window, cx| window.render_frame(cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let view = view.read(cx);
        assert!(
            !view.table_focus(cx).is_focused(window),
            "the hidden table keeps no focus"
        );
        assert!(
            view.root_focus.is_focused(window),
            "the window takes focus while the table is hidden"
        );
    });
    cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("kept".into())));
    cx.simulate_keystrokes("ctrl-c");
    let clipboard = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(
        clipboard.as_deref(),
        Some("kept"),
        "copy on Home does not reach the hidden table"
    );
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("open synthetic");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.update(|window, cx| {
        let view = view.read(cx);
        assert_eq!(view.grid(cx).cell_cursor, cursor);
        assert!(view.table_focus(cx).is_focused(window), "the table takes focus back");
    });
}

#[gpui::test]
fn the_query_and_the_table_each_draw_their_own_table_state(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let (table_side, query_side) = view.read_with(cx, |view, app| {
        (
            view.shown_table_pane(app).read(app).table.clone(),
            view.query_pane(app).read(app).table.clone(),
        )
    });
    assert_ne!(table_side.entity_id(), query_side.entity_id());
    view.read_with(cx, |view, app| {
        assert_eq!(view.table(app).entity_id(), table_side.entity_id())
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
        })
    });
    view.read_with(cx, |view, app| {
        assert_eq!(view.table(app).entity_id(), query_side.entity_id())
    });
}

#[gpui::test]
fn the_sidebar_search_takes_typed_text_and_filters_the_tree(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|window, cx| {
        let handle = view.read(cx).sidebar.search.read(cx).focus_handle_for_tests();
        window.focus(&handle, cx);
    });
    cx.simulate_input("aud");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.sidebar.search.read(cx).content(), "aud");
        let rows = bookie_gpui::shell::tree_rows("aud", true, true);
        assert_eq!(rows.len(), 3, "connection, database and the one matching table");
    });
}

#[gpui::test]
fn the_sidebar_says_no_matching_table_only_when_the_search_matches_nothing(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (view, cx) = open(cx);
    let shows_empty_note = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| window.render_frame(cx));
        cx.debug_bounds("sidebar-no-match").is_some()
    };
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.sidebar.search.update(cx, |input, cx| input.set_content("aud", cx))
        })
    });
    assert!(!shows_empty_note(cx), "a matching search shows its table, not the note");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.sidebar
                .search
                .update(cx, |input, cx| input.set_content("zzzz", cx))
        })
    });
    assert!(shows_empty_note(cx), "a search that matches nothing says so");
}

#[gpui::test]
fn the_sidebar_locate_regex_and_active_only_controls_filter_the_tree(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.sidebar.open = false;
            view.locate_active_table(cx);
            assert!(view.sidebar.open);
            assert_eq!(view.sidebar.search.read(cx).content(), "");
            view.toggle_sidebar_regex(cx);
            assert!(view.sidebar.regex);
            view.sidebar
                .search
                .update(cx, |input, cx| input.set_content(r"^cust", cx));
            let rows = bookie_gpui::shell::tree_rows_in(
                &view.catalog,
                r"^cust",
                true,
                true,
                bookie_gpui::shell::SidebarFilter {
                    regex: true,
                    active_only: None,
                },
            );
            assert_eq!(
                rows.iter()
                    .filter(|(_, row)| matches!(row, bookie_gpui::shell::TreeRow::Table(_)))
                    .count(),
                1
            );
            view.sidebar.active_only = true;
            let active = bookie_gpui::shell::tree_rows_in(
                &view.catalog,
                "",
                true,
                true,
                bookie_gpui::shell::SidebarFilter {
                    regex: false,
                    active_only: Some(view.grid_table()),
                },
            );
            assert_eq!(
                active
                    .iter()
                    .filter_map(|(_, row)| match row {
                        bookie_gpui::shell::TreeRow::Table(table) => Some(table.name.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>(),
                ["synthetic_rows"]
            );
        })
    });
}

#[gpui::test]
fn the_palette_lists_installed_fonts_and_the_chosen_one_becomes_the_ui_font(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            view.fonts.names = vec!["Foo Sans".into(), "Bar Mono".into()]
        })
    });
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("choose font");
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, cx| {
        assert!(
            view.palette.open && view.palette.fonts,
            "the palette stays open on the font list"
        );
        let labels: Vec<_> = view
            .palette_shown(cx)
            .into_iter()
            .map(|index| view.palette_actions(cx)[index].label.clone())
            .collect();
        assert_eq!(labels, ["Foo Sans", "Bar Mono"]);
    });
    cx.simulate_input("bar");
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, _| {
        assert_eq!(view.fonts.current.as_ref(), "Bar Mono");
        assert!(!view.palette.open && !view.palette.fonts);
    });
}

#[gpui::test]
fn the_palette_switches_between_light_and_dark(cx: &mut TestAppContext) {
    let (_view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("dark theme");
    cx.simulate_keystrokes("enter");
    cx.update(|_, cx| assert!(bookie_gpui::theme::Theme::current(cx).dark));
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("light theme");
    cx.simulate_keystrokes("enter");
    cx.update(|_, cx| assert!(!bookie_gpui::theme::Theme::current(cx).dark));
}

#[gpui::test]
fn the_overflow_menu_lists_commands_by_group_and_runs_them(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let groups = view.read_with(cx, |view, cx| {
        crate::menus::command_groups(view, crate::menus::OVERFLOW_GROUPS, cx)
    });
    let ids: Vec<Vec<&str>> = groups
        .iter()
        .map(|group| group.iter().map(|entry| entry.id).collect())
        .collect();
    assert_eq!(ids[0], ["query", "run", "explain", "data-dictionary"]);
    assert!(ids.iter().flatten().any(|id| *id == "settings"));
    let open_before = view.read_with(cx, |view, _| view.sidebar.open);
    cx.update(|window, cx| view.update(cx, |view, cx| view.run_palette_id("sidebar", window, cx)));
    assert_ne!(view.read_with(cx, |view, _| view.sidebar.open), open_before);
}

#[gpui::test]
fn the_palette_opens_the_new_connection_dialog_with_the_default_port(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let tabs_before = view.read_with(cx, |view, _| view.tabs.clone());
    for _ in 0..2 {
        cx.simulate_keystrokes("ctrl-shift-p");
        cx.simulate_input("new connection");
        cx.simulate_keystrokes("enter");
    }
    view.read_with(cx, |view, cx| {
        assert!(view.connection_form.open);
        assert_eq!(view.tabs, tabs_before, "the form opens no tab");
        let draft = view.connection_form.draft(cx);
        assert_eq!((draft.driver_id.as_str(), draft.port), ("postgres", 5432));
        assert!(!draft.capabilities.is_file_based);
        assert!(draft.read_only);
    });
    view.update(cx, |view, cx| {
        view.connection_form
            .port
            .update(cx, |input, cx| input.set_content("not-a-port", cx));
        assert_eq!(view.connection_form.draft(cx).port, 0);
    });
    let sqlite = view.read_with(cx, |view, _| {
        view.connection_form
            .drivers
            .iter()
            .position(|driver| driver.id == "sqlite")
            .expect("SQLite is registered")
    });
    view.update(cx, |view, cx| {
        view.connection_form.driver = sqlite;
        assert!(view.connection_form.draft(cx).capabilities.is_file_based);
    });
}

#[gpui::test]
fn palette_end_keeps_the_last_command_in_view(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.run_until_parked();
    cx.simulate_keystrokes("end");
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let count = view.palette_shown(cx).len();
        assert!(count > 20);
        assert_eq!(view.palette.index, count - 1);
        assert_eq!(view.palette.scroll.is_scrolled_to_end(), Some(true));
    });
    let count = view.read_with(cx, |view, cx| view.palette_shown(cx).len());
    let last: &'static str = Box::leak(format!("palette-command-row-{}", count - 1).into_boxed_str());
    let last = cx.debug_bounds(last).expect("last command is drawn");
    let height = cx.update(|window, _| window.viewport_size().height);
    assert!(last.bottom() <= height, "last command ends inside the window");
    assert!(
        cx.debug_bounds("palette-command-row-0").is_none(),
        "commands scrolled out of view are not built"
    );
}

struct Tiny;

struct CountingSource(std::sync::Arc<std::sync::atomic::AtomicUsize>);

struct MutableSource(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl bookie_gpui::source::ResultSource for MutableSource {
    fn columns(&self) -> &[bookie_gpui::model::ColumnMeta] {
        test_columns()
    }
    fn total(&self) -> u64 {
        3
    }
    fn row(&self, index: u64) -> Vec<Cell> {
        let mut row = bookie_gpui::source::ResultSource::row(&Tiny, index);
        row[1] = Cell::Text(self.0.load(std::sync::atomic::Ordering::Relaxed).to_string());
        row
    }
    fn find(
        &self,
        query: &str,
        cap: usize,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<bookie_gpui::model::FindResult, &'static str> {
        bookie_gpui::source::ResultSource::find(&Tiny, query, cap, cancel)
    }
    fn filter(
        &self,
        predicate: &bookie_gpui::model::Predicate,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Vec<u32>, &'static str> {
        bookie_gpui::source::ResultSource::filter(&Tiny, predicate, cancel)
    }
    fn compare(
        &self,
        keyed: bool,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<bookie_gpui::model::Diff, &'static str> {
        bookie_gpui::source::ResultSource::compare(&Tiny, keyed, cancel)
    }
}

impl bookie_gpui::source::ResultSource for CountingSource {
    fn rows_are_stable(&self) -> bool {
        true
    }
    fn editable(&self) -> bool {
        true
    }

    fn columns(&self) -> &[bookie_gpui::model::ColumnMeta] {
        test_columns()
    }

    fn total(&self) -> u64 {
        3
    }

    fn row(&self, index: u64) -> Vec<Cell> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        bookie_gpui::source::ResultSource::row(&Tiny, index)
    }

    fn find(
        &self,
        query: &str,
        cap: usize,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<bookie_gpui::model::FindResult, &'static str> {
        bookie_gpui::source::ResultSource::find(&Tiny, query, cap, cancel)
    }

    fn filter(
        &self,
        predicate: &bookie_gpui::model::Predicate,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Vec<u32>, &'static str> {
        bookie_gpui::source::ResultSource::filter(&Tiny, predicate, cancel)
    }

    fn compare(
        &self,
        keyed: bool,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<bookie_gpui::model::Diff, &'static str> {
        bookie_gpui::source::ResultSource::compare(&Tiny, keyed, cancel)
    }
}

#[gpui::test]
fn grid_sync_refreshes_a_mutable_source_without_replacing_its_handle(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let value = std::sync::Arc::new(AtomicUsize::new(1));
    let source = std::sync::Arc::new(MutableSource(value.clone()));
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| GridView::with_source(source, Instant::now(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sync_table(window, cx);
            view.table(cx)
                .update(cx, |table, _| assert_eq!(table.delegate_mut().label_of(1, 1).0, "1"));
            value.store(2, Ordering::Relaxed);
            view.sync_table(window, cx);
            view.table(cx)
                .update(cx, |table, _| assert_eq!(table.delegate_mut().label_of(1, 1).0, "2"));
        })
    });
}

#[gpui::test]
fn clipboard_csv_reads_only_the_limited_prefix_of_the_visible_rows(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let requests = std::sync::Arc::new(AtomicUsize::new(0));
    let source = std::sync::Arc::new(CountingSource(requests.clone()));
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| GridView::with_source(source, Instant::now(), window, cx));
    cx.run_until_parked();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_mode(
                crate::Mode::Filtered {
                    kept: std::sync::Arc::new(vec![0, 2]),
                },
                cx,
            );
            view.update_grid(cx, |grid| grid.local_order = Some(std::sync::Arc::new(vec![2, 0])));
            view.update_cell_edit(cx, |edit| edit.edits.insert((2, 1), Cell::Text("edited".into())));
            view.set_export_limit_to(Some(1));

            for selection in [None, Some(crate::Selection { anchor: 1, focus: 0 })] {
                view.update_grid(cx, |grid| grid.selection = selection);
                requests.store(0, Ordering::Relaxed);
                let (rows, count, cut) = view.rows_for_export(cx).expect("copy rows as CSV");
                assert_eq!(requests.load(Ordering::Relaxed), 1);
                assert_eq!((count, cut), (1, true));
                assert_eq!(
                    rows,
                    [vec![
                        Cell::Int(2),
                        Cell::Text("edited".into()),
                        Cell::Bool(true),
                        Cell::Null
                    ]]
                );
            }
        })
    });
}

#[gpui::test]
fn unchanged_grid_sync_reuses_cached_row_and_edit_invalidates_it(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let requests = std::sync::Arc::new(AtomicUsize::new(0));
    let source = std::sync::Arc::new(CountingSource(requests.clone()));
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| GridView::with_source(source, Instant::now(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sync_table(window, cx);
            view.table(cx).update(cx, |table, _| {
                table.delegate_mut().label_of(1, 1);
            });
            requests.store(0, Ordering::Relaxed);
            view.sync_table(window, cx);
            view.table(cx).update(cx, |table, _| {
                table.delegate_mut().label_of(1, 1);
            });
            assert_eq!(requests.load(Ordering::Relaxed), 0);
            view.update_cell_edit(cx, |edit| edit.edits.insert((1, 1), Cell::Text("changed".into())));
            view.sync_table(window, cx);
            view.table(cx).update(cx, |table, _| {
                assert_eq!(table.delegate_mut().label_of(1, 1).0, "changed")
            });
            assert_eq!(requests.load(Ordering::Relaxed), 1);
        })
    });
}

#[gpui::test]
fn painting_a_row_reads_the_source_once_and_keeps_pending_edits_available(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let requests = std::sync::Arc::new(AtomicUsize::new(0));
    let source = std::sync::Arc::new(CountingSource(requests.clone()));
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| GridView::with_source(source, Instant::now(), window, cx));
    cx.run_until_parked();
    let full = "💾".repeat(10_000);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| edit.edits.insert((1, 1), Cell::Text(full.clone())));
            requests.store(0, Ordering::Relaxed);
            view.sync_table(window, cx);
            view.table(cx).update(cx, |table, _| {
                let delegate = table.delegate_mut();
                let edited = delegate.label_of(1, 1).0;
                assert_eq!(edited, bookie_gpui::preview::cell_preview(&Cell::Text(full.clone())));
                assert_ne!(edited, delegate.label_of(1, 0).0);
            });
            assert_eq!(requests.load(Ordering::Relaxed), 1);
        });
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_edit(1, 1, window, cx)));
    view.read_with(cx, |view, cx| {
        assert!(
            view.cell_edit(cx)
                .active
                .as_ref()
                .is_some_and(|editing| editing.full_value)
        );
        assert_eq!(view.cell_edit(cx).value_editor.read(cx).value().as_ref(), full);
    });
}

#[gpui::test]
fn grid_table_shares_wide_viewport_space_without_widening_numeric_columns(cx: &mut TestAppContext) {
    let source = std::sync::Arc::new(bookie_gpui::source::Synthetic::new(1));
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| GridView::with_source(source, Instant::now(), window, cx));
    let mut previous_text_width = 0.0;
    for width in [800.0, 1_200.0] {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(760.0)));
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            let table = view.table(cx).read(cx);
            let widths: Vec<f32> = (0..4)
                .map(|column| f32::from(table.col_width(column).expect("synthetic column is rendered")))
                .collect();
            if width == 1_200.0 {
                assert!(widths.iter().sum::<f32>() <= width);
            }
            assert!(widths[1] <= 360.0 && widths[3] <= 360.0);
            assert!(widths[1] + widths[3] >= previous_text_width);
            previous_text_width = widths[1] + widths[3];
        });
    }
}

#[gpui::test]
fn copying_a_filtered_row_includes_its_full_pending_edit(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let value = "=full\t\"value\"\r\nwith unicode 💾";
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_mode(
                crate::Mode::Filtered {
                    kept: std::sync::Arc::new(vec![10, 20]),
                },
                cx,
            );
            view.update_cell_edit(cx, |edit| edit.edits.insert((20, 1), Cell::Text(value.into())));
            view.click_row(1, false, cx);
            view.copy_selection(false, cx);
        });
    });
    cx.run_until_parked();
    let item = cx.update(|_, cx| cx.read_from_clipboard()).unwrap();
    let actual = item.text().unwrap();
    let grid = bookie_app_services::clipboard_grid::parse_grid_clipboard(&actual, item.metadata().map(String::as_str));
    assert_eq!(grid[0][1].as_deref(), Some(value));
    let mut row = bookie_gpui::model::row_at(20);
    row[1] = Cell::Text(value.into());
    let columns = bookie_gpui::core_bridge::column_infos_for(&bookie_gpui::model::synthetic_columns());
    let expected = bookie_app_services::result_copy::tsv(&columns, &[row], false);
    assert_eq!(actual, expected);
}

#[gpui::test]
fn a_row_past_the_filtered_rows_maps_to_itself_instead_of_panicking(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_mode(
                crate::Mode::Filtered {
                    kept: std::sync::Arc::new(vec![10, 20]),
                },
                cx,
            );
            assert_eq!(view.source_row(1, cx), 20);
            assert_eq!(view.source_row(5, cx), 5);
        });
    });
}

#[gpui::test]
fn local_sort_keeps_selection_and_pending_edits_attached_to_source_rows(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let value = "edited source row";
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_mode(
                crate::Mode::Filtered {
                    kept: std::sync::Arc::new(vec![0, 2, 4]),
                },
                cx,
            );
            view.update_grid(cx, |grid| grid.local_order = Some(std::sync::Arc::new(vec![4, 0, 2])));
            view.update_cell_edit(cx, |edit| edit.edits.insert((0, 1), Cell::Text(value.into())));
            view.click_row(1, false, cx);
            view.copy_selection(false, cx);
        });
    });
    cx.run_until_parked();
    let actual = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    let mut row = bookie_gpui::model::row_at(0);
    row[1] = Cell::Text(value.into());
    let columns = bookie_gpui::core_bridge::column_infos_for(&bookie_gpui::model::synthetic_columns());
    let expected = bookie_app_services::result_copy::tsv(&columns, &[row], false);
    assert_eq!(actual.as_deref(), Some(expected.as_str()));
}

#[gpui::test]
fn comparing_results_clears_selection_from_the_previous_grid(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.click_row(4, false, cx);
            view.compare(false, cx);
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.grid(cx).compare.is_some());
        assert!(view.grid(cx).selection.is_none());
    });
}

#[gpui::test]
fn rendering_oversized_pending_cells_keeps_exact_binary_json_and_edit_text(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let text = format!("{}\0tail", "💾".repeat(8_192));
    let bytes = vec![0xab; 1_000_000];
    let json = format!("{{\"raw\":  \"{}\"}}", "x".repeat(1_000_000));
    view.update(cx, |view, cx| {
        view.tabs
            .open_table(&bookie_gpui::shell::table_info(bookie_gpui::shell::DATA_TABLE));
        view.update_cell_edit(cx, |edit| edit.edits.insert((0, 1), Cell::Text(text.clone())));
        view.update_cell_edit(cx, |edit| edit.edits.insert((0, 3), Cell::Bytes(bytes.clone())));
        view.update_cell_edit(cx, |edit| edit.edits.insert((1, 3), Cell::JsonText(json.clone())));
        cx.notify();
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cell_at(0, 3, cx), Cell::Bytes(bytes));
        assert_eq!(view.cell_at(1, 3, cx), Cell::JsonText(json));
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_edit(0, 1, window, cx)));
    view.read_with(cx, |view, cx| {
        assert_eq!(view.cell_edit(cx).value_editor.read(cx).value().as_ref(), text)
    });
}

#[gpui::test]
fn composed_text_selects_inside_its_replacement_after_a_unicode_prefix(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler;
    let (view, cx) = open(cx);
    cx.update(|window, cx| {
        let input = view.read(cx).filters(cx).find.clone();
        input.update(cx, |input, cx| {
            input.set_content("α OLD tail", cx);
            input.replace_and_mark_text_in_range(Some(2..5), "💾é", Some(2..3), window, cx);
            assert_eq!(input.content(), "α 💾é tail");
            assert_eq!(input.selected_text_range(false, window, cx).unwrap().range, 4..5);
            input.replace_text_in_range(None, "X", window, cx);
            assert_eq!(input.content(), "α X tail");
        });
    });
    cx.run_until_parked();
}

#[gpui::test]
fn platform_input_flattens_newlines_like_single_line_paste(cx: &mut TestAppContext) {
    use gpui::EntityInputHandler;
    let (view, cx) = open(cx);
    cx.update(|window, cx| {
        let focus = view.read(cx).filters(cx).find.read(cx).focus_handle_for_tests();
        window.focus(&focus, cx);
    });
    cx.simulate_input("first\nsecond");
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.filters(cx).find.read(cx).content(), "first second")
    });
    cx.update(|window, cx| {
        let input = view.read(cx).filters(cx).find.clone();
        input.update(cx, |input, cx| {
            input.replace_and_mark_text_in_range(Some(0..12), "a\n💾", Some(0..4), window, cx);
            assert_eq!(input.content(), "a 💾");
            assert_eq!(input.selected_text_range(false, window, cx).unwrap().range, 0..4);
        });
    });
    cx.run_until_parked();
}

impl bookie_gpui::source::ResultSource for Tiny {
    fn columns(&self) -> &[bookie_gpui::model::ColumnMeta] {
        test_columns()
    }

    fn total(&self) -> u64 {
        3
    }

    fn row(&self, index: u64) -> Vec<Cell> {
        vec![
            Cell::Int(index as i64),
            Cell::Text(format!("tiny {index}")),
            Cell::Bool(index.is_multiple_of(2)),
            Cell::Null,
        ]
    }

    fn find(
        &self,
        query: &str,
        _cap: usize,
        _cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<bookie_gpui::model::FindResult, &'static str> {
        Ok(bookie_gpui::model::FindResult {
            matches: if query == "tiny 2" { vec![2] } else { Vec::new() },
            capped: false,
            scanned: 3,
        })
    }

    fn filter(
        &self,
        _predicate: &bookie_gpui::model::Predicate,
        _cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Vec<u32>, &'static str> {
        Ok(vec![1])
    }

    fn compare(
        &self,
        keyed: bool,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<bookie_gpui::model::Diff, &'static str> {
        bookie_gpui::source::ResultSource::compare(&bookie_gpui::source::Synthetic::new(3), keyed, cancel)
    }
}

#[gpui::test]
fn the_view_renders_and_searches_whatever_source_it_is_given(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    let (view, cx) =
        cx.add_window_view(|window, cx| GridView::with_source(std::sync::Arc::new(Tiny), Instant::now(), window, cx));
    cx.update(|window, cx| {
        let focus = view.read(cx).table_focus(cx);
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.dataset_count(cx), 3);
        assert_eq!(view.cell_at(1, 1, cx), Cell::Text("tiny 1".into()));
    });
    cx.update(|window, cx| {
        let handle = view.read(cx).filters(cx).find.read(cx).focus_handle_for_tests();
        window.focus(&handle, cx);
    });
    cx.simulate_input("tiny 2");
    cx.simulate_keystrokes("enter");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| assert_eq!(view.filters(cx).cursor.matches, vec![2]));
}

#[gpui::test]
fn find_moves_the_active_cell_to_a_match_in_locally_sorted_rows(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    let (view, cx) =
        cx.add_window_view(|window, cx| GridView::with_source(std::sync::Arc::new(Tiny), Instant::now(), window, cx));
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        view.update_grid(cx, |grid| grid.local_order = Some(std::sync::Arc::new(vec![1, 2, 0])));
        view.update_grid(cx, |grid| grid.cell_cursor = Some(Cursor { row: 0, column: 1 }));
    });
    cx.update(|window, cx| {
        let focus = view.read(cx).filters(cx).find.read(cx).focus_handle_for_tests();
        window.focus(&focus, cx);
    });
    cx.simulate_input("tiny 2");
    cx.simulate_keystrokes("enter");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).selection.map(|selection| selection.focus), Some(1));
        assert_eq!(view.grid(cx).cell_cursor, Some(Cursor { row: 1, column: 1 }));
        assert_eq!(
            view.detail_target(cx),
            Some(("label".into(), bookie_gpui::detail::Detail::Text("tiny 2".into())))
        );
    });
}

#[gpui::test]
fn ctrl_t_opens_one_query_tab_and_disconnected_execution_is_refused(cx: &mut TestAppContext) {
    use bookie_gpui::shell::Tab;
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-t");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.tabs.current(), &Tab::Query);
        assert_eq!(view.runs(cx).slots.len(), 1);
        assert_eq!(view.dataset_count(cx), 150_000);
    });
    cx.simulate_keystrokes("ctrl-enter");
    view.read_with(cx, |view, cx| {
        assert_eq!((view.runs(cx).slots.len(), view.runs(cx).active), (1, 0));
        assert!(view.status.contains("Connect to a database"));
    });
    cx.simulate_keystrokes("ctrl-t");
    view.read_with(cx, |view, _| {
        assert_eq!(view.tabs.items.len(), 3, "Ctrl+T reuses the query tab")
    });
}

#[gpui::test]
fn selecting_an_earlier_run_restores_its_result_and_clears_the_view_state(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-t ctrl-enter down down");
    view.read_with(cx, |view, cx| assert!(view.grid(cx).cell_cursor.is_some()));
    cx.update(|_, cx| view.update(cx, |view, cx| view.activate_run(0, cx)));
    view.read_with(cx, |view, cx| {
        assert_eq!(view.dataset_count(cx), 150_000);
        assert_eq!(view.grid(cx).cell_cursor, None);
        assert!(view.grid(cx).selection.is_none() && view.cell_edit(cx).edits.is_empty());
        assert!(view.status.contains("Run 1"));
    });
}

#[gpui::test]
fn selecting_the_active_result_keeps_its_filter_and_selection(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_mode(
                crate::Mode::Filtered {
                    kept: std::sync::Arc::new(vec![2, 4]),
                },
                cx,
            );
            view.click_row(1, false, cx);
            view.select_run(view.runs(cx).active, cx);
            assert_eq!(view.dataset_count(cx), 2);
            assert_eq!(view.grid(cx).selection.map(|selection| selection.focus), Some(1));
        });
    });
}

#[gpui::test]
fn switching_runs_preserves_each_runs_edits(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| edit.edits.insert((1, 1), Cell::Text("first".into())));
            view.add_run(None, cx);
            view.update_cell_edit(cx, |edit| edit.edits.insert((1, 1), Cell::Text("second".into())));
            view.activate_run(0, cx);
            assert_eq!(view.cell_at(1, 1, cx), Cell::Text("first".into()));
            view.activate_run(1, cx);
            assert_eq!(view.cell_at(1, 1, cx), Cell::Text("second".into()));
        })
    });
}

#[gpui::test]
fn switching_grid_tabs_keeps_an_active_cell_editor_open(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.start_edit(0, 1, window, cx);
            view.cell_edit(cx)
                .editor
                .clone()
                .update(cx, |editor, cx| editor.set_content("cell draft", cx));
            view.tabs.open_query();
            view.sync_grid_owner(cx);
        });
    });
    view.read_with(cx, |view, cx| {
        assert!(!view.grid_is_query);
        assert_eq!(
            view.tabs.current(),
            &bookie_gpui::shell::Tab::Table(bookie_gpui::shell::table_info(bookie_gpui::shell::DATA_TABLE))
        );
        assert!(view.cell_edit(cx).active.is_some());
        assert_eq!(view.cell_edit(cx).editor.read(cx).content(), "cell draft");
    });
}

#[gpui::test]
fn switching_results_keeps_an_active_cell_editor_open(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.add_run(None, cx);
            view.add_run(None, cx);
            view.start_edit(0, 1, window, cx);
            view.cell_edit(cx)
                .editor
                .clone()
                .update(cx, |editor, cx| editor.set_content("result draft", cx));
            let active_run = view.runs(cx).active;
            view.select_run(0, cx);
            assert_eq!(view.runs(cx).active, active_run);
        });
    });
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).active.is_some());
        assert_eq!(view.cell_edit(cx).editor.read(cx).content(), "result draft");
    });
}

#[gpui::test]
fn closing_runs_releases_edits_and_allows_a_new_run_after_the_last_close(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| edit.edits.insert((1, 1), Cell::Text("first".into())));
            view.add_run(None, cx);
            view.update_cell_edit(cx, |edit| edit.edits.insert((1, 1), Cell::Text("second".into())));
            view.close_run(0, cx);
            assert_eq!(view.runs(cx).slots.len(), 2);
            assert_eq!(view.cell_at(1, 1, cx), Cell::Text("second".into()));
            assert!(view.status.contains("Discard all view-only edits"));
            view.discard_view_edits(cx);
            view.close_run(0, cx);
            assert_eq!(view.runs(cx).slots.len(), 1);
            assert_eq!(view.cell_at(1, 1, cx), Cell::Text("Sample 1".into()));
            view.close_run(0, cx);
            assert!(view.runs(cx).slots.is_empty());
            assert!(view.cell_edit(cx).edits.is_empty());
            assert_eq!(view.dataset_count(cx), 0);
            view.add_run(None, cx);
            assert_eq!(view.runs(cx).slots[0].run.number, 3);
            assert!(view.cell_edit(cx).edits.is_empty());
        });
    });
}

#[gpui::test]
fn closing_the_final_run_renders_an_empty_result_pane(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.close_run(0, cx);
            cx.notify();
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.runs(cx).slots.is_empty());
        assert_eq!(view.status, "No results");
    });
}

#[gpui::test]
fn closing_the_last_query_result_keeps_the_synthetic_table_available(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.close_run(0, cx);
            assert_eq!(view.dataset_count(cx), 0);
            view.tabs
                .open_table(&bookie_gpui::shell::table_info(bookie_gpui::shell::DATA_TABLE));
            view.sync_grid_owner(cx);
            assert_eq!(view.dataset_count(cx), 150_000);
        });
    });
}

#[gpui::test]
fn a_new_run_after_closing_all_results_does_not_inherit_table_edits(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.close_run(0, cx);
            view.tabs
                .open_table(&bookie_gpui::shell::table_info(bookie_gpui::shell::DATA_TABLE));
            view.sync_grid_owner(cx);
            view.update_cell_edit(cx, |edit| edit.edits.insert((1, 1), Cell::Text("table edit".into())));
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.add_run(None, cx);
            assert_eq!(view.cell_at(1, 1, cx), Cell::Text("Sample 1".into()));
            view.tabs
                .open_table(&bookie_gpui::shell::table_info(bookie_gpui::shell::DATA_TABLE));
            view.sync_grid_owner(cx);
            assert_eq!(view.cell_at(1, 1, cx), Cell::Text("table edit".into()));
        });
    });
}

#[gpui::test]
fn switching_between_table_and_existing_query_keeps_both_edits(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| edit.edits.insert((1, 1), Cell::Text("table".into())));
        })
    });
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            assert_eq!(view.cell_at(1, 1, cx), Cell::Text("Sample 1".into()));
            view.update_cell_edit(cx, |edit| edit.edits.insert((1, 1), Cell::Text("query".into())));
            view.tabs
                .open_table(&bookie_gpui::shell::table_info(bookie_gpui::shell::DATA_TABLE));
            view.sync_grid_owner(cx);
            assert_eq!(view.cell_at(1, 1, cx), Cell::Text("table".into()));
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            assert_eq!(view.cell_at(1, 1, cx), Cell::Text("query".into()));
        })
    });
}

#[gpui::test]
fn closing_query_tab_releases_its_runs_and_keeps_table_edits(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| edit.edits.insert((1, 1), Cell::Text("table".into())));
        })
    });
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.add_run(None, cx);
            let index = view.tabs.active;
            view.close_tab(index, cx);
            assert!(view.runs(cx).slots.is_empty());
            assert!(view.runs(cx).slots.is_empty());
            assert_eq!(view.cell_at(1, 1, cx), Cell::Text("table".into()));
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            assert_eq!(view.dataset_count(cx), 0);
            view.add_run(None, cx);
            assert_eq!(view.cell_at(1, 1, cx), Cell::Text("Sample 1".into()));
        })
    });
}

#[gpui::test]
fn closing_an_inactive_query_tab_preserves_the_table(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| edit.edits.insert((1, 1), Cell::Text("table".into())));
        })
    });
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let query = view.tabs.active;
            view.tabs
                .open_table(&bookie_gpui::shell::table_info(bookie_gpui::shell::DATA_TABLE));
            view.sync_grid_owner(cx);
            view.close_tab(query, cx);
            assert!(view.runs(cx).slots.is_empty());
            assert_eq!(view.cell_at(1, 1, cx), Cell::Text("table".into()));
        })
    });
}

#[gpui::test]
fn closing_query_from_home_restores_the_table_owner(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| edit.edits.insert((1, 1), Cell::Text("table".into())));
        })
    });
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let query = view.tabs.active;
            view.tabs.open_home();
            view.sync_grid_owner(cx);
            view.close_tab(query, cx);
            view.tabs
                .open_table(&bookie_gpui::shell::table_info(bookie_gpui::shell::DATA_TABLE));
            view.sync_grid_owner(cx);
            assert!(view.runs(cx).slots.is_empty());
            assert_eq!(view.cell_at(1, 1, cx), Cell::Text("table".into()));
        })
    });
}

#[gpui::test]
fn closing_query_from_home_discards_its_pending_result(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.begin_background(Work::Query, cx, |_| (), |view, ()| view.status = "stale".into());
            let cancel = view.queries.cancel.clone();
            let query = view.tabs.active;
            view.panel.error_location = Some(("SELECT missing".into(), 8, 0, None));
            view.tabs.open_home();
            view.sync_grid_owner(cx);
            assert!(!cancel.is_cancelled(), "going to Home leaves the work running");
            view.close_tab(query, cx);
            assert!(cancel.is_cancelled(), "closing the query discards its pending result");
            assert!(view.panel.error_location.is_none());
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert_ne!(view.status, "stale"));
}

#[gpui::test]
fn switching_connections_cancels_the_previous_load_and_discards_its_callback(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.begin_background(
                Work::Load,
                cx,
                |_| (),
                |view, ()| view.status = "stale load result".into(),
            );
            let cancel = view.loads.cancel.clone();
            view.connect(
                bookie_gpui::live::Origin::File("/nonexistent/bookie-switch.sqlite".into()),
                cx,
            );
            assert!(
                cancel.is_cancelled(),
                "switching connection must cancel the previous load"
            );
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert_ne!(view.status, "stale load result"));
}

#[gpui::test]
fn the_command_palette_can_close_the_current_result(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-t ctrl-shift-p");
    cx.simulate_input("close current result");
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, cx| assert!(view.runs(cx).slots.is_empty()));
}

#[gpui::test]
fn the_command_palette_navigates_between_results(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-t");
    view.update(cx, |view, cx| {
        assert!(view.add_run(None, cx));
    });
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("previous result");
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, cx| assert_eq!(view.runs(cx).active, 0));
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("next result");
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, cx| assert_eq!(view.runs(cx).active, 1));
}

#[gpui::test]
fn a_match_in_filtered_rows_uses_its_filtered_position_for_paging(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let kept: Vec<u32> = (0..6_000).map(|row| row * 20).collect();
            view.set_mode(
                crate::Mode::Filtered {
                    kept: std::sync::Arc::new(kept),
                },
                cx,
            );
            view.update_filters(cx, |filters| filters.cursor.set(vec![20_000]));
            view.step_match(true, cx);
            assert_eq!(view.grid(cx).pager.page(), 0);
            assert_eq!(view.grid(cx).selection.map(|selection| selection.focus), Some(1_000));
            assert_eq!(view.grid(cx).cell_cursor, Some(Cursor { row: 1_000, column: 0 }));
            view.update_filters(cx, |filters| filters.cursor.set(vec![110_000]));
            view.step_match(true, cx);
            assert_eq!(view.grid(cx).pager.page(), 1);
            assert_eq!(view.grid(cx).selection.map(|selection| selection.focus), Some(5_500));
            assert_eq!(view.grid(cx).cell_cursor, Some(Cursor { row: 500, column: 0 }));
            view.update_filters(cx, |filters| filters.cursor.set(vec![1]));
            view.step_match(true, cx);
            assert_eq!(view.grid(cx).pager.page(), 1);
            assert_eq!(view.status, "Match is outside the filtered rows");
        });
    });
}

#[gpui::test]
fn searching_after_filter_selects_the_matching_filtered_row(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let kept: Vec<u32> = (0..6_000).map(|row| row * 20).collect();
            view.set_mode(
                crate::Mode::Filtered {
                    kept: std::sync::Arc::new(kept),
                },
                cx,
            );
            window.focus(&view.filters(cx).find.read(cx).focus_handle_for_tests(), cx);
        });
    });
    cx.simulate_input("Sample 20000");
    cx.simulate_keystrokes("enter");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).pager.page(), 0);
        assert_eq!(view.grid(cx).selection.map(|selection| selection.focus), Some(1_000));
    });
}

#[gpui::test]
fn selecting_a_result_scrolls_its_tab_into_view(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            for _ in 0..40 {
                view.add_run(None, cx);
            }
            cx.notify();
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| assert!(view.runs(cx).scroll.offset().x < gpui::px(0.0)));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.activate_run(0, cx);
            cx.notify();
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.runs(cx).scroll.offset().x, gpui::px(0.0))
    });
}

#[gpui::test]
fn closing_the_active_run_restores_the_surviving_runs_edits(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.add_run(None, cx);
            view.update_cell_edit(cx, |edit| edit.edits.insert((1, 1), Cell::Text("second".into())));
            view.close_run(1, cx);
            assert_eq!(view.runs(cx).slots.len(), 2);
            assert_eq!(view.cell_at(1, 1, cx), Cell::Text("second".into()));
            assert!(view.status.contains("Discard all view-only edits"));
            view.discard_view_edits(cx);
            view.close_run(1, cx);
            assert_eq!(view.runs(cx).active, 0);
            assert_eq!(view.cell_at(1, 1, cx), Cell::Text("Sample 1".into()));
        });
    });
}

#[gpui::test]
fn a_new_query_replaces_the_previous_query_work(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.begin_background(Work::Query, cx, |_| (), |view, ()| view.status = "stale result".into());
            let previous = view.queries.cancel.clone();
            view.begin_background(Work::Query, cx, |_| (), |view, ()| view.status = "latest result".into());
            assert!(
                previous.is_cancelled(),
                "a new query replaces work owned by the previous query"
            );
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert_eq!(view.status, "latest result"));
}

#[gpui::test]
fn the_results_pane_can_be_hidden_and_the_summary_view_shows_the_run(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("hide the results");
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, _| assert!(!view.panel.open));
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("show the results");
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, _| assert!(view.panel.open));
}

fn test_columns() -> &'static [bookie_gpui::model::ColumnMeta] {
    static COLUMNS: std::sync::OnceLock<Vec<bookie_gpui::model::ColumnMeta>> = std::sync::OnceLock::new();
    COLUMNS.get_or_init(bookie_gpui::model::synthetic_columns)
}

struct TwoColumns;

impl bookie_gpui::source::ResultSource for TwoColumns {
    fn columns(&self) -> &[bookie_gpui::model::ColumnMeta] {
        static COLUMNS: std::sync::OnceLock<Vec<bookie_gpui::model::ColumnMeta>> = std::sync::OnceLock::new();
        COLUMNS.get_or_init(|| {
            ["id", "customer_name"]
                .into_iter()
                .map(|name| bookie_gpui::model::ColumnMeta {
                    data_type: if name == "id" { "integer" } else { "text" }.into(),
                    name: name.into(),
                    width: 150.0,
                    numeric: false,
                    primary_key: false,
                })
                .collect()
        })
    }

    fn total(&self) -> u64 {
        3
    }

    fn row(&self, index: u64) -> Vec<Cell> {
        vec![Cell::Int(index as i64), Cell::Text(format!("customer {index}"))]
    }

    fn find(
        &self,
        _query: &str,
        _cap: usize,
        _cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<bookie_gpui::model::FindResult, &'static str> {
        Err("not needed")
    }

    fn filter(
        &self,
        _predicate: &bookie_gpui::model::Predicate,
        _cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Vec<u32>, &'static str> {
        Err("not needed")
    }

    fn compare(
        &self,
        _keyed: bool,
        _cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<bookie_gpui::model::Diff, &'static str> {
        Err("not needed")
    }
}

#[gpui::test]
fn column_type_labels_share_the_header_row(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    let (_, cx) = cx.add_window_view(|window, cx| {
        GridView::with_source(std::sync::Arc::new(TwoColumns), Instant::now(), window, cx)
    });
    cx.run_until_parked();
    let header = cx
        .debug_bounds("column-header-0")
        .expect("first column header is rendered");
    let kind = cx
        .debug_bounds("column-header-type-0")
        .expect("first column type is rendered");
    let name = cx
        .debug_bounds("column-header-name-0")
        .expect("first column name is rendered");
    let kind_center = f32::from(kind.origin.y + kind.size.height / 2.0);
    let name_center = f32::from(name.origin.y + name.size.height / 2.0);
    assert!(
        (kind_center - name_center).abs() < 1.0,
        "type and name share one header row"
    );
    assert!(kind.origin.y >= header.origin.y, "type label starts inside the header");
    assert!(
        kind.origin.y + kind.size.height <= header.origin.y + header.size.height,
        "type label fits inside the header"
    );
}

#[gpui::test]
fn a_source_with_other_columns_sets_the_cursor_range_the_labels_and_read_only_editing(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| {
        GridView::with_source(std::sync::Arc::new(TwoColumns), Instant::now(), window, cx)
    });
    cx.update(|window, cx| {
        let focus = view.read(cx).table_focus(cx);
        window.focus(&focus, cx);
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("right right right");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).cell_cursor, Some(Cursor { row: 0, column: 1 }));
        assert_eq!(view.status, "Row 1, customer_name");
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_edit(0, 1, window, cx)));
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).active.is_none(), "a read-only source refuses edits");
        assert_eq!(view.status, "This cell cannot be edited");
    });
}

#[gpui::test]
fn a_table_cell_selection_sets_the_cursor_and_the_arrows_move_from_it(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let table = view.read_with(cx, |view, app| view.table(app));
    cx.update(|_, cx| {
        table.update(cx, |_, cx| {
            cx.emit(gpui_kit::component::table::TableEvent::SelectCell(2, 1))
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).cell_cursor, Some(Cursor { row: 2, column: 1 }))
    });
    cx.simulate_keystrokes("down");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).cell_cursor, Some(Cursor { row: 3, column: 1 }))
    });
}

#[gpui::test]
fn the_settings_tab_opens_and_shows_the_appearance_page(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_settings();
            view.sync_grid_owner(cx);
            cx.notify();
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.tabs.current(), &bookie_gpui::shell::Tab::Settings)
    });
    assert!(cx.debug_bounds("settings-card").is_some(), "settings sit on a card");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_picker(crate::palette_state::PaletteMode::Themes, window, cx)
        })
    });
    view.read_with(cx, |view, _| {
        assert!(view.palette.open);
        assert_eq!(view.palette.mode, crate::palette_state::PaletteMode::Themes);
    });
}

#[gpui::test]
fn home_frames_skip_grid_sync_until_a_grid_tab_returns(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let replacement: bookie_gpui::source::Source = std::sync::Arc::new(bookie_gpui::source::Synthetic::new(3));
    let synced = |view: &GridView, cx: &gpui::App| {
        view.table(cx)
            .read(cx)
            .delegate()
            .synced_source()
            .is_some_and(|source| std::sync::Arc::ptr_eq(source, &replacement))
    };
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_home();
            view.update_grid(cx, |grid| grid.source = replacement.clone());
            cx.notify();
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| assert!(!synced(view, cx)));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            cx.notify();
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| assert!(synced(view, cx)));
}

#[gpui::test]
fn a_pending_theme_save_blocks_window_close_until_it_finishes(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|window, cx| view.update(cx, |view, cx| view.choose_theme("BookiE Dark", window, cx)));
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.close_blocker(),
            Some("Settings are saving; wait for them to finish before closing the window")
        );
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert_eq!(view.close_blocker(), None));
}

#[gpui::test]
fn a_quick_quit_saves_the_chosen_theme(cx: &mut TestAppContext) {
    let mut child = cx.new_app();
    let (view, cx) = open(&mut child);
    cx.update(|window, cx| view.update(cx, |view, cx| view.choose_theme("BookiE Dark", window, cx)));
    assert!(view.read_with(cx, |view, _| view.fonts.save.is_some()));
    child.quit();
    assert_eq!(bookie_gpui::font_settings::load().theme, "BookiE Dark");
}

#[gpui::test]
fn a_pending_theme_save_prevents_starting_another_process(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.choose_theme("BookiE Dark", window, cx);
            view.open_new_window(cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Settings are saving; wait before opening a new window");
    });
}

#[gpui::test]
fn discard_confirmation_keeps_window_open_while_settings_are_saving(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.close_confirm = true;
            view.choose_theme("BookiE Dark", window, cx);
            view.discard_and_close(window, cx);
        });
    });
    view.read_with(cx, |view, _| {
        assert!(view.close_confirm);
        assert_eq!(
            view.status,
            "Settings are saving; wait for them to finish before closing the window"
        );
    });
}

#[gpui::test]
fn font_edits_save_once_after_typing_pauses(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.edit_fonts(|fonts| fonts.ui_family = "Inter".into(), cx);
            view.edit_fonts(|fonts| fonts.ui_family = "Inter Display".into(), cx);
        });
    });
    view.read_with(cx, |view, _| assert!(view.fonts.save.is_some()));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.fonts.save.is_none());
        assert_eq!(view.fonts.settings.ui_family, "Inter Display");
    });
}

#[gpui::test]
fn settings_font_inputs_keep_editable_values_and_show_defaults(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.open_settings_page(crate::keyboard_settings_ui::SettingsPage::Fonts, cx);
            view.edit_fonts(
                |fonts| {
                    fonts.ui_family.clear();
                    fonts.editor_family.clear();
                },
                cx,
            );
            cx.notify();
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(!view.font_inputs[0].read(cx).placeholder().is_empty());
        assert!(!view.font_inputs[1].read(cx).placeholder().is_empty());
        assert_eq!(view.font_inputs[0].read(cx).content(), "");
    });
    cx.update(|_, cx| {
        let input = view.read(cx).font_inputs[0].clone();
        input.update(cx, |input, cx| input.set_content("Test Font", cx));
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert_eq!(view.fonts.settings.ui_family, "Test Font"));
}

#[gpui::test]
fn result_grid_font_size_expands_rows_and_headers_and_resets(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(900.0), gpui::px(600.0)));
    let mut heights = |size| {
        view.update(cx, |view, cx| view.edit_fonts(|fonts| fonts.grid_size = size, cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.render_frame(cx);
            (
                window.find(("col-header", 0usize)).bounds().size.height,
                window.find(table_cell_id(0, 0)).bounds().size.height,
            )
        })
    };
    let default = heights(None);
    let enlarged = heights(Some(36.0));
    assert!(enlarged.0 > default.0);
    assert!(enlarged.1 > default.1);
    assert_eq!(heights(None), default);
}

#[gpui::test]
fn the_palette_opens_the_history_tab_and_a_status_chip_narrows_the_list(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("open history");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.tabs.current(), &bookie_gpui::shell::Tab::History)
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.history_page.status = bookie_app_services::statement_history::StatusFilter::Failed;
            cx.notify();
        })
    });
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.history_page.status,
            bookie_app_services::statement_history::StatusFilter::Failed
        )
    });
}

#[gpui::test]
fn the_palette_opens_the_settings_tab(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("open settings");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.tabs.current(), &bookie_gpui::shell::Tab::Settings)
    });
}

#[gpui::test]
fn a_search_typed_on_one_tab_is_not_left_in_the_find_box_of_the_next(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.filters(cx)
                .find
                .clone()
                .update(cx, |find, cx| find.set_content("Sample 99999", cx))
        })
    });
    cx.run_until_parked();

    cx.simulate_keystrokes("ctrl-t");
    cx.run_until_parked();

    view.read_with(cx, |view, cx| {
        assert_eq!(view.tabs.current(), &bookie_gpui::shell::Tab::Query);
        assert_eq!(
            view.filters(cx).find.read(cx).content(),
            "",
            "the Query result must not inherit the table's search"
        );
    });
}

#[gpui::test]
fn a_double_click_on_a_table_row_opens_the_active_column_for_editing(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.place_cursor(Some(Cursor { row: 0, column: 1 }), cx);
            view.edit_clicked_row(1, None, window, cx);
        })
    });
    view.read_with(cx, |view, cx| {
        let editing = view
            .cell_edit(cx)
            .active
            .as_ref()
            .expect("the double-clicked row opens its editor");
        assert_eq!((editing.row, editing.column), (1, 1));
    });
}

#[gpui::test]
fn a_failure_goes_to_the_notification_centre_without_moving_the_grid(cx: &mut TestAppContext) {
    use crate::notifications::NoticeKind;
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(800.0)));
    cx.run_until_parked();
    let before = cx.debug_bounds("grid-actions").expect("the strip is drawn");
    assert!(
        cx.debug_bounds("notifications").is_some(),
        "the bell is always in the status bar"
    );
    assert!(cx.debug_bounds("notifications-count").is_none());
    view.update(cx, |view, cx| {
        view.save.banner = Some(("Could not save: denied".into(), true));
        view.push_notice("Could not save: denied".into(), NoticeKind::Error, cx);
    });
    cx.run_until_parked();
    let after = cx.debug_bounds("grid-actions").expect("the strip is drawn");
    assert_eq!(before.origin.y, after.origin.y, "a failure must not push the grid down");
    let bell = cx.debug_bounds("notifications").expect("the bell is drawn");
    let status = cx.debug_bounds("status-bar").expect("the status bar is drawn");
    assert!(
        bell.origin.x + bell.size.width >= status.origin.x + status.size.width - gpui::px(16.0),
        "the bell sits at the bottom right"
    );
    assert!(
        cx.debug_bounds("notifications-count").is_some(),
        "the unread count shows"
    );
    cx.simulate_click(bell.center(), Default::default());
    cx.run_until_parked();
    let list = cx.debug_bounds("notifications-list").expect("the list opens");
    assert!(
        list.origin.y + list.size.height <= status.origin.y,
        "the list sits above the status bar"
    );
    assert_eq!(view.read_with(cx, |view, _| view.notices.items[0].id), 1);
    assert!(cx.debug_bounds("notice-1").is_some());
    let dismiss = cx
        .debug_bounds("dismiss-notice-1")
        .expect("each notice can be dismissed");
    cx.simulate_click(dismiss.center(), Default::default());
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert_eq!(view.notices.unread(), 0));
    assert!(cx.debug_bounds("notifications-count").is_none());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("notifications-list").is_none(),
        "Escape closes the list"
    );
}

#[gpui::test]
fn the_palette_opens_the_notification_list(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("show notifications");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert!(view.notices.open));
    assert!(cx.debug_bounds("notifications-list").is_some());
}

#[gpui::test]
fn home_opens_from_the_top_bar_and_is_not_a_tab(cx: &mut TestAppContext) {
    use bookie_gpui::shell::Tab;
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(800.0)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("tab-0").is_none(), "Home is not drawn in the tab strip");
    assert!(cx.debug_bounds("tab-1").is_some(), "work tabs are still drawn");
    let toolbar = cx.debug_bounds("main-toolbar").expect("the top bar is drawn");
    let home = cx.debug_bounds("home-button").expect("the top bar has a Home button");
    assert!(
        home.origin.x <= toolbar.origin.x + gpui::px(16.0),
        "Home sits at the far left of the top bar"
    );
    cx.simulate_click(home.center(), Default::default());
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert_eq!(view.tabs.current(), &Tab::Home));
    view.update(cx, |view, cx| {
        view.tabs.active = 1;
        view.tabs.close(1);
        cx.notify();
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.tabs.current(), &Tab::Home, "with no work tabs left, Home shows");
    });
    assert!(cx.debug_bounds("tab-0").is_none());
}

#[gpui::test]
fn home_marks_a_saved_production_connection_before_connecting(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        view.tabs.open_home();
        view.connections = vec![bookie_app_services::read_session::ConnectionSummary {
            id: uuid::Uuid::new_v4(),
            name: "Production orders".into(),
            driver_id: "postgres".into(),
            read_only: true,
            environment: bookie_core::Environment::Prod,
            color: None,
            group: None,
            tags: Vec::new(),
            location: Default::default(),
            last_opened_at: None,
        }];
        cx.notify();
    });
    for width in [760.0, 1500.0] {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(800.0)));
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
        let badge = cx.debug_bounds("environment-chip").expect("production chip");
        let row = cx.debug_bounds("home-connection-0").expect("saved connection row");
        assert!(
            row.contains(&badge.center()),
            "production badge is outside the row at {width}px"
        );
    }
}

#[gpui::test]
fn home_compact_layout_keeps_connection_details_and_shortcuts_in_bounds(cx: &mut TestAppContext) {
    use bookie_app_services::read_session::{ConnectionLocation, ConnectionSummary};
    use gpui_kit::test::TestWindowExt as _;

    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        view.tabs.open_home();
        view.connections = vec![ConnectionSummary {
            id: uuid::Uuid::new_v4(),
            name: "Production orders — primary region".into(),
            driver_id: "postgres".into(),
            read_only: true,
            environment: bookie_core::Environment::Prod,
            color: Some("red".into()),
            group: Some("transaction systems".into()),
            tags: vec!["regional production".into()],
            location: ConnectionLocation {
                host: "orders-primary.db.production.example.internal".into(),
                port: 5432,
                database: "orders_prod_eu_west_1".into(),
                socket: None,
            },
            last_opened_at: Some(chrono::Utc::now() - chrono::Duration::minutes(12)),
        }];
        cx.notify();
    });

    for width in [760.0, 1500.0] {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(800.0)));
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));

        let contains = |outer: gpui::Bounds<gpui::Pixels>, inner: gpui::Bounds<gpui::Pixels>| {
            inner.left() >= outer.left()
                && inner.right() <= outer.right()
                && inner.top() >= outer.top()
                && inner.bottom() <= outer.bottom()
        };

        let viewport = cx.debug_bounds("home-page-scroll").expect("Home viewport");
        let shortcuts = cx.debug_bounds("home-shortcuts-card").expect("Shortcuts card");
        assert!(
            contains(viewport, shortcuts),
            "Shortcuts extends past the Home viewport at {width}px"
        );

        let row = cx.debug_bounds("home-connection-0").expect("saved connection row");
        assert!(
            contains(viewport, row),
            "saved connection row extends past the Home viewport at {width}px"
        );
        for element in [
            "home-connection-name-0",
            "environment-chip",
            "home-connection-place-0",
            "home-connection-used-0",
            "home-connection-edit-0",
        ] {
            let bounds = cx
                .debug_bounds(element)
                .unwrap_or_else(|| panic!("{element} is rendered"));
            assert!(
                contains(row, bounds) && contains(viewport, bounds),
                "{element} escapes its saved-connection row at {width}px"
            );
        }
    }
}

#[gpui::test]
fn the_home_search_filters_saved_connections_by_name(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let summary = |name: &str, driver: &str| bookie_app_services::read_session::ConnectionSummary {
        id: uuid::Uuid::new_v4(),
        name: name.into(),
        driver_id: driver.into(),
        read_only: false,
        environment: bookie_core::Environment::Dev,
        color: None,
        group: None,
        tags: Vec::new(),
        location: Default::default(),
        last_opened_at: None,
    };
    view.update(cx, |view, cx| {
        view.tabs.open_home();
        view.connections = vec![
            summary("Billing replica", "postgres"),
            summary("Orders staging", "mysql"),
            summary("Orders production", "postgres"),
            summary("Local scratch", "sqlite"),
        ];
        cx.notify();
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("home-search").is_some(),
        "four connections offer a search"
    );
    for row in [
        "home-connection-0",
        "home-connection-1",
        "home-connection-2",
        "home-connection-3",
    ] {
        assert!(cx.debug_bounds(row).is_some(), "{row} shows before searching");
    }
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let input = view.home_focus.search.clone().expect("search");
            input.update(cx, |input, cx| input.set_content("orders", cx));
        })
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("home-connection-0").is_none());
    assert!(cx.debug_bounds("home-connection-1").is_some());
    assert!(cx.debug_bounds("home-connection-2").is_some());
    assert!(cx.debug_bounds("home-connection-3").is_none());
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let input = view.home_focus.search.clone().expect("search");
            input.update(cx, |input, cx| input.set_content("sqlite", cx));
        })
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("home-connection-3").is_some(),
        "the driver name matches too"
    );
    assert!(cx.debug_bounds("home-connection-1").is_none());
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.privacy_mode = true;
            let input = view.home_focus.search.clone().expect("search");
            input.update(cx, |input, cx| input.set_content("billing", cx));
        })
    });
    cx.run_until_parked();
    for row in [
        "home-connection-0",
        "home-connection-1",
        "home-connection-2",
        "home-connection-3",
    ] {
        assert!(
            cx.debug_bounds(row).is_none(),
            "privacy mode hides {row}: a real name must not match"
        );
    }
}

fn home_with_connections(
    cx: &mut TestAppContext,
    window: gpui::Size<gpui::Pixels>,
    count: u128,
) -> &mut VisualTestContext {
    use gpui_kit::test::TestWindowExt;
    let (view, cx) = open(cx);
    cx.simulate_resize(window);
    view.update(cx, |view, cx| {
        view.tabs.open_home();
        view.connections = (0..count)
            .map(|index| bookie_app_services::read_session::ConnectionSummary {
                id: uuid::Uuid::from_u128(index + 1),
                name: format!("Connection {index}"),
                driver_id: "postgres".into(),
                read_only: false,
                environment: bookie_core::Environment::Local,
                color: None,
                group: None,
                tags: Vec::new(),
                location: Default::default(),
                last_opened_at: None,
            })
            .collect();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    cx
}

fn scroll_home_down(cx: &mut VisualTestContext, window: gpui::Size<gpui::Pixels>) {
    use gpui_kit::test::TestWindowExt;
    let inside = gpui::point(window.width * 0.7, window.height * 0.6);
    cx.simulate_mouse_move(inside, None, Default::default());
    cx.simulate_event(gpui::ScrollEvent {
        position: inside,
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-3000.0))),
        modifiers: Default::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
}

fn default_window() -> gpui::Size<gpui::Pixels> {
    let (width, height) = bookie_gpui::window_geometry::initial_size(1920.0, 1080.0);
    gpui::size(gpui::px(width), gpui::px(height))
}

fn assert_home_scrolls_to_the_last_connection(cx: &mut TestAppContext, window: gpui::Size<gpui::Pixels>) {
    let cx = home_with_connections(cx, window, 40);
    let before = cx.debug_bounds("home-connection-39").expect("last connection exists");
    scroll_home_down(cx, window);
    let after = cx
        .debug_bounds("home-connection-39")
        .expect("last connection exists after scrolling");
    assert!(
        after.origin.y < before.origin.y,
        "scrolling moves the last connection into view"
    );
    assert!(
        after.origin.y + after.size.height < window.height,
        "last connection is reachable"
    );
}

#[gpui::test]
fn home_rows_show_the_connection_colour_and_when_it_was_last_used(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (view, cx) = open(cx);
    cx.simulate_resize(default_window());
    view.update(cx, |view, cx| {
        view.tabs.open_home();
        view.connections = (0..2u128)
            .map(|index| bookie_app_services::read_session::ConnectionSummary {
                id: uuid::Uuid::from_u128(index + 1),
                name: format!("Connection {index}"),
                driver_id: "postgres".into(),
                read_only: false,
                environment: bookie_core::Environment::Local,
                color: (index == 0).then(|| "red".to_owned()),
                group: None,
                tags: Vec::new(),
                location: Default::default(),
                last_opened_at: (index == 0).then(|| chrono::Utc::now() - chrono::Duration::hours(2)),
            })
            .collect();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.debug_bounds("home-connection-colour-0").is_some(),
        "a coloured connection shows its dot"
    );
    assert!(
        cx.debug_bounds("home-connection-used-0").is_some(),
        "an opened connection shows its last use"
    );
    assert!(
        cx.debug_bounds("home-connection-colour-1").is_none(),
        "no colour, no dot"
    );
    assert!(
        cx.debug_bounds("home-connection-used-1").is_none(),
        "never opened, no last use"
    );
}

#[gpui::test]
fn home_scrolls_to_the_last_saved_connection(cx: &mut TestAppContext) {
    assert_home_scrolls_to_the_last_connection(cx, gpui::size(gpui::px(1000.0), gpui::px(500.0)));
}

#[gpui::test]
fn home_scrolls_to_the_last_saved_connection_in_the_default_window(cx: &mut TestAppContext) {
    assert_home_scrolls_to_the_last_connection(cx, default_window());
}

#[gpui::test]
fn a_short_home_list_fits_the_default_window_and_does_not_scroll(cx: &mut TestAppContext) {
    let window = default_window();
    let cx = home_with_connections(cx, window, 3);
    let first = cx.debug_bounds("home-connection-0").expect("first connection");
    let last = cx.debug_bounds("home-connection-2").expect("last connection");
    assert!(
        last.origin.y + last.size.height < window.height,
        "every connection is visible"
    );
    scroll_home_down(cx, window);
    assert_eq!(
        cx.debug_bounds("home-connection-0").expect("first connection").origin,
        first.origin,
        "a list that fits does not move"
    );
}

#[gpui::test]
fn the_home_new_query_button_can_be_reached_and_activated_by_keyboard(cx: &mut TestAppContext) {
    use gpui_kit::test::{TestQueryExt, TestWindowExt};
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(800.0)));
    cx.update(|window, _| window.activate_window());
    view.update(cx, |view, cx| {
        view.tabs.open_home();
        cx.notify();
    });
    cx.run_until_parked();
    for _ in 0..60 {
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        let focused = cx.update(|window, cx| {
            window.render_frame(cx);
            window
                .try_find_by_label("New query")
                .is_some_and(|item| item.focused() == Some(true))
        });
        if focused {
            let keystroke = gpui::Keystroke::parse("enter").unwrap();
            cx.simulate_event(gpui::KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            cx.simulate_event(gpui::KeyUpEvent { keystroke });
            cx.run_until_parked();
            view.read_with(cx, |view, _| {
                assert_eq!(view.tabs.current(), &bookie_gpui::shell::Tab::Query)
            });
            return;
        }
    }
    panic!("Tab never reached the Home New query button");
}

#[gpui::test]
fn every_home_shortcut_is_reachable_by_tab(cx: &mut TestAppContext) {
    use gpui_kit::test::{TestQueryExt, TestWindowExt};
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(800.0)));
    cx.update(|window, _| window.activate_window());
    view.update(cx, |view, cx| {
        view.tabs.open_home();
        cx.notify();
    });
    cx.run_until_parked();

    let mut remaining = vec!["New query", "Connection status", "Command palette"];
    for _ in 0..60 {
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        let focused = cx.update(|window, cx| {
            window.render_frame(cx);
            remaining.iter().copied().find(|label| {
                window
                    .try_find_by_label(label)
                    .is_some_and(|item| item.focused() == Some(true))
            })
        });
        if let Some(label) = focused {
            remaining.retain(|candidate| *candidate != label);
            if label == "Connection status" || label == "Command palette" {
                let keystroke = gpui::Keystroke::parse("enter").unwrap();
                cx.simulate_event(gpui::KeyDownEvent {
                    keystroke: keystroke.clone(),
                    is_held: false,
                    prefer_character_input: false,
                });
                cx.simulate_event(gpui::KeyUpEvent { keystroke });
                cx.run_until_parked();
                view.read_with(cx, |view, _| {
                    if label == "Connection status" {
                        assert_eq!(view.status, "No active database connection");
                    } else {
                        assert!(view.palette.open);
                    }
                });
                if label == "Command palette" && !remaining.is_empty() {
                    cx.simulate_keystrokes("escape");
                    cx.run_until_parked();
                }
            }
        }
        if remaining.is_empty() {
            return;
        }
    }
    panic!("Tab never reached these Home shortcuts: {remaining:?}");
}

#[gpui::test]
fn keyboard_focus_reveals_saved_connections_below_home_viewport(cx: &mut TestAppContext) {
    use gpui_kit::test::{TestQueryExt, TestWindowExt};
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1000.0), gpui::px(500.0)));
    cx.update(|window, _| window.activate_window());
    view.update(cx, |view, cx| {
        view.tabs.open_home();
        view.connections = (0..40)
            .map(|index| bookie_app_services::read_session::ConnectionSummary {
                id: uuid::Uuid::from_u128(index + 1),
                name: format!("Connection {index}"),
                driver_id: "postgres".into(),
                read_only: false,
                environment: bookie_core::Environment::Local,
                color: None,
                group: None,
                tags: Vec::new(),
                location: Default::default(),
                last_opened_at: None,
            })
            .collect();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    let mut reached = false;
    for _ in 0..160 {
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
        reached = cx.update(|window, _| {
            window
                .try_find_by_label("Connection 39 · postgres")
                .is_some_and(|item| item.focused() == Some(true))
        });
        if reached {
            break;
        }
    }
    assert!(reached, "the last saved connection can be focused with Tab");
    let row = cx.debug_bounds("home-connection-39").expect("last connection exists");
    let viewport = cx
        .debug_bounds("home-page-scroll")
        .expect("home scroll viewport exists");
    assert!(
        row.top() >= viewport.top() && row.bottom() <= viewport.bottom(),
        "the focused connection is inside the viewport: {row:?}, {viewport:?}"
    );
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    let focused_edit = cx
        .update(|window, _| {
            window
                .find_all_by_label("Edit connection")
                .into_iter()
                .find(|item| item.focused() == Some(true))
        })
        .expect("the next Tab focuses an edit action");
    let row = cx.debug_bounds("home-connection-39").expect("last connection exists");
    assert!(
        row.contains(&focused_edit.bounds().center()),
        "the focused edit action belongs to the last connection"
    );
    assert!(
        row.top() >= viewport.top() && row.bottom() <= viewport.bottom(),
        "the focused edit action remains visible"
    );
}

#[gpui::test]
fn home_without_work_tabs_hides_the_empty_tab_strip(cx: &mut TestAppContext) {
    use bookie_gpui::shell::Tab;
    use gpui_kit::test::TestWindowExt;
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        view.tabs.items = vec![Tab::Home];
        view.tabs.active = 0;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.debug_bounds("workspace-tabs").is_none(),
        "no empty strip on bare Home"
    );
    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.tabs.open_home();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.debug_bounds("workspace-tabs").is_some(),
        "the strip returns when a work tab exists, even with Home active"
    );
}

#[gpui::test]
fn status_only_failures_and_completions_reach_the_notification_centre(cx: &mut TestAppContext) {
    use crate::notifications::NoticeKind;
    let (view, cx) = open(cx);
    view.update(cx, |view, _| {
        let before = view.notices.items.len();
        view.report_success("Exported 2 connections; passwords and SSH secrets were omitted".into());
        view.report_failure("save font settings", "disk full");
        view.report_failure("save keyboard shortcuts", "read-only file system");
        let added = &view.notices.items[..view.notices.items.len() - before];
        assert_eq!(added.len(), 3);
        assert_eq!(added[2].kind, NoticeKind::Success);
        assert!(added[..2].iter().all(|notice| notice.kind == NoticeKind::Error));
        assert!(added[1].text.starts_with("Could not save font settings"));
        assert_eq!(view.status, added[0].text);
    });
}

#[gpui::test]
fn backup_and_save_planning_outcomes_reach_the_notification_centre(cx: &mut TestAppContext) {
    use crate::notifications::NoticeKind;
    let (view, cx) = open(cx);
    view.update(cx, |view, _| {
        view.finish_backup(Ok(()), false, "/tmp/backup.sql");
        view.finish_backup(Err("disk full".into()), false, "/tmp/backup.sql");
        let kinds: Vec<_> = view.notices.items.iter().map(|notice| notice.kind).collect();
        assert_eq!(kinds, [NoticeKind::Error, NoticeKind::Success]);
        assert_eq!(view.status, "disk full");
    });
}

#[gpui::test]
fn middle_clicking_a_work_tab_closes_it(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(800.0)));
    cx.run_until_parked();
    let before = view.read_with(cx, |view, _| view.tabs.items.len());
    let tab = cx.debug_bounds("tab-1").expect("a work tab is drawn");
    cx.simulate_mouse_down(tab.center(), gpui::MouseButton::Middle, Default::default());
    cx.simulate_mouse_up(tab.center(), gpui::MouseButton::Middle, Default::default());
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert_eq!(view.tabs.items.len(), before - 1));
}
