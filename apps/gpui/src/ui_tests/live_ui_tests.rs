use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Instant;

use gpui::TestAppContext;
use gpui_kit::test::{TestQueryExt, TestWindowExt};

use crate::GridView;
use crate::text_input;
use crate::ui_tests::open;
use crate::ui_tests::test_kit::{NARROW, WIDE, add_rooted_grid, orders, until};
use bookie_core::TableInfo;
use bookie_gpui::model::{Cell, ColumnMeta, Diff, FindResult, Predicate};
use bookie_gpui::shell::table_info;
use bookie_gpui::source::{ResultSource, Source};
use tokio_util::sync::CancellationToken;

struct BorrowedDetailSource {
    columns: Vec<ColumnMeta>,
    cells: Vec<Cell>,
    row_copies: Arc<AtomicUsize>,
}

impl ResultSource for BorrowedDetailSource {
    fn columns(&self) -> &[ColumnMeta] {
        &self.columns
    }

    fn editable(&self) -> bool {
        true
    }

    fn total(&self) -> u64 {
        1
    }

    fn row(&self, index: u64) -> Vec<Cell> {
        self.row_copies.fetch_add(1, Ordering::Relaxed);
        if index == 0 { self.cells.clone() } else { Vec::new() }
    }

    fn row_ref(&self, index: u64) -> Option<&[Cell]> {
        (index == 0).then_some(&self.cells)
    }

    fn find(&self, _: &str, _: usize, _: &CancellationToken) -> Result<FindResult, &'static str> {
        Err("unused")
    }

    fn filter(&self, _: &Predicate, _: &CancellationToken) -> Result<Vec<u32>, &'static str> {
        Err("unused")
    }

    fn compare(&self, _: bool, _: &CancellationToken) -> Result<Diff, &'static str> {
        Err("unused")
    }
}

#[gpui::test]
fn f3_toggles_a_detail_panel_that_follows_the_active_cell(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("down right right right");
    view.read_with(cx, |view, _| assert!(!view.detail_open));
    cx.simulate_keystrokes("f3");
    view.read_with(cx, |view, cx| {
        assert!(view.detail_open);
        let (name, detail) = view.detail_target(cx).expect("a cell is active");
        assert_eq!(name, "typed");
        let bookie_gpui::detail::Detail::Hex { lines, total, .. } = detail else {
            panic!("row 1 holds bytes");
        };
        assert_eq!(total, 4);
        assert_eq!(lines[0].hex, "de ad be ef");
    });
    cx.simulate_keystrokes("down");
    view.read_with(cx, |view, cx| {
        let (_, detail) = view.detail_target(cx).expect("still active");
        assert!(matches!(detail, bookie_gpui::detail::Detail::Text(text) if text == "2026-11-04"));
    });
    cx.simulate_keystrokes("f3");
    view.read_with(cx, |view, _| assert!(!view.detail_open));
}

#[gpui::test]
fn large_cell_details_stay_bounded_and_reject_over_limit_edits_without_copying_the_row(cx: &mut TestAppContext) {
    let row_copies = Arc::new(AtomicUsize::new(0));
    let source: Source = Arc::new(BorrowedDetailSource {
        columns: vec![ColumnMeta {
            name: "payload".into(),
            width: 120.0,
            numeric: false,
            data_type: "text".into(),
            primary_key: false,
        }],
        cells: vec![Cell::Text("x".repeat(1024 * 1024 + 1))],
        row_copies: row_copies.clone(),
    });
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| GridView::with_source(source.clone(), Instant::now(), window, cx));
    cx.update(|window, cx| {
        let focus = view.read(cx).table_focus(cx);
        window.focus(&focus, cx);
    });
    view.update(cx, |view, cx| {
        view.update_grid(cx, |grid| {
            grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 0 })
        });
        view.toggle_detail();
        cx.notify();
    });
    cx.run_until_parked();
    row_copies.store(0, Ordering::Relaxed);

    cx.update(|window, cx| window.render_frame(cx));
    let detail = view.read_with(cx, |view, cx| {
        view.detail_target(cx).expect("selected cell has detail").1
    });
    assert!(matches!(detail, bookie_gpui::detail::Detail::TruncatedText(preview) if preview.chars().count() == 512));
    assert!(cx.debug_bounds("cell-detail-preview-note").is_some());
    assert_eq!(
        row_copies.load(Ordering::Relaxed),
        0,
        "rendering the detail must borrow the live row"
    );

    cx.simulate_keystrokes("alt-enter");
    cx.run_until_parked();
    assert_eq!(
        row_copies.load(Ordering::Relaxed),
        0,
        "an oversized editor request must be rejected before cloning the row"
    );
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).active.is_none());
        assert!(view.status.contains("1 MiB"));
    });

    view.update(cx, |view, cx| {
        view.click_row(0, false, cx);
        view.copy_selection(false, cx);
    });
    cx.run_until_parked();
    let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), Some("x".repeat(1024 * 1024 + 1).as_str()));
}

#[gpui::test]
fn over_budget_tsv_leaves_the_clipboard_unchanged_for_both_copy_actions(cx: &mut TestAppContext) {
    let source = Arc::new(BorrowedDetailSource {
        columns: vec![bookie_gpui::model::synthetic_columns()[1].clone()],
        cells: vec![Cell::Text(
            "x".repeat(bookie_app_services::result_copy::MAX_COPY_BYTES + 1),
        )],
        row_copies: Arc::new(AtomicUsize::new(0)),
    });
    let (view, cx) = add_rooted_grid(cx, |window, cx| {
        GridView::with_source(source, Instant::now(), window, cx)
    });
    for column_only in [false, true] {
        let item = cx.update(|_, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("keep this".into()));
            view.update(cx, |view, cx| {
                view.click_row(0, false, cx);
                if column_only {
                    view.copy_column_values(0, cx);
                } else {
                    view.copy_selection(false, cx);
                }
            });
            cx.read_from_clipboard().and_then(|item| item.text())
        });
        assert_eq!(item.as_deref().map(str::len), Some("keep this".len()));
        assert_eq!(item.as_deref(), Some("keep this"));
        cx.run_until_parked();
        let item = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(item.as_deref(), Some("keep this"));
    }
}

#[gpui::test]
fn near_limit_tsv_copy_returns_to_the_ui_before_encoding_finishes(cx: &mut TestAppContext) {
    let source = Arc::new(BorrowedDetailSource {
        columns: vec![bookie_gpui::model::synthetic_columns()[1].clone()],
        cells: vec![Cell::Text("x".repeat(bookie_app_services::result_copy::MAX_COPY_BYTES))],
        row_copies: Arc::new(AtomicUsize::new(0)),
    });
    let (view, cx) = add_rooted_grid(cx, |window, cx| {
        GridView::with_source(source, Instant::now(), window, cx)
    });
    cx.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("keep until the copy completes".into()));
    });

    view.update(cx, |view, cx| {
        view.click_row(0, false, cx);
        view.copy_selection(false, cx);
        assert_eq!(view.status, "Preparing clipboard copy…");
    });
    assert_eq!(
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .as_deref(),
        Some("keep until the copy completes")
    );

    cx.run_until_parked();
    let copied = cx
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .expect("near-limit TSV copy completes");
    assert_eq!(copied.len(), bookie_app_services::result_copy::MAX_COPY_BYTES);
    assert!(copied.bytes().all(|byte| byte == b'x'));
}

#[gpui::test]
fn copy_column_values_copies_one_value_per_line(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let rows = view.update(cx, |view, cx| {
        let rows = view.page_window(cx).end - view.page_window(cx).start;
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("keep until the copy completes".into()));
        view.copy_column_values(0, cx);
        assert_eq!(view.status, "Preparing clipboard copy…");
        rows
    });
    assert_eq!(
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .as_deref(),
        Some("keep until the copy completes")
    );
    cx.run_until_parked();
    let copied = cx
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .expect("the column is copied");
    assert!(rows > 1, "the fixture page has several rows");
    assert_eq!(copied.lines().count() as u64, rows);
    assert!(!copied.contains('\t'), "one column has no tab separators");
    view.read_with(cx, |view, _| {
        assert!(view.status.starts_with(&format!("Copied {rows} ")))
    });
}

#[gpui::test]
fn a_stale_column_copy_action_leaves_the_clipboard_alone_in_compare_mode(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("unchanged".into()));
        view.update_grid(cx, |grid| {
            grid.compare = Some(std::sync::Arc::new(bookie_gpui::model::Diff {
                summary: Default::default(),
                rows: Vec::new(),
                capped: false,
            }))
        });
        view.copy_column_values(0, cx);
    });
    let text = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(text.as_deref(), Some("unchanged"));
}

#[gpui::test]
fn a_rebound_shortcut_replaces_the_default_one(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let keymap = bookie_gpui::keymap::Keymap::from_overrides(r#"{"toggle-sidebar":"alt-b"}"#).expect("keymap");
    view.update(cx, |view, _| view.keymap = keymap);
    let before = view.read_with(cx, |view, _| view.sidebar.open);
    cx.simulate_keystrokes("ctrl-b");
    view.read_with(cx, |view, _| {
        assert_eq!(view.sidebar.open, before, "the old chord is free")
    });
    cx.simulate_keystrokes("alt-b");
    view.read_with(cx, |view, _| assert_eq!(view.sidebar.open, !before));
}

#[gpui::test]
fn clicking_another_table_of_a_live_connection_loads_it_into_the_grid(cx: &mut TestAppContext) {
    let orders_copy = orders();
    use bookie_gpui::live::{LiveTable, Origin};
    let origin = Origin::File(orders_copy.to_path_buf());
    let table = std::sync::Arc::new(
        LiveTable::load(
            &origin,
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            100,
        )
        .expect("load"),
    );
    cx.update(text_input::bind_keys);
    let (view, cx) = add_rooted_grid(cx, move |window, cx| {
        let mut view = GridView::with_source(table.clone(), Instant::now(), window, cx);
        view.attach_live(table.clone(), cx);
        view
    });
    view.read_with(cx, |view, cx| {
        assert_eq!(*view.grid_table(), table_info("orders"));
        assert_eq!(view.catalog.tables, [table_info("customers"), table_info("orders")]);
        assert_eq!(view.grid(cx).source.total(), 6);
        assert!(
            view.grid(cx)
                .source
                .origin()
                .contains("page order may change; rows may be skipped or repeated")
        );
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_table_named(&table_info("customers"), window, cx)
        })
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(*view.grid_table(), table_info("customers"));
        assert_eq!(view.grid(cx).source.total(), 2);
        assert_eq!(view.grid(cx).source.columns().len(), 2);
        assert_eq!(
            view.tabs.current(),
            &bookie_gpui::shell::Tab::Table(table_info("customers"))
        );
        assert!(
            view.grid(cx)
                .source
                .origin()
                .contains("page order may change; rows may be skipped or repeated")
        );
        assert!(view.status.is_empty(), "{}", view.status);
    });
}

#[gpui::test]
fn a_table_row_can_be_shown_vertically_and_counted_exactly(cx: &mut TestAppContext) {
    let orders_copy = orders();
    use bookie_gpui::live::{LiveTable, Origin};
    let table = std::sync::Arc::new(
        LiveTable::load(
            &Origin::File(orders_copy.to_path_buf()),
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            100,
        )
        .expect("load orders"),
    );
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = GridView::with_source(table.clone(), Instant::now(), window, cx);
        view.attach_live(table.clone(), cx);
        view
    });

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 0 })
            });
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text("edited Ada".into()))
            });
            view.run_palette_id("show-row-vertically", window, cx);
            assert!(view.row_detail_open);
            let fields = view.row_detail_target("", false, cx).expect("selected row details");
            assert_eq!(fields.len(), 5);
            assert_eq!(fields[0], (0, "id".into(), "1".into(), false));
            assert_eq!(fields[1], (1, "customer".into(), "edited Ada".into(), false));
            assert_eq!(
                view.row_detail_target("edited", false, cx).expect("filtered row"),
                [fields[1].clone()]
            );
            assert_eq!(
                view.grid(cx).source.row(0)[1],
                bookie_gpui::model::Cell::Text("Ada".into())
            );
            assert_eq!(
                view.cell_edit(cx).edits.get(&(0, 1)),
                Some(&bookie_gpui::model::Cell::Text("edited Ada".into()))
            );
            view.row_detail_filter
                .update(cx, |filter, cx| filter.set_content("edited", cx));
            cx.notify();
            assert_eq!(
                view.row_detail_target("edited", false, cx)
                    .expect("filtered fixture row"),
                [fields[1].clone()]
            );
            view.run_palette_id("count-table-rows", window, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.debug_bounds("row-detail-field-1").is_some(),
        "staged fixture value matches"
    );
    assert!(
        cx.debug_bounds("row-detail-field-0").is_none(),
        "unmatched fixture field is hidden"
    );
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Database table orders has 6 rows at count time")
    });
}

#[gpui::test]
fn a_table_count_cannot_replace_status_after_the_filter_changes(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    view.update(cx, |view, cx| {
        view.count_table_rows(cx);
        let table = view.grid_table().clone();
        view.update_server_filter(cx, |server| server.applied.push((table, "id = 1".into(), None)));
        view.status = "Filtered table".into();
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert_eq!(view.status, "Filtered table"));
}

#[gpui::test]
fn hidden_query_results_do_not_shrink_the_connection_sidebar(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(900.0), gpui::px(800.0)));
    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.sidebar.open = true;
        view.sidebar.width = 480.0;
        view.detail_open = true;
        view.panel.open = false;
        cx.notify();
    });
    cx.run_until_parked();
    let handle = cx.debug_bounds("sidebar-resize").expect("sidebar resize handle");
    assert!(
        handle.origin.x >= gpui::px(470.0),
        "closed results should not narrow the sidebar"
    );
    view.update(cx, |view, cx| {
        view.panel.open = true;
        view.panel.view = bookie_gpui::shell::ResultView::Messages;
        cx.notify();
    });
    cx.run_until_parked();
    let handle = cx.debug_bounds("sidebar-resize").expect("sidebar resize handle");
    assert!(
        handle.origin.x >= gpui::px(470.0),
        "messages should not narrow the sidebar"
    );
    view.update(cx, |view, cx| {
        view.sync_grid_owner(cx);
        view.add_run(None, cx);
        view.panel.view = bookie_gpui::shell::ResultView::Table;
        cx.notify();
    });
    cx.run_until_parked();
    let grid = cx.debug_bounds("grid-table-viewport").expect("query grid is rendered");
    assert!(
        grid.size.width >= gpui::px(300.0),
        "query grid width: {:?}",
        grid.size.width
    );
}

#[gpui::test]
fn a_window_too_narrow_for_both_panels_gives_the_grid_its_minimum_and_the_toggle_brings_the_sidebar_back(
    cx: &mut TestAppContext,
) {
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(760.0), gpui::px(800.0)));
    view.update(cx, |view, cx| {
        view.tabs.open_table(&view.grid_table().clone());
        view.sidebar.open = true;
        view.detail_open = true;
        cx.notify();
    });
    cx.run_until_parked();
    let grid = cx.debug_bounds("grid-table-viewport").expect("grid is rendered");
    assert!(
        grid.size.width >= gpui::px(bookie_gpui::theme::size::GRID_PREFERRED_MIN_WIDTH - 24.0),
        "grid width: {:?}",
        grid.size.width
    );
    assert!(cx.debug_bounds("detail-sidebar").is_some());
    assert!(
        cx.debug_bounds("sidebar-open-top-left").is_some(),
        "the toolbar offers to show the sidebar"
    );
    view.read_with(cx, |view, cx| assert!(view.sidebar.open && !view.sidebar_visible(cx)));
    view.update(cx, |view, cx| {
        view.toggle_sidebar(cx);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("detail-sidebar").is_none());
    assert!(cx.debug_bounds("sidebar-resize").is_some());
    view.read_with(cx, |view, cx| assert!(view.sidebar_visible(cx)));
}

#[gpui::test]
fn a_narrow_window_keeps_the_grid_usable_with_both_sidebars_open(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(900.0), gpui::px(800.0)));
    view.update(cx, |view, cx| {
        view.tabs.open_table(&view.grid_table().clone());
        view.sidebar.open = true;
        view.sidebar.width = 480.0;
        view.detail_open = true;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    let grid = cx.debug_bounds("grid-table-viewport").expect("grid is rendered");
    assert!(grid.size.width >= gpui::px(300.0), "grid width: {:?}", grid.size.width);
    assert!(cx.debug_bounds("detail-sidebar").is_some());
    view.read_with(cx, |view, _| assert_eq!(view.sidebar.width, 480.0));
    cx.simulate_keystrokes("f3");
    cx.run_until_parked();
    assert!(cx.debug_bounds("detail-sidebar").is_none());
    let handle = cx.debug_bounds("sidebar-resize").expect("sidebar resize handle");
    assert!(
        handle.origin.x >= gpui::px(470.0),
        "closing details restores the chosen width"
    );
    cx.simulate_keystrokes("f3");
    cx.run_until_parked();
    assert!(cx.debug_bounds("detail-sidebar").is_some());
    cx.simulate_resize(gpui::size(gpui::px(1500.0), gpui::px(800.0)));
    cx.run_until_parked();
    let handle = cx.debug_bounds("sidebar-resize").expect("sidebar resize handle");
    assert!(handle.origin.x >= gpui::px(470.0), "the chosen sidebar width returns");
    view.read_with(cx, |view, _| assert_eq!(view.sidebar.width, 480.0));
}

#[gpui::test]
fn cell_and_row_details_open_in_a_sidebar_right_of_the_grid(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1200.0), gpui::px(800.0)));
    for row_detail in [false, true] {
        view.update(cx, |view, cx| {
            view.tabs.open_table(&view.grid_table().clone());
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 0 })
            });
            view.detail_open = !row_detail;
            view.row_detail_open = row_detail;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
        let grid = cx.debug_bounds("grid-table-viewport").expect("grid is rendered");
        let sidebar = cx.debug_bounds("detail-sidebar").expect("detail sidebar is rendered");
        let panel = cx
            .debug_bounds(if row_detail { "row-detail" } else { "cell-detail" })
            .expect("detail panel is rendered");
        assert!(
            sidebar.origin.x >= grid.origin.x + grid.size.width,
            "{row_detail}: {sidebar:?} {grid:?}"
        );
        assert!(sidebar.origin.y <= grid.origin.y, "{row_detail}: {sidebar:?} {grid:?}");
        assert!(
            sidebar.origin.y + sidebar.size.height >= grid.origin.y + grid.size.height,
            "{row_detail}: {sidebar:?} {grid:?}"
        );
        assert!(panel.origin.x >= sidebar.origin.x && panel.size.width <= sidebar.size.width);
    }
    view.update(cx, |view, cx| {
        view.detail_open = false;
        view.row_detail_open = false;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("detail-sidebar").is_none());
}

#[gpui::test]
fn row_inspector_filter_and_hide_null_are_keyboard_accessible_and_follow_the_active_row(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1100.0), gpui::px(800.0)));
    view.update(cx, |view, cx| {
        view.tabs.open_table(&view.grid_table().clone());
        view.update_grid(cx, |grid| {
            grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 0 })
        });
        view.row_detail_open = true;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, _| {
        assert!(view.row_detail_open);
        assert_eq!(
            view.tabs.current(),
            &bookie_gpui::shell::Tab::Table(view.grid_table().clone())
        );
    });
    cx.update(|window, cx| window.render_frame(cx));
    let wide_panel = cx.debug_bounds("row-detail").expect("row inspector is rendered");
    let wide_filter = cx.debug_bounds("row-detail-filter").expect("field filter is rendered");
    let wide_hide_null = cx
        .debug_bounds("row-detail-hide-null")
        .expect("NULL toggle is rendered");
    assert!(wide_panel.size.width > gpui::px(0.0));
    assert!(wide_filter.origin.x + wide_filter.size.width <= wide_hide_null.origin.x);
    cx.simulate_resize(gpui::size(gpui::px(500.0), gpui::px(520.0)));
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    let panel = cx
        .debug_bounds("row-detail")
        .expect("row inspector remains rendered when narrow");
    let filter_bounds = cx.debug_bounds("row-detail-filter").expect("field filter is rendered");
    let hide_null_bounds = cx
        .debug_bounds("row-detail-hide-null")
        .expect("NULL toggle is rendered");
    assert!(filter_bounds.origin.x >= panel.origin.x);
    assert!(filter_bounds.origin.x + filter_bounds.size.width <= hide_null_bounds.origin.x);
    assert!(hide_null_bounds.origin.x + hide_null_bounds.size.width <= panel.origin.x + panel.size.width);
    cx.update(|window, cx| {
        let filter = view.read(cx).row_detail_filter.clone();
        window.focus(&filter.read(cx).focus_handle_for_tests(), cx);
    });
    cx.simulate_input("Sample 0");
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.debug_bounds("row-detail-field-1").is_some(),
        "matching value is rendered"
    );
    assert!(
        cx.debug_bounds("row-detail-field-0").is_none(),
        "non-matching field is hidden"
    );
    cx.update(|window, cx| window.focus_next(cx));
    let keystroke =
        cx.update(|_, cx| gpui::Keystroke::parse_with_os("space", cx.platform_info().os).expect("space keystroke"));
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.row_detail_hide_null);
        assert_eq!(
            view.row_detail_target("sample 0", true, cx)
                .expect("selected row")
                .len(),
            1
        );
        assert!(
            view.row_detail_target("", true, cx)
                .expect("selected row")
                .iter()
                .all(|(column, _, _, _)| *column != 2)
        );
    });
    view.update(cx, |view, cx| {
        view.update_grid(cx, |grid| {
            grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 1, column: 0 })
        });
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.debug_bounds("row-detail-field-1").is_none(),
        "filter follows the active row"
    );
    assert!(
        cx.debug_bounds("row-detail-empty").is_some(),
        "empty matches are explained"
    );
    view.read_with(cx, |view, cx| {
        assert!(
            view.row_detail_target("sample 0", true, cx)
                .expect("selected row")
                .is_empty()
        );
        assert!(
            view.row_detail_target("", false, cx)
                .expect("selected row")
                .iter()
                .any(|(column, _, value, _)| *column == 2 && value == "FALSE")
        );
    });
}

#[gpui::test]
fn a_selected_table_row_copies_as_tsv_csv_json_and_insert(cx: &mut TestAppContext) {
    let orders_copy = orders();
    assert!(std::process::Command::new("python3")
        .args(["-c", "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.execute('ALTER TABLE orders ADD COLUMN generated_total REAL GENERATED ALWAYS AS (total * 2) VIRTUAL'); c.commit()"])
        .arg(orders_copy.as_ref())
        .status()
        .expect("add a generated column to the private fixture")
        .success());
    use bookie_app_services::result_copy::CopyFormat;
    use bookie_gpui::live::{LiveTable, Origin};
    let table = std::sync::Arc::new(
        LiveTable::load(
            &Origin::File(orders_copy.to_path_buf()),
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            100,
        )
        .expect("load orders"),
    );
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = GridView::with_source(table.clone(), Instant::now(), window, cx);
        view.attach_live(table.clone(), cx);
        view
    });
    view.update(cx, |view, cx| view.click_row(0, false, cx));
    let copied =
        |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));

    cx.update(|_, cx| view.update(cx, |view, cx| view.copy_selection(false, cx)));
    cx.run_until_parked();
    assert!(copied(cx).is_some_and(|text| text.starts_with("1\tAda\t10.5\t1\tfirst")));
    cx.update(|_, cx| view.update(cx, |view, cx| view.copy_selection_as(CopyFormat::Csv, cx)));
    cx.run_until_parked();
    assert!(copied(cx).is_some_and(|text| {
        text.lines()
            .nth(1)
            .is_some_and(|row| row.starts_with("1,Ada,10.5,1,first"))
    }));
    cx.update(|_, cx| view.update(cx, |view, cx| view.copy_selection_as(CopyFormat::Json, cx)));
    cx.run_until_parked();
    let json: serde_json::Value = serde_json::from_str(&copied(cx).expect("JSON clipboard")).expect("valid JSON");
    assert_eq!(json[0]["customer"], "Ada");
    cx.update(|_, cx| view.update(cx, |view, cx| view.copy_selection_as(CopyFormat::Insert, cx)));
    cx.run_until_parked();
    assert!(
        copied(cx).is_some_and(|text| text.starts_with("INSERT INTO \"orders\"") && !text.contains("generated_total"))
    );
    cx.update(|_, cx| view.update(cx, |view, cx| view.copy_selection_as(CopyFormat::Update, cx)));
    cx.run_until_parked();
    assert!(copied(cx).is_some_and(|text| text.starts_with("UPDATE \"orders\"") && text.contains("WHERE \"id\" = 1")));
    cx.update(|_, cx| view.update(cx, |view, cx| view.copy_selection_as(CopyFormat::Delete, cx)));
    cx.run_until_parked();
    assert!(
        copied(cx).is_some_and(|text| text.starts_with("DELETE FROM \"orders\"") && text.contains("WHERE \"id\" = 1"))
    );
    cx.update(|window, cx| view.update(cx, |view, cx| view.run_palette_id("copy-select", window, cx)));
    cx.run_until_parked();
    let sql = copied(cx).expect("SELECT copied to clipboard");
    assert_eq!(sql, "SELECT * FROM \"orders\" WHERE \"id\" = 1;");
    let live = view.read_with(cx, |view, _| view.live.clone().expect("SQLite session"));
    let selected = live.run_query(&sql, 10).expect("run generated SELECT on fixture");
    assert_eq!(selected.total(), 1);
    assert_eq!(selected.row(0)[1], Cell::Text("Ada".into()));

    cx.update(|_, cx| view.update(cx, |view, cx| view.copy_selection_as(CopyFormat::WhereClause, cx)));
    cx.run_until_parked();
    assert_eq!(
        copied(cx).as_deref(),
        Some("\"id\" = 1"),
        "the key comes from the catalog, not the grid"
    );
    cx.update(|_, cx| view.update(cx, |view, cx| view.copy_selection_as(CopyFormat::TextTable, cx)));
    cx.run_until_parked();
    assert!(copied(cx).is_some_and(|text| text.contains("| Ada") && text.starts_with('+')));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.copy_selection_as(CopyFormat::Csv, cx);
            view.copy_selection(false, cx);
        })
    });
    cx.run_until_parked();
    assert!(
        copied(cx).is_some_and(|text| text.contains('\t')),
        "a later quick copy is not overwritten by a slower copy that started first"
    );
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| edit.edits.insert((0, 0), Cell::Int(99)));
            view.edits_changed();
            view.copy_selection_as(CopyFormat::WhereClause, cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Save or discard primary-key edits before copying SQL")
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.update_cell_edit(cx, |edit| edit.edits.clear())));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| edit.edits.insert((0, 0), Cell::Int(99)));
            view.edits_changed();
            view.copy_selection_as(CopyFormat::Delete, cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Save or discard primary-key edits before copying SQL")
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| {
                edit.edits.clear();
                edit.edits.insert((0, 1), Cell::Text("edited O'Brien".into()));
            });
            view.edits_changed();
            view.copy_selection_as(CopyFormat::Insert, cx);
        });
    });
    cx.run_until_parked();
    assert!(
        copied(cx)
            .is_some_and(|text| { text.contains("VALUES (1, 'edited O''Brien'") && !text.contains("generated_total") })
    );
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| edit.edits.clear());
            view.edits_changed();
            view.live.as_ref().unwrap().forget_columns();
            view.copy_selection_as(CopyFormat::Update, cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Table column metadata is unavailable; reload the table")
    });
}

#[gpui::test]
fn copy_as_update_and_delete_match_every_column_of_a_composite_key(cx: &mut TestAppContext) {
    use bookie_app_services::result_copy::CopyFormat;
    use bookie_gpui::live::{LiveTable, Origin};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("composite.sqlite");
    let sqlite = |script: &str| {
        let output = std::process::Command::new("python3")
            .args(["-c", "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.executescript(sys.argv[2]); c.commit(); print(c.total_changes)"])
            .arg(&path)
            .arg(script)
            .output()
            .expect("run sqlite3");
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    };
    sqlite(
        "CREATE TABLE lines (order_id INTEGER, line TEXT, qty INTEGER, PRIMARY KEY (order_id, line));
         INSERT INTO lines VALUES (1, 'a', 5), (1, 'b', 6), (2, 'a', 7);",
    );
    let table = std::sync::Arc::new(
        LiveTable::load(
            &Origin::File(path.clone()),
            &TableInfo {
                schema: None,
                name: "lines".into(),
            },
            100,
        )
        .expect("load lines"),
    );
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = GridView::with_source(table.clone(), Instant::now(), window, cx);
        view.attach_live(table.clone(), cx);
        view
    });
    view.update(cx, |view, cx| view.click_row(1, false, cx));
    let copied =
        |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));

    cx.update(|_, cx| view.update(cx, |view, cx| view.copy_selection_as(CopyFormat::Update, cx)));
    cx.run_until_parked();
    let update = copied(cx).expect("UPDATE copied");
    assert!(update.contains("WHERE \"order_id\" = 1 AND \"line\" = 'b'"), "{update}");
    cx.update(|_, cx| view.update(cx, |view, cx| view.copy_selection_as(CopyFormat::Delete, cx)));
    cx.run_until_parked();
    let delete = copied(cx).expect("DELETE copied");
    assert!(delete.contains("WHERE \"order_id\" = 1 AND \"line\" = 'b'"), "{delete}");
    assert_eq!(sqlite(&delete), "1", "the copied DELETE removes only the selected row");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| edit.edits.insert((1, 1), Cell::Text("c".into())));
            view.edits_changed();
            view.copy_selection_as(CopyFormat::Update, cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Save or discard primary-key edits before copying SQL")
    });
}

#[gpui::test]
fn csv_clipboard_keeps_two_rows_and_a_multiline_cell(cx: &mut TestAppContext) {
    let (view, cx) = crate::ui_tests::open(cx);
    let value = "line one\nline \"two\"";
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| edit.edits.insert((1, 1), Cell::Text(value.into())));
            view.click_row(0, false, cx);
            view.click_row(1, true, cx);
            view.copy_selection_as(bookie_app_services::result_copy::CopyFormat::Csv, cx);
        });
    });
    view.read_with(cx, |view, _| assert_eq!(view.status, "Preparing clipboard copy…"));
    cx.run_until_parked();
    let text = cx
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .expect("CSV clipboard");
    let sheet = bookie_core::import::read_csv(text.as_bytes(), &Default::default(), None).expect("read clipboard CSV");
    assert_eq!(sheet.rows.len(), 2);
    assert_eq!(sheet.rows.get(1).and_then(|row| row.get(1)), Some(value));
}

#[gpui::test]
fn copied_upsert_inserts_and_updates_the_selected_sqlite_row(cx: &mut TestAppContext) {
    use crate::write::save_ui_tests::{saved_customer, write_session};
    let (view, cx, fixture) = open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.click_row(0, false, cx);
            view.run_palette_id("copy-upsert", window, cx);
        });
    });
    cx.run_until_parked();
    let sql = cx
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .expect("copy the upsert SQL");
    let write = write_session(&fixture, false);
    let execute = |sql: &str| {
        write
            .apply(
                &bookie_core::TableInfo {
                    schema: None,
                    name: "orders".into(),
                },
                &bookie_app_services::write_capabilities::TableWriteIntent::Other,
                &[(sql.into(), Vec::new())],
                &[0],
                &CancellationToken::new(),
            )
            .unwrap_or_else(|error| panic!("run fixture SQL: {}", error.message));
    };
    execute("DELETE FROM orders WHERE id = 1");
    execute(&sql);
    assert_eq!(saved_customer(&fixture, 1), "Ada");
    execute("UPDATE orders SET customer = 'Changed' WHERE id = 1");
    execute(&sql);
    assert_eq!(saved_customer(&fixture, 1), "Ada");
    assert_eq!(saved_customer(&fixture, 2), "Grace");
}

#[gpui::test]
fn table_row_palette_lists_the_copy_formats(cx: &mut TestAppContext) {
    let orders_copy = orders();
    use bookie_gpui::live::{LiveTable, Origin};
    let table = std::sync::Arc::new(
        LiveTable::load(
            &Origin::File(orders_copy.to_path_buf()),
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            100,
        )
        .expect("load orders"),
    );
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = GridView::with_source(table.clone(), Instant::now(), window, cx);
        view.attach_live(table.clone(), cx);
        view
    });
    view.read_with(cx, |view, cx| {
        for id in ["copy", "copy-csv", "copy-json", "copy-insert", "copy-select"] {
            assert!(view.palette_actions(cx).iter().any(|action| action.id == id));
        }
    });
}

#[gpui::test]
fn a_live_connection_runs_typed_sql_into_a_result_tab_and_refuses_writes(cx: &mut TestAppContext) {
    let orders_copy = orders();
    use bookie_gpui::live::{LiveTable, Origin};
    let origin = Origin::File(orders_copy.to_path_buf());
    let table = std::sync::Arc::new(
        LiveTable::load(
            &origin,
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            100,
        )
        .expect("load"),
    );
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
    cx.simulate_keystrokes("ctrl-t");
    let run = |cx: &mut gpui::VisualTestContext, sql: &str| {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.sql_input(cx)
                    .update(cx, |input, cx| input.set_value(sql, window, cx))
            })
        });
        cx.simulate_keystrokes("ctrl-enter");
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
    };
    run(cx, "SELECT customer, total FROM orders WHERE paid = 1 ORDER BY id");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.runs(cx).slots.len(), 1, "{}", view.status);
        assert_eq!(view.grid(cx).source.total(), 3);
        assert!(
            view.runs(cx).slots[0].run.measured().is_some(),
            "a run against a database records its real time"
        );
        let names: Vec<&str> = view
            .grid(cx)
            .source
            .columns()
            .iter()
            .map(|column| column.name.as_str())
            .collect();
        assert_eq!(names, ["customer", "total"]);
    });
    run(cx, "DELETE FROM orders");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.runs(cx).slots.len(), 2, "a refused write has a failed result tab");
        assert!(view.runs(cx).slots[1].failure.is_some());
        assert_eq!(view.grid(cx).source.total(), 0);
        let failure = view.status.to_lowercase();
        assert!(
            failure.contains("read-only") || failure.contains("blocked by policy"),
            "{}",
            view.status
        );
    });
    run(cx, "SELECT id FROM orders");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.runs(cx).slots.len(), 3);
        assert_eq!(view.grid(cx).source.total(), 6);
    });
}

#[gpui::test]
fn live_sqlite_selection_copies_exact_typed_values(cx: &mut TestAppContext) {
    let orders_copy = orders();
    use bookie_core::Value;
    use bookie_gpui::live::{LiveSession, Origin};

    let session = LiveSession::open(&Origin::File(orders_copy.to_path_buf())).expect("open SQLite fixture");
    let result = std::sync::Arc::new(
        session
            .run_query(
                "SELECT 9223372036854775807 AS n, X'00FF' AS raw, NULL AS missing, 'α' AS text",
                100,
            )
            .expect("read typed values"),
    );
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| GridView::with_source(result, Instant::now(), window, cx));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.click_row(0, false, cx);
            let selected = view.selected_rows(view.grid(cx).selection.expect("selected row"), cx);
            assert_eq!(
                selected,
                vec![vec![
                    Value::Int(i64::MAX),
                    Value::Bytes(vec![0, 255]),
                    Value::Null,
                    Value::Text("α".into()),
                ]]
            );
            view.update_cell_edit(cx, |edit| edit.edits.insert((0, 3), Value::Text("edited α".into())));
            view.copy_selection(false, cx);
        })
    });
    cx.run_until_parked();
    let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), Some("9223372036854775807\t\\x00ff\t\\N\tedited α"));
}

#[gpui::test]
fn the_detail_panel_draws_a_picture_for_image_bytes_and_nothing_for_other_bytes(cx: &mut TestAppContext) {
    use bookie_gpui::live::{LiveSession, Origin};
    let orders_copy = orders();
    let session = LiveSession::open(&Origin::File(orders_copy.to_path_buf())).expect("open SQLite fixture");
    let result = std::sync::Arc::new(
        session
            .run_query(
                "SELECT X'89504E470D0A1A0A0000000D4948445200000002000000020802000000FDD49A730000001049444154789C63F8CFC000440C100A001FEE03FD8B5F14D40000000049454E44AE426082' AS pic, X'00FF' AS raw, 'text' AS note, X'89504E470D0A1A0A0000000D49484452000075300000753008020000' AS huge",
                100,
            )
            .expect("read the values"),
    );
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| GridView::with_source(result, Instant::now(), window, cx));
    let show = |column: usize, cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.detail_open = true;
                view.place_cursor(Some(bookie_results::grid_cursor::Cursor { row: 0, column }), cx);
            })
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
    };
    show(0, cx);
    assert!(
        cx.debug_bounds("cell-detail-image").is_some(),
        "a decodable picture is drawn"
    );
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let (first, label) = view.detail_image(cx).expect("a PNG is an image");
            assert!(label.starts_with("PNG image"), "{label}");
            let (again, _) = view.detail_image(cx).expect("the same cell again");
            assert!(
                std::sync::Arc::ptr_eq(&first, &again),
                "a repeat paint reuses the decoded picture"
            );
        })
    });
    for (column, what) in [
        (1, "other bytes"),
        (2, "text"),
        (3, "a header that declares gigabytes of pixels"),
    ] {
        show(column, cx);
        assert!(cx.debug_bounds("cell-detail-image").is_none(), "{what} is not drawn");
    }
}

#[gpui::test]
fn query_results_do_not_copy_inserts_to_the_previously_browsed_table(cx: &mut TestAppContext) {
    let orders_copy = orders();
    let origin = bookie_gpui::live::Origin::File(orders_copy.to_path_buf());
    let table = std::sync::Arc::new(
        bookie_gpui::live::LiveTable::load(
            &origin,
            &bookie_core::TableInfo {
                schema: None,
                name: "orders".into(),
            },
            100,
        )
        .expect("load"),
    );
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = GridView::with_source(table.clone(), Instant::now(), window, cx);
        view.attach_live(table.clone(), cx);
        view
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_input(cx).update(cx, |input, cx| {
                input.set_value("SELECT customer FROM orders", window, cx)
            });
            view.run_query(cx);
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    cx.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("unchanged".into()));
        view.update(cx, |view, cx| {
            view.click_row(0, false, cx);
            view.copy_selection_as(bookie_app_services::result_copy::CopyFormat::Insert, cx);
        });
    });
    let clipboard = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(clipboard.as_deref(), Some("unchanged"));
    view.read_with(cx, |view, cx| {
        assert_eq!(view.status, "Copy as INSERT is available for table rows only");
        assert!(
            !view
                .palette_actions(cx)
                .iter()
                .any(|action| action.id == "copy-insert" && action.enabled)
        );
    });
}

#[gpui::test]
fn copy_as_uses_the_live_tables_columns_driver_and_name(cx: &mut TestAppContext) {
    let orders_copy = orders();
    use bookie_gpui::live::{LiveTable, Origin};
    let origin = Origin::File(orders_copy.to_path_buf());
    let table = std::sync::Arc::new(
        LiveTable::load(
            &origin,
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            100,
        )
        .expect("load"),
    );
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = GridView::with_source(table.clone(), Instant::now(), window, cx);
        view.attach_live(table.clone(), cx);
        view
    });
    let copied =
        |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.click_row(0, false, cx);
            view.click_row(1, true, cx);
            view.copy_selection_as(bookie_app_services::result_copy::CopyFormat::Insert, cx);
        })
    });
    cx.run_until_parked();
    let insert = copied(cx).expect("clipboard text");
    let first = insert.lines().next().unwrap();
    assert!(
        first.starts_with(
            "INSERT INTO \"orders\" (\"id\", \"customer\", \"total\", \"paid\", \"note\") VALUES (1, 'Ada', "
        ),
        "{first}"
    );
    assert_eq!(insert.lines().count(), 2);
    assert!(
        insert.lines().nth(1).unwrap().contains("'Grace'") && insert.contains("NULL"),
        "{insert}"
    );
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
            view.copy_selection_as(bookie_app_services::result_copy::CopyFormat::InList, cx);
        })
    });
    cx.run_until_parked();
    assert_eq!(copied(cx).as_deref(), Some("('Ada', 'Grace')"));
}

#[gpui::test]
fn each_run_logs_its_statements_and_a_refused_one_opens_the_messages_view(cx: &mut TestAppContext) {
    let orders_copy = orders();
    use bookie_gpui::live::{LiveTable, Origin};
    use bookie_gpui::messages::MessageKind;
    use bookie_gpui::shell::ResultView;
    let origin = Origin::File(orders_copy.to_path_buf());
    let table = std::sync::Arc::new(
        LiveTable::load(
            &origin,
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            100,
        )
        .expect("load"),
    );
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
    cx.simulate_keystrokes("ctrl-t");
    let run = |cx: &mut gpui::VisualTestContext, sql: &str| {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.sql_input(cx)
                    .update(cx, |input, cx| input.set_value(sql, window, cx))
            })
        });
        cx.simulate_keystrokes("ctrl-enter");
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
    };
    run(cx, "SELECT id\n  FROM orders");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.panel.view, ResultView::Table, "a good run keeps the table view");
        let entries = view.active_result_messages(cx).entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].kind, MessageKind::Success);
        assert!(
            entries[0].text.starts_with("SELECT id FROM orders · 6 rows · "),
            "{}",
            entries[0].text
        );
    });
    run(cx, "DELETE FROM orders");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.panel.view, ResultView::Messages, "a refused statement shows why");
        let entries = view.active_result_messages(cx).entries();
        assert_eq!(entries.len(), 1, "a new run starts a fresh log");
        assert_eq!(entries[0].kind, MessageKind::Error);
        assert!(
            entries[0].text.starts_with("DELETE FROM orders · "),
            "{}",
            entries[0].text
        );
        assert_eq!(
            view.runs(cx).slots.len(),
            2,
            "a refused statement has a failed result tab"
        );
        assert!(view.runs(cx).slots[1].failure.is_some());
        assert_eq!(view.grid(cx).source.total(), 0);
    });
}

#[gpui::test]
fn connecting_from_the_home_page_swaps_the_synthetic_grid_for_the_first_table(cx: &mut TestAppContext) {
    let orders_copy = orders();
    use bookie_gpui::live::Origin;
    let (view, cx) = open(cx);
    view.read_with(cx, |view, _| {
        assert!(view.live.is_none());
        assert_eq!(*view.grid_table(), table_info("synthetic_rows"));
    });
    let origin = Origin::File(orders_copy.to_path_buf());
    cx.update(|_, cx| view.update(cx, |view, cx| view.connect(origin, cx)));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.live.is_some(), "{}", view.status);
        assert_eq!(view.catalog.tables, [table_info("customers"), table_info("orders")]);
        assert_eq!(view.catalog.connection, "sqlite · orders.sqlite");
        assert_eq!(view.catalog.database, "main");
        assert_eq!(*view.grid_table(), table_info("customers"));
        assert_eq!(view.grid(cx).source.total(), 2);
        assert_eq!(
            view.tabs.current(),
            &bookie_gpui::shell::Tab::Table(table_info("customers"))
        );
        assert_eq!(view.status, "Connected");
        assert!(view.runs(cx).slots.is_empty(), "the synthetic run is gone");
    });
}

#[gpui::test]
fn failed_connection_switch_preserves_the_current_reconnect_target(cx: &mut TestAppContext) {
    let orders_copy = orders();
    use bookie_gpui::live::Origin;
    let (view, cx) = open(cx);
    let path = orders_copy.to_path_buf();
    connect_and_settle(&view, cx, path.clone());
    let missing = std::path::PathBuf::from("/nonexistent/none.sqlite");
    connect_and_settle(&view, cx, missing);
    view.read_with(cx, |view, _| {
        assert!(matches!(&view.search.origin, Some(Origin::File(current)) if *current == path));
        assert_eq!(*view.grid_table(), table_info("customers"));
        let notice = view.notices.items.first().expect("failed connection is retained");
        assert_eq!(notice.kind, crate::notifications::NoticeKind::Error);
        assert!(!notice.read, "connection failures need attention");
        assert_eq!(notice.text, view.status);
    });
}

pub(crate) struct SqliteFixture(pub(crate) std::path::PathBuf);

impl Drop for SqliteFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub(crate) fn sqlite_fixture(statements: &[&str]) -> SqliteFixture {
    let path = std::env::temp_dir().join(format!("bookie-empty-{}.sqlite", uuid::Uuid::new_v4()));
    std::fs::File::create(&path).expect("create database");
    let fixture = SqliteFixture(path);
    bookie_app_services::service_runtime::block_on(async {
        let registry = drivers_registry::default_registry();
        let driver = registry.get("sqlite").expect("sqlite driver");
        let connection = driver
            .connect(bookie_core::ConnectOptions {
                database: fixture.0.to_string_lossy().into_owned(),
                ..Default::default()
            })
            .await
            .expect("open database");
        for statement in statements {
            connection.execute(statement).await.expect("prepare database");
        }
        connection.close().await.map_err(|error| error.to_string())
    })
    .expect("prepare database");
    fixture
}

#[gpui::test]
fn an_empty_database_opens_a_query_without_synthetic_rows(cx: &mut TestAppContext) {
    let fixture = sqlite_fixture(&["CREATE TABLE seed (id INTEGER)", "DROP TABLE seed"]);
    cx.update(text_input::bind_keys);
    let (view, cx) = add_rooted_grid(cx, |window, cx| GridView::new_home(Instant::now(), window, cx));
    let origin = bookie_gpui::live::Origin::File(fixture.0.clone());
    cx.update(|_, cx| view.update(cx, |view, cx| view.connect(origin, cx)));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.live.is_some(), "{}", view.status);
        assert!(view.catalog.tables.is_empty());
        assert_eq!(view.tabs.current(), &bookie_gpui::shell::Tab::Query);
        assert_eq!(view.dataset_count(cx), 0);
        assert!(!view.grid(cx).source.origin().contains("Synthetic"));
        assert!(
            !view
                .palette_actions(cx)
                .iter()
                .any(|action| action.id == "table" && action.enabled)
        );
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT 1", window, cx));
            view.run_query(cx);
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).source.total(), 1);
        assert_eq!(view.grid(cx).source.row(0)[0], bookie_gpui::model::Cell::Int(1));
    });
    cx.update(|_, cx| {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("unchanged".into()));
        view.update(cx, |view, cx| {
            view.click_row(0, false, cx);
            view.copy_selection_as(bookie_app_services::result_copy::CopyFormat::Insert, cx);
        });
    });
    let clipboard = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(clipboard.as_deref(), Some("unchanged"));
    view.read_with(cx, |view, cx| {
        assert_eq!(view.status, "Copy as INSERT is available for table rows only");
        assert!(
            !view
                .palette_actions(cx)
                .iter()
                .any(|action| action.id == "copy-insert" && action.enabled)
        );
    });
}

#[gpui::test]
fn an_empty_table_name_is_not_an_empty_catalog(cx: &mut TestAppContext) {
    let fixture = sqlite_fixture(&[r#"CREATE TABLE "" (id INTEGER)"#]);
    let (view, cx) = open(cx);
    let origin = bookie_gpui::live::Origin::File(fixture.0.clone());
    cx.update(|_, cx| view.update(cx, |view, cx| view.connect(origin, cx)));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.live.is_some(), "{}", view.status);
        assert_eq!(view.catalog.tables, [table_info("")]);
        assert_eq!(view.tabs.current(), &bookie_gpui::shell::Tab::Table(table_info("")));
        assert!(
            view.palette_actions(cx)
                .iter()
                .any(|action| action.id == "table" && action.enabled)
        );
    });
}

#[gpui::test]
fn connecting_does_not_discard_an_active_cell_editor(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.start_edit(0, 1, window, cx);
            view.cell_edit(cx)
                .editor
                .clone()
                .update(cx, |editor, cx| editor.set_content("draft text", cx));
            view.connect(bookie_gpui::live::Origin::File("/missing/bookie.db".into()), cx);
        });
    });
    view.read_with(cx, |view, cx| {
        assert!(view.live.is_none());
        assert!(view.cell_edit(cx).active.is_some());
        assert_eq!(view.cell_edit(cx).editor.read(cx).content(), "draft text");
        assert!(view.status.contains("view-only edits"));
    });
}

#[gpui::test]
fn a_late_connection_does_not_replace_a_cell_editor(cx: &mut TestAppContext) {
    let fixture = sqlite_fixture(&["CREATE TABLE seed (id INTEGER)", "DROP TABLE seed"]);
    let (view, cx) = open(cx);
    let origin = bookie_gpui::live::Origin::File(fixture.0.clone());
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.connect(origin, cx);
            view.start_edit(0, 1, window, cx);
            view.cell_edit(cx)
                .editor
                .clone()
                .update(cx, |editor, cx| editor.set_content("late draft", cx));
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.live.is_none());
        assert!(view.cell_edit(cx).active.is_some());
        assert_eq!(view.cell_edit(cx).editor.read(cx).content(), "late draft");
        assert!(view.status.contains("view-only edits"));
    });
}

#[gpui::test]
fn connecting_keeps_view_edits_until_the_user_discards_them(cx: &mut TestAppContext) {
    let fixture = sqlite_fixture(&["CREATE TABLE seed (id INTEGER)", "DROP TABLE seed"]);
    let (view, cx) = open(cx);
    let origin = bookie_gpui::live::Origin::File(fixture.0.clone());
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text("active".into()))
            });
            view.query_pane(cx).update(cx, |pane, _| {
                pane.cell_edit
                    .edits
                    .insert((1, 1), bookie_gpui::model::Cell::Text("table".into()))
            });
            view.update_runs(cx, |runs| {
                runs.slots[0]
                    .edits
                    .insert((2, 1), bookie_gpui::model::Cell::Text("run".into()));
            });
            view.connect(origin.clone(), cx);
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.live.is_none());
        assert_eq!(
            (
                view.cell_edit(cx).edits.len(),
                view.query_pane(cx).read(cx).cell_edit.edits.len(),
                view.runs(cx).slots[0].edits.len()
            ),
            (1, 1, 1)
        );
        assert!(view.status.contains("Discard all view-only edits"));
    });
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("Discard all view-only edits");
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).edits.is_empty() && view.query_pane(cx).read(cx).cell_edit.edits.is_empty());
        assert!(view.runs(cx).slots.iter().all(|slot| slot.edits.is_empty()));
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.connect(origin, cx)));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert!(view.live.is_some(), "{}", view.status));
}

#[gpui::test]
fn a_late_connection_does_not_discard_a_new_view_edit(cx: &mut TestAppContext) {
    let fixture = sqlite_fixture(&["CREATE TABLE seed (id INTEGER)", "DROP TABLE seed"]);
    let (view, cx) = open(cx);
    let origin = bookie_gpui::live::Origin::File(fixture.0.clone());
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.connect(origin, cx);
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text("late edit".into()))
            });
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.live.is_none());
        assert_eq!(
            view.cell_edit(cx).edits.get(&(0, 1)),
            Some(&bookie_gpui::model::Cell::Text("late edit".into()))
        );
        assert!(view.status.contains("view-only edits"));
    });
}

#[gpui::test]
fn opening_normalization_distinct_tables_preserves_their_identity(cx: &mut TestAppContext) {
    let fixture = sqlite_fixture(&[
        "CREATE TABLE \"caf\u{e9}\" (value INTEGER)",
        "INSERT INTO \"caf\u{e9}\" VALUES (11)",
        "CREATE TABLE \"cafe\u{301}\" (value INTEGER)",
        "INSERT INTO \"cafe\u{301}\" VALUES (22)",
    ]);
    let (view, cx) = open(cx);
    let origin = bookie_gpui::live::Origin::File(fixture.0.clone());
    cx.update(|_, cx| view.update(cx, |view, cx| view.connect(origin, cx)));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    for (name, value) in [("caf\u{e9}", 11), ("cafe\u{301}", 22)] {
        let table = table_info(name);
        cx.update(|window, cx| view.update(cx, |view, cx| view.open_table_named(&table, window, cx)));
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
        view.read_with(cx, |view, cx| {
            assert_eq!(*view.grid_table(), table);
            assert_eq!(view.grid(cx).source.total(), 1);
            assert_eq!(view.grid(cx).source.row(0)[0], Cell::Int(value));
        });
    }
}

#[gpui::test]
fn opening_another_table_keeps_every_view_edit_in_its_own_grid(cx: &mut TestAppContext) {
    let fixture = sqlite_fixture(&[
        "CREATE TABLE alpha (id INTEGER, name TEXT)",
        "INSERT INTO alpha VALUES (1, 'Ada')",
        "CREATE TABLE beta (id INTEGER)",
    ]);
    let (view, cx) = open(cx);
    let origin = bookie_gpui::live::Origin::File(fixture.0.clone());
    cx.update(|_, cx| view.update(cx, |view, cx| view.connect(origin, cx)));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text("table draft".into()))
            });
            view.query_pane(cx).update(cx, |pane, _| {
                pane.cell_edit
                    .edits
                    .insert((1, 1), bookie_gpui::model::Cell::Text("saved table draft".into()))
            });
            view.update_runs(cx, |runs| {
                runs.slots.push(crate::runs::RunSlot::new(
                    bookie_gpui::shell::Run {
                        number: 1,
                        rows: 0,
                        elapsed_ms: None,
                        first_row_ms: None,
                    },
                    None,
                ));
                runs.slots[0]
                    .edits
                    .insert((2, 1), bookie_gpui::model::Cell::Text("result draft".into()));
            });
            view.open_table_named(&table_info("beta"), window, cx);
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(*view.grid_table(), table_info("beta"));
        assert!(view.cell_edit(cx).edits.is_empty());
        let alpha = view.table_pane_for(&table_info("alpha")).expect("alpha keeps its grid");
        assert_eq!(
            alpha.read(cx).cell_edit.edits.get(&(0, 1)),
            Some(&bookie_gpui::model::Cell::Text("table draft".into()))
        );
        assert_eq!(view.query_pane(cx).read(cx).cell_edit.edits.len(), 1);
        assert_eq!(view.runs(cx).slots[0].edits.len(), 1);
        assert!(view.needs_close_confirmation(cx));
    });
}

#[gpui::test]
fn a_late_table_load_does_not_discard_a_new_view_edit(cx: &mut TestAppContext) {
    let fixture = sqlite_fixture(&[
        "CREATE TABLE alpha (id INTEGER, name TEXT)",
        "INSERT INTO alpha VALUES (1, 'Ada')",
        "CREATE TABLE beta (id INTEGER)",
    ]);
    let (view, cx) = open(cx);
    let origin = bookie_gpui::live::Origin::File(fixture.0.clone());
    cx.update(|_, cx| view.update(cx, |view, cx| view.connect(origin, cx)));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_table_named(&table_info("beta"), window, cx);
            view.update_cell_edit(cx, |edit| {
                edit.edits
                    .insert((0, 1), bookie_gpui::model::Cell::Text("late table draft".into()))
            });
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(*view.grid_table(), table_info("beta"));
        let alpha = view.table_pane_for(&table_info("alpha")).expect("alpha keeps its grid");
        assert_eq!(
            alpha.read(cx).cell_edit.edits.get(&(0, 1)),
            Some(&bookie_gpui::model::Cell::Text("late table draft".into()))
        );
    });
}

#[gpui::test]
fn a_failed_table_switch_keeps_the_current_table(cx: &mut TestAppContext) {
    let fixture = sqlite_fixture(&[
        "CREATE TABLE alpha (id INTEGER)",
        "INSERT INTO alpha VALUES (1)",
        "CREATE TABLE beta (id INTEGER)",
    ]);
    let (view, cx) = open(cx);
    let origin = bookie_gpui::live::Origin::File(fixture.0.clone());
    cx.update(|_, cx| view.update(cx, |view, cx| view.connect(origin, cx)));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    cx.update(|window, cx| view.update(cx, |view, cx| view.open_table_named(&table_info("missing"), window, cx)));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(*view.grid_table(), table_info("alpha"));
        assert_eq!(
            view.tabs.current(),
            &bookie_gpui::shell::Tab::Table(table_info("alpha"))
        );
        assert!(view.status.starts_with("Could not open table"));
        assert!(view.notices.items.iter().any(|notice| {
            notice.kind == crate::notifications::NoticeKind::Error && !notice.read && notice.text == view.status
        }));
    });
}

#[gpui::test]
fn cancelling_a_table_switch_keeps_the_current_table(cx: &mut TestAppContext) {
    let fixture = sqlite_fixture(&[
        "CREATE TABLE alpha (id INTEGER)",
        "INSERT INTO alpha VALUES (1)",
        "CREATE TABLE beta (id INTEGER)",
    ]);
    let (view, cx) = open(cx);
    let origin = bookie_gpui::live::Origin::File(fixture.0.clone());
    cx.update(|_, cx| view.update(cx, |view, cx| view.connect(origin, cx)));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_table_named(&table_info("beta"), window, cx);
            view.loads.cancel.cancel();
        });
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(*view.grid_table(), table_info("alpha"));
        assert_eq!(
            view.tabs.current(),
            &bookie_gpui::shell::Tab::Table(table_info("alpha"))
        );
    });
}

#[gpui::test]
fn closing_a_query_tab_with_result_edits_requires_explicit_discard(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.sync_grid_owner(cx);
        view.add_run(None, cx);
        view.update_runs(cx, |runs| {
            runs.slots[runs.active]
                .edits
                .insert((0, 1), bookie_gpui::model::Cell::Text("result draft".into()));
        });
        view.close_tab(2, cx);
    });
    view.read_with(cx, |view, cx| {
        assert!(
            view.tabs
                .items
                .iter()
                .any(|tab| matches!(tab, bookie_gpui::shell::Tab::Query))
        );
        assert!(view.runs(cx).slots.iter().any(|slot| !slot.edits.is_empty()));
        assert!(view.status.contains("Discard all view-only edits"));
    });
}

#[gpui::test]
fn closing_a_result_with_pending_edits_requires_explicit_discard(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.sync_grid_owner(cx);
        view.add_run(None, cx);
        view.update_cell_edit(cx, |edit| {
            edit.edits
                .insert((0, 1), bookie_gpui::model::Cell::Text("result draft".into()))
        });
        view.close_run(view.runs(cx).active, cx);
    });
    view.read_with(cx, |view, cx| {
        assert_eq!(view.runs(cx).slots.len(), 2);
        assert_eq!(view.cell_edit(cx).edits.len(), 1);
        assert!(view.status.contains("Discard all view-only edits"));
    });
}

#[gpui::test]
fn buffered_result_load_time_is_not_reported_as_time_to_first_row(cx: &mut TestAppContext) {
    let orders_copy = orders();
    use bookie_gpui::live::{LiveTable, Origin};

    let source = LiveTable::load(&Origin::File(orders_copy.to_path_buf()), &table_info("orders"), 100)
        .expect("load SQLite fixture");
    assert!(bookie_gpui::source::ResultSource::load_elapsed(&source).is_some());

    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.add_run(Some(std::sync::Arc::new(source)), cx);
            assert_eq!(view.runs(cx).slots.last().map(|slot| slot.run.first_row_ms), Some(None));
        });
    });
}

#[gpui::test]
fn a_connection_that_cannot_be_opened_keeps_the_synthetic_view_and_says_why(cx: &mut TestAppContext) {
    use bookie_gpui::live::Origin;
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.connect(Origin::File("/nonexistent/none.sqlite".into()), cx)
        })
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.live.is_none());
        assert_eq!(*view.grid_table(), table_info("synthetic_rows"));
        assert!(
            view.status.contains("none.sqlite"),
            "the failure must name the file that could not be opened: {}",
            view.status
        );
    });
}

#[gpui::test]
fn the_sql_editor_takes_several_lines_and_ctrl_enter_runs_them(cx: &mut TestAppContext) {
    let orders_copy = orders();
    use bookie_gpui::live::{LiveTable, Origin};
    let origin = Origin::File(orders_copy.to_path_buf());
    let table = std::sync::Arc::new(
        LiveTable::load(
            &origin,
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            100,
        )
        .expect("load"),
    );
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
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|window, cx| {
        let editor = view.read(cx).sql_input(cx);
        editor.update(cx, |editor, cx| editor.focus(window, cx));
    });
    cx.simulate_input("SELECT id");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("FROM orders");
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.sql_input(cx).read(cx).value(),
            "SELECT id\nFROM orders",
            "Enter adds a line, it does not run"
        );
        assert_eq!(view.runs(cx).slots.len(), 0, "nothing ran yet");
    });
    cx.simulate_keystrokes("ctrl-enter");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.runs(cx).slots.len(), 1, "{}", view.status);
        assert_eq!(view.grid(cx).source.total(), 6);
    });
}

#[gpui::test]
fn the_sessions_command_is_hidden_and_does_nothing_off_postgres(cx: &mut TestAppContext) {
    let orders_copy = orders();
    use bookie_gpui::live::{LiveTable, Origin};
    let origin = Origin::File(orders_copy.to_path_buf());
    let table = std::sync::Arc::new(
        LiveTable::load(
            &origin,
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            100,
        )
        .expect("load"),
    );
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
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("sessions");
    view.read_with(cx, |view, cx| {
        assert!(view.palette_shown(cx).is_empty(), "SQLite has no pg_stat_activity");
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.show_sessions(window, cx)));
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.sql_input(cx).read(cx).value(),
            "",
            "no activity query exists for SQLite"
        );
        assert!(!matches!(view.tabs.current(), crate::Tab::Query));
    });
}

#[gpui::test]
fn the_selected_run_owns_the_plan_and_closing_it_clears_the_pane(cx: &mut TestAppContext) {
    use bookie_gpui::shell::ResultView;
    let (view, cx, _orders) = open_live(cx);
    let run = |view: &gpui::Entity<GridView>, cx: &mut gpui::VisualTestContext, explain: bool| {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.tabs.open_query();
                view.sync_grid_owner(cx);
                view.sql_input(cx).update(cx, |input, cx| {
                    input.set_value("SELECT customer FROM orders", window, cx)
                });
                if explain {
                    view.explain_query(cx);
                } else {
                    view.run_query(cx);
                }
            })
        });
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
    };
    run(&view, cx, true);
    view.read_with(cx, |view, _| {
        assert_eq!(view.panel.view, ResultView::Plan);
        let first = view.panel.plan.first().expect("a plan node");
        assert!(first.title.to_uppercase().contains("SCAN"), "{}", first.title);
    });
    run(&view, cx, false);
    view.read_with(cx, |view, _| {
        assert!(view.panel.plan.is_empty(), "a normal run drops the old plan");
        assert_ne!(view.panel.view, ResultView::Plan);
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.select_run(0, cx)));
    view.read_with(cx, |view, _| {
        assert_eq!(view.panel.view, ResultView::Plan);
        assert!(!view.panel.plan.is_empty(), "reselecting Explain restores its plan");
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.close_run(0, cx)));
    view.read_with(cx, |view, _| {
        assert!(view.panel.plan.is_empty(), "closing Explain selects the normal run");
        assert_ne!(view.panel.view, ResultView::Plan);
    });
    run(&view, cx, true);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.close_run(0, cx);
            view.close_run(0, cx);
        })
    });
    view.read_with(cx, |view, cx| {
        assert!(view.runs(cx).slots.is_empty());
        assert!(view.panel.plan.is_empty());
        assert_ne!(view.panel.view, ResultView::Plan);
    });
}

#[gpui::test]
fn a_named_parameter_asks_for_its_value_first_and_then_runs_the_query_bound(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    let settle = |cx: &mut gpui::VisualTestContext| {
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
    };
    settle(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_input(cx).update(cx, |input, cx| {
                input.set_value("SELECT id FROM orders WHERE id = :id", window, cx)
            });
        })
    });
    settle(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.run_query(cx)));
    settle(cx);
    let before = view.read_with(cx, |view, cx| view.runs(cx).slots.len());
    view.read_with(cx, |view, _| {
        let names: Vec<_> = view.params.rows.iter().map(|row| row.name.as_str()).collect();
        assert_eq!(names, ["id"], "the query is waiting for its parameter");
        assert!(view.status.contains("parameter"), "{}", view.status);
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.params.rows[0]
                .input
                .update(cx, |input, cx| input.set_content("2", cx));
            view.run_query(cx);
        })
    });
    settle(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.runs(cx).slots.len(), before + 1, "the bound query ran");
        let slot = view.runs(cx).slots.last().expect("a result");
        assert_eq!(slot.run.rows, 1);
    });
}

#[gpui::test]
fn parameter_enter_runs_the_original_selection_after_the_editor_changes(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    let selected = "SELECT :value";
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_input(cx).update(cx, |input, cx| {
                input.set_value(format!("SELECT 99; {selected}"), window, cx);
                input.set_selected_range(11..11 + selected.len(), cx);
            });
            view.run_at_cursor(cx);
            let field = view.params.rows[0].input.clone();
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT 99", window, cx));
            field.update(cx, |input, cx| input.set_content("7", cx));
            window.focus(&field.read(cx).focus_handle_for_tests(), cx);
        })
    });
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let slot = view.runs(cx).slots.last().expect("selection result");
        assert_eq!(slot.source.as_ref().expect("result").row(0), vec![Cell::Int(7)]);
    });
}

#[gpui::test]
fn run_all_keeps_each_statement_result(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    let before = cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            let before = view.runs(cx).slots.len();
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT 19; SELECT 23", window, cx));
            view.run_query(cx);
            before
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let rows = view.runs(cx).slots[before..]
            .iter()
            .map(|slot| slot.source.as_ref().expect("result").row(0))
            .collect::<Vec<_>>();
        assert_eq!(rows, [vec![Cell::Int(19)], vec![Cell::Int(23)]], "{}", view.status);
    });
}

#[gpui::test]
fn run_all_stops_at_the_first_failing_statement_and_names_it(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    let before = cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            let before = view.runs(cx).slots.len();
            view.sql_input(cx).update(cx, |input, cx| {
                input.set_value("SELECT 19; SELECT * FROM no_such_table; SELECT 23", window, cx)
            });
            view.run_query(cx);
            before
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let added = &view.runs(cx).slots[before..];
        assert_eq!(added.len(), 2, "{}", view.status);
        assert_eq!(added[0].source.as_ref().expect("result").row(0), vec![Cell::Int(19)]);
        assert!(added[1].failure.is_some());
        assert!(view.status.contains("Statement 2 of 3"), "{}", view.status);
    });
}

#[gpui::test]
fn a_parameter_typed_as_text_keeps_its_leading_zeros_while_auto_turns_it_into_a_number(cx: &mut TestAppContext) {
    use bookie_core::ParameterKind;
    use bookie_gpui::model::CellText;
    let (view, cx, _orders) = open_live(cx);
    let settle = |cx: &mut gpui::VisualTestContext| {
        cx.executor().advance_clock(std::time::Duration::from_secs(1));
        cx.run_until_parked();
    };
    settle(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT :v AS v", window, cx));
        })
    });
    settle(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.run_query(cx)));
    settle(cx);
    let value = |view: &gpui::Entity<GridView>, cx: &mut gpui::VisualTestContext| {
        view.read_with(cx, |view, cx| {
            let slot = view.runs(cx).slots.last().expect("a result");
            let source = slot.source.as_ref().expect("rows");
            source.row(0)[0].display()
        })
    };
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.params.rows[0]
                .input
                .update(cx, |input, cx| input.set_content("007", cx));
            view.run_query(cx);
        })
    });
    settle(cx);
    assert_eq!(value(&view, cx), "7", "Auto reads 007 as a number");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.set_param_kind(0, ParameterKind::Text);
            assert_eq!(view.params.rows[0].kind, ParameterKind::Text);
            view.run_query(cx);
        })
    });
    settle(cx);
    assert_eq!(value(&view, cx), "007", "Text keeps the value as typed");
}

#[gpui::test]
fn a_typed_explain_opens_in_the_plan_view(cx: &mut TestAppContext) {
    use bookie_gpui::shell::ResultView;
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_input(cx).update(cx, |input, cx| {
                input.set_value("  explain query plan SELECT customer FROM orders", window, cx)
            });
            view.run_query(cx);
        })
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.panel.view, ResultView::Plan);
        assert!(!view.panel.plan.is_empty());
    });
}

#[gpui::test]
fn an_unparsed_explain_switches_from_summary_to_its_raw_rows(cx: &mut TestAppContext) {
    use bookie_gpui::model::CellText;
    use bookie_gpui::shell::ResultView;
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.panel.view = ResultView::Summary;
            view.sql_input(cx).update(cx, |input, cx| {
                input.set_value(
                    "-- inspect the query\n/* SQLite bytecode */ EXPLAIN SELECT customer FROM orders",
                    window,
                    cx,
                )
            });
            view.run_query(cx);
        })
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.panel.plan.is_empty(), "SQLite bytecode has no plan tree");
        assert_eq!(view.grid(cx).source.columns()[1].name, "opcode");
        assert_eq!(view.grid(cx).source.row(0)[1].display(), "Init");
        assert_eq!(view.panel.view, ResultView::Table);
    });
    cx.simulate_resize(gpui::size(gpui::px(1600.0), gpui::px(900.0)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("Raw plan").is_some());
}

#[gpui::test]
fn explain_refuses_a_statement_with_parameters_instead_of_sending_a_literal_name(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT :v", window, cx));
        })
    });
    cx.run_until_parked();
    cx.update(|_, cx| view.update(cx, |view, cx| view.explain_query(cx)));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.status,
            "Explain does not take parameters yet; put the values in the statement"
        );
        assert!(!view.panel.explaining);
    });
}

pub(crate) fn open_live(
    cx: &mut TestAppContext,
) -> (
    gpui::Entity<GridView>,
    &mut gpui::VisualTestContext,
    crate::ui_tests::test_kit::Orders,
) {
    use bookie_gpui::live::{LiveTable, Origin};
    let orders_copy = orders();
    let origin = Origin::File(orders_copy.to_path_buf());
    let table = std::sync::Arc::new(
        LiveTable::load(
            &origin,
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            100,
        )
        .expect("load"),
    );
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
    (view, cx, orders_copy)
}

#[gpui::test]
fn a_query_that_cannot_be_retained_reports_it_without_replacing_the_previous_result(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.sync_grid_owner(cx);
        assert!(view.add_run(None, cx));
        view.update_runs(cx, |runs| {
            let active = runs.active;
            runs.slots[active].estimated_bytes = usize::MAX;
            runs.slots[active].run.elapsed_ms = Some(123);
        });
        view.run_sql("SELECT 42".into(), cx);
    });
    until(&view, cx, "the query finishes", |view| {
        view.status.contains("Result could not be kept")
    });
    view.read_with(cx, |view, cx| {
        assert_eq!(view.runs(cx).slots.len(), 1);
        assert_eq!(view.runs(cx).slots[0].run.elapsed_ms, Some(123));
        assert!(view.status.contains("Result could not be kept"));
    });
}

#[gpui::test]
fn running_a_query_with_ctrl_enter_does_not_add_a_line(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|window, cx| {
        let editor = view.read(cx).sql_input(cx);
        editor.update(cx, |editor, cx| editor.focus(window, cx));
    });
    cx.simulate_input("SELECT id FROM orders");

    cx.simulate_keystrokes("ctrl-enter");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();

    view.read_with(cx, |view, cx| {
        assert_eq!(view.sql_input(cx).read(cx).value(), "SELECT id FROM orders");
        assert_eq!(view.runs(cx).slots.len(), 1, "{}", view.status);
    });
}

#[gpui::test]
fn stop_targets_only_the_current_sql_run(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            view.panel.running = Some((view.queries.generation.saturating_add(1), std::time::Instant::now()));
            view.stop_query();
            assert!(!view.queries.cancel.is_cancelled());

            view.panel.running = Some((view.queries.generation, std::time::Instant::now()));
            view.stop_query();
            assert!(view.queries.cancel.is_cancelled());
            assert!(view.panel.running.is_some());
        });
    });
}

#[gpui::test]
fn escape_in_the_sql_editor_stops_a_running_query(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.panel.running = Some((view.queries.generation, std::time::Instant::now()));
            view.sql_input(cx).update(cx, |editor, cx| editor.focus(window, cx));
        })
    });
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |view, _| assert!(view.queries.cancel.is_cancelled()));
}

#[gpui::test]
fn the_palette_stop_command_cancels_the_run_and_marks_it_cancelled_not_failed(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    let sql =
        "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 500000000) SELECT count(*) FROM n";
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value(sql, window, cx));
            view.run_query(cx);
        })
    });
    view.read_with(cx, |view, cx| {
        let stop = view
            .palette_actions(cx)
            .into_iter()
            .find(|action| action.id == "stop-query");
        assert!(
            stop.is_some_and(|action| action.enabled),
            "Stop query is offered while running"
        );
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.run_palette_id("stop-query", window, cx)));
    until(&view, cx, "the stopped query ends", |view| view.panel.running.is_none());
    view.read_with(cx, |view, cx| {
        let slot = view.runs(cx).slots.last().expect("the stopped run has a tab");
        assert!(slot.cancelled, "{}", view.status);
        assert!(slot.failure.is_none(), "a stop is not a failure");
        assert!(view.status.ends_with("cancelled"), "{}", view.status);
        assert!(view.panel.error_location.is_none());
    });
}

#[gpui::test]
fn a_failed_statement_with_a_curly_quote_names_the_character(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    let sql = "SELECT * FROM orders WHERE label = \u{2018}x\u{2019}";
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value(sql, window, cx));
            view.run_query(cx);
        })
    });
    until(&view, cx, "the failing query ends", |view| view.panel.running.is_none());
    view.read_with(cx, |view, cx| {
        let failure = view
            .runs(cx)
            .slots
            .last()
            .and_then(|slot| slot.failure.clone())
            .unwrap_or_default();
        assert!(failure.contains("curly single quote"), "{failure}");
        assert!(failure.contains("line 1, column 36"), "{failure}");
    });
}

#[gpui::test]
fn diagram_palette_prefers_opening_the_diagram_to_exporting_it(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("diagram");
    view.read_with(cx, |view, cx| {
        let actions = view.palette_actions(cx);
        let ids: Vec<_> = view
            .palette_shown(cx)
            .into_iter()
            .map(|index| actions[index].id)
            .collect();
        let show = ids
            .iter()
            .position(|id| *id == "show-schema-diagram")
            .expect("show action");
        let export = ids
            .iter()
            .position(|id| *id == "export-schema-diagram")
            .expect("export action");
        assert!(show < export, "{ids:?}");
    });
    cx.update(|_, cx| {
        let input = view.read(cx).palette.input.clone();
        input.update(cx, |input, cx| input.set_content("export diagram", cx));
    });
    view.read_with(cx, |view, cx| {
        let actions = view.palette_actions(cx);
        let first = view.palette_shown(cx).into_iter().next().expect("an export action");
        assert_eq!(actions[first].id, "export-schema-diagram");
    });
}

#[gpui::test]
fn a_typed_host_and_port_offers_a_tcp_check_that_lands_in_messages(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("local");
    view.read_with(cx, |view, cx| {
        let labels: Vec<String> = view
            .palette_shown(cx)
            .into_iter()
            .map(|index| view.palette_actions(cx)[index].label.clone())
            .collect();
        assert!(labels.iter().all(|label| !label.starts_with("Check TCP")), "{labels:?}");
    });
    cx.simulate_input("");
    cx.update(|_, cx| {
        let input = view.read(cx).palette.input.clone();
        input.update(cx, |input, cx| input.set_content(&address, cx));
    });
    cx.simulate_keystrokes("enter");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        let entries = view.panel.messages.entries();
        assert_eq!(entries.len(), 1, "{}", view.status);
        assert_eq!(entries[0].kind, bookie_gpui::messages::MessageKind::Success);
        assert!(
            entries[0].text.starts_with(&format!("{address} is up · ")),
            "{}",
            entries[0].text
        );
        assert!(entries[0].text.ends_with("up 1/1 checks"));
    });
    drop(listener);
}

#[gpui::test]
fn the_redis_listen_command_is_not_offered_on_other_engines(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.simulate_input("news.*");
    view.read_with(cx, |view, cx| {
        let labels: Vec<String> = view
            .palette_shown(cx)
            .into_iter()
            .map(|index| view.palette_actions(cx)[index].label.clone())
            .collect();
        assert!(labels.iter().all(|label| !label.contains("Redis")), "{labels:?}");
    });
}

#[gpui::test]
fn the_status_command_reports_a_healthy_direct_connection_in_messages(cx: &mut TestAppContext) {
    let orders_copy = orders();
    use bookie_gpui::live::{LiveTable, Origin};
    let origin = Origin::File(orders_copy.to_path_buf());
    let table = std::sync::Arc::new(
        LiveTable::load(
            &origin,
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            100,
        )
        .expect("load"),
    );
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = GridView::with_source(table.clone(), Instant::now(), window, cx);
        view.attach_live(table.clone(), cx);
        view
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.show_status(cx)));
    view.read_with(cx, |view, _| assert!(view.panel.messages.entries().is_empty()));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        let entries = view.panel.messages.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].kind, bookie_gpui::messages::MessageKind::Success);
        assert!(
            entries[0].text.ends_with(" · sqlite · healthy · direct"),
            "{}",
            entries[0].text
        );
    });
}

#[gpui::test]
fn slow_typing_into_a_large_sql_editor_reuses_the_incremental_mark_plan(cx: &mut TestAppContext) {
    use bookie_gpui::live::{LiveTable, Origin};
    let fixture = orders();
    let origin = Origin::File(fixture.as_ref().to_path_buf());
    let table = std::sync::Arc::new(
        LiveTable::load(
            &origin,
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            100,
        )
        .expect("load"),
    );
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
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|window, cx| {
        let editor = view.read(cx).sql_input(cx);
        editor.update(cx, |editor, cx| editor.focus(window, cx));
    });

    let sql = format!("{}SELECT a;", "SELECT 1;\n".repeat(20_000));
    cx.update(|window, cx| view.update(cx, |view, cx| view.set_sql_text(sql, window, cx)));
    cx.run_until_parked();
    let debounce = std::time::Duration::from_millis(80);
    cx.executor().advance_clock(debounce);
    cx.run_until_parked();
    let initial_builds = view.read_with(cx, |view, cx| view.sql_mark_revision(cx).plan_builds());
    let initial_full_bytes = view.read_with(cx, |view, cx| view.sql_mark_revision(cx).full_materialized_bytes());
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx).update(cx, |editor, cx| {
                editor.set_cursor_position(lsp_types::Position::new(20_000, 8), window, cx);
                editor.focus(window, cx);
            });
        });
    });

    for text in ["b", "c", "d"] {
        cx.simulate_input(text);
        cx.run_until_parked();
        cx.executor().advance_clock(std::time::Duration::from_millis(120));
        cx.run_until_parked();
    }
    view.read_with(cx, |view, cx| {
        assert!(view.sql_input(cx).read(cx).value().ends_with("SELECT abcd;"));
        assert_eq!(view.sql_mark_revision(cx).plan_builds(), initial_builds);
        assert_eq!(view.sql_mark_revision(cx).full_materialized_bytes(), initial_full_bytes);
        assert!(view.sql_mark_revision(cx).suffix_materialized_bytes() < 3 * 528);
    });
}

#[gpui::test]
fn a_new_query_tab_focuses_its_editor_so_typing_lands_there(cx: &mut TestAppContext) {
    let orders_copy = orders();
    use bookie_gpui::live::{LiveTable, Origin};
    let origin = Origin::File(orders_copy.to_path_buf());
    let table = std::sync::Arc::new(
        LiveTable::load(
            &origin,
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            100,
        )
        .expect("load"),
    );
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
    cx.simulate_keystrokes("ctrl-t");
    cx.run_until_parked();
    cx.simulate_input("select 1");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.sql_input(cx).read(cx).value(), "select 1");
    });
    cx.simulate_keystrokes("ctrl-b");
    view.read_with(cx, |view, _| {
        assert!(!view.sidebar.open, "the sidebar shortcut still works in the editor");
    });
    cx.simulate_keystrokes("ctrl-b");
    view.read_with(cx, |view, _| {
        assert!(view.sidebar.open, "the sidebar shortcut still reopens the sidebar");
    });
    cx.simulate_input(" + 1");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.sql_input(cx).read(cx).value(), "select 1 + 1");
    });
    cx.simulate_keystrokes("ctrl-shift-p");
    view.read_with(cx, |view, _| {
        assert!(view.palette.open, "global shortcuts still work in the editor")
    });
}

#[gpui::test]
fn the_sql_editor_edits_at_several_carets_and_ctrl_enter_still_runs_the_whole_buffer(cx: &mut TestAppContext) {
    let orders_copy = orders();
    use bookie_gpui::live::{LiveTable, Origin};
    #[cfg(target_os = "macos")]
    let add_cursor_below = "cmd-alt-down";
    #[cfg(target_os = "windows")]
    let add_cursor_below = "ctrl-alt-down";
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let add_cursor_below = "alt-shift-down";
    let origin = Origin::File(orders_copy.to_path_buf());
    let table = std::sync::Arc::new(
        LiveTable::load(
            &origin,
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            100,
        )
        .expect("load"),
    );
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
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|window, cx| {
        let editor = view.read(cx).sql_input(cx);
        editor.update(cx, |editor, cx| {
            editor.set_value("SELECT id\nFROM orders\nLIMIT 3", window, cx);
            editor.set_cursor_position(gpui_kit::component::input::Position::new(0, 0), window, cx);
            editor.focus(window, cx);
        });
    });
    cx.simulate_keystrokes(&format!("{add_cursor_below} {add_cursor_below}"));
    cx.simulate_input("-- ");
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.sql_input(cx).read(cx).value(),
            "-- SELECT id\n-- FROM orders\n-- LIMIT 3",
            "one keystroke burst edits every caret"
        );
    });
    cx.simulate_keystrokes("escape");
    cx.simulate_input("x");
    view.read_with(cx, |view, cx| {
        let value = view.sql_input(cx).read(cx).value().to_string();
        assert_eq!(
            value.matches('x').count(),
            1,
            "Escape returns to a single caret: {value}"
        );
    });
    cx.update(|window, cx| {
        let editor = view.read(cx).sql_input(cx);
        editor.update(cx, |editor, cx| {
            editor.set_value("SELECT id\nFROM orders\nLIMIT 3", window, cx);
            editor.set_cursor_position(gpui_kit::component::input::Position::new(0, 0), window, cx);
        });
    });
    cx.simulate_keystrokes(&format!("{add_cursor_below} ctrl-enter"));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.runs(cx).slots.len(), 1, "{}", view.status);
        assert_eq!(
            view.grid(cx).source.total(),
            3,
            "the whole buffer ran, not one caret's line"
        );
    });
}

#[gpui::test]
fn follow_palette_uses_the_connected_engine_limits(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    view.update(cx, |view, _| {
        view.live = Some(view.live.as_ref().unwrap().with_driver_id("redis"));
    });
    let long = "é".repeat(256);
    cx.update(|_, cx| {
        let input = view.read(cx).palette.input.clone();
        input.update(cx, |input, cx| input.set_content(&format!("follow {long}"), cx));
    });
    view.read_with(cx, |view, _| {
        assert_eq!(view.palette.follow.as_deref(), Some(long.as_str()))
    });
    view.update(cx, |view, _| {
        view.live = Some(view.live.as_ref().unwrap().with_driver_id("postgres"));
    });
    cx.update(|_, cx| {
        let input = view.read(cx).palette.input.clone();
        input.update(cx, |input, cx| input.set_content(&format!("follow {long}x"), cx));
    });
    view.read_with(cx, |view, _| assert!(view.palette.follow.is_none()));
}

#[gpui::test]
fn activity_palette_queries_reflect_driver_capabilities(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);

    view.update(cx, |view, _| {
        let session = view.live.as_ref().unwrap().with_driver_id("postgres");
        view.live = Some(session);
    });
    view.read_with(cx, |view, cx| {
        let actions = view.palette_actions(cx);
        for id in [
            "sessions",
            "blocking-locks",
            "long-running",
            "replication-lag",
            "server-variables",
            "server-status",
        ] {
            let action = actions.iter().find(|a| a.id == id).expect(id);
            assert!(action.enabled, "PostgreSQL should enable activity query {id}");
        }
    });

    view.update(cx, |view, _| {
        let session = view.live.as_ref().unwrap().with_driver_id("mysql");
        view.live = Some(session);
    });
    view.read_with(cx, |view, cx| {
        let actions = view.palette_actions(cx);
        for id in ["sessions", "long-running", "server-variables", "server-status"] {
            let action = actions.iter().find(|a| a.id == id).expect(id);
            assert!(action.enabled, "MySQL should enable activity query {id}");
        }
        for id in ["blocking-locks", "replication-lag"] {
            let action = actions.iter().find(|a| a.id == id).expect(id);
            assert!(!action.enabled, "MySQL should disable activity query {id}");
        }
    });

    view.update(cx, |view, _| {
        let session = view.live.as_ref().unwrap().with_driver_id("sqlite");
        view.live = Some(session);
    });
    view.read_with(cx, |view, cx| {
        let actions = view.palette_actions(cx);
        for id in [
            "sessions",
            "blocking-locks",
            "long-running",
            "replication-lag",
            "server-variables",
            "server-status",
        ] {
            let action = actions.iter().find(|a| a.id == id).expect(id);
            assert!(!action.enabled, "SQLite should disable activity query {id}");
        }
    });
}

#[gpui::test]
fn activity_query_execution_sets_sql_and_switches_tab(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    view.update(cx, |view, _| {
        let session = view.live.as_ref().unwrap().with_driver_id("postgres");
        view.live = Some(session);
    });

    for kind in [
        bookie_core::ActivityQuery::BlockingLocks,
        bookie_core::ActivityQuery::LongRunning,
        bookie_core::ActivityQuery::ReplicationLag,
        bookie_core::ActivityQuery::ServerVariables,
        bookie_core::ActivityQuery::ServerStatus,
    ] {
        cx.update(|window, cx| view.update(cx, |view, cx| view.show_activity(kind, window, cx)));
        view.read_with(cx, |view, cx| {
            let expected_sql = bookie_core::activity_sql("postgres", kind, None).unwrap();
            assert_eq!(view.sql_input(cx).read(cx).value(), expected_sql);
            assert!(matches!(view.tabs.current(), crate::Tab::Query));
        });
    }
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT 'unsaved'", window, cx));
            view.show_activity(bookie_core::ActivityQuery::LongRunning, window, cx);
            assert_eq!(view.sql_input(cx).read(cx).value(), "SELECT 'unsaved'");
            assert!(view.status.contains("not empty"));
        });
    });
}

#[gpui::test]
fn process_cancellation_is_available_only_for_marked_activity_results(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    view.update(cx, |view, cx| {
        view.add_run(None, cx);
        let session = view.live.as_ref().unwrap().with_driver_id("postgres");
        view.live = Some(session);
    });
    view.read_with(cx, |view, cx| {
        let cancel = view
            .palette_actions(cx)
            .into_iter()
            .find(|action| action.id == "cancel-process")
            .unwrap();
        assert!(
            !cancel.enabled,
            "a regular table result must not expose process cancellation"
        );
    });

    view.update(cx, |view, cx| {
        view.grid_is_query = true;
        view.update_runs(cx, |runs| runs.slots[runs.active].cancel_process = true);
    });
    view.read_with(cx, |view, cx| {
        let cancel = view
            .palette_actions(cx)
            .into_iter()
            .find(|action| action.id == "cancel-process")
            .unwrap();
        assert!(
            cancel.enabled,
            "the generated process activity result enables cancellation"
        );
    });

    view.update(cx, |view, cx| {
        view.update_runs(cx, |runs| runs.slots[runs.active].cancel_process = false);
        assert!(
            !view
                .palette_actions(cx)
                .into_iter()
                .find(|action| action.id == "cancel-process")
                .unwrap()
                .enabled
        );
        view.grid_is_query = false;
    });
}

#[gpui::test]
fn foreign_key_peek_does_not_invent_a_missing_row(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let fixture = sqlite_fixture(&[
        "CREATE TABLE z_parent (id INTEGER PRIMARY KEY, name TEXT)",
        "CREATE TABLE a_child (id INTEGER PRIMARY KEY, parent_id INTEGER REFERENCES z_parent(id))",
        "INSERT INTO z_parent VALUES (99, NULL)",
        "INSERT INTO a_child VALUES (1, 99)",
    ]);
    connect_and_settle(&view, cx, fixture.0.clone());
    view.update(cx, |view, cx| {
        assert_eq!(*view.grid_table(), table_info("a_child"));
        view.update_grid(cx, |grid| {
            grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
        });
        view.peek_referenced_row(cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        let peek = view.fk_peek.as_ref().expect("existing referenced row");
        assert!(
            peek.fields
                .iter()
                .any(|(name, value)| name == "name" && value == "NULL")
        );
    });
    let status = std::process::Command::new("python3")
        .args([
            "-c",
            "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.execute('DELETE FROM z_parent'); c.commit()",
        ])
        .arg(&fixture.0)
        .status()
        .expect("delete parent using a separate connection");
    assert!(status.success());
    view.update(cx, |view, cx| {
        view.peek_referenced_row(cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.fk_peek.is_none(), "a missing row must not appear as NULL values");
        assert!(view.status.contains("not found"), "{}", view.status);
    });
}

#[gpui::test]
fn following_a_foreign_key_cannot_run_on_a_replacement_connection(cx: &mut TestAppContext) {
    use bookie_gpui::live::{LiveTable, Origin};

    let (view, cx) = open(cx);
    let fixture = sqlite_fixture(&[
        "CREATE TABLE z_parent (id INTEGER PRIMARY KEY, name TEXT)",
        "CREATE TABLE a_child (id INTEGER PRIMARY KEY, parent_id INTEGER REFERENCES z_parent(id))",
        "INSERT INTO z_parent VALUES (1, 'original')",
        "INSERT INTO a_child VALUES (1, 1)",
    ]);
    let replacement = sqlite_fixture(&[
        "CREATE TABLE z_parent (id INTEGER PRIMARY KEY, name TEXT)",
        "CREATE TABLE a_child (id INTEGER PRIMARY KEY, parent_id INTEGER REFERENCES z_parent(id))",
        "INSERT INTO z_parent VALUES (1, 'replacement')",
        "INSERT INTO a_child VALUES (1, 1)",
    ]);
    connect_and_settle(&view, cx, fixture.0.clone());
    let table = table_info("a_child");
    let next = Arc::new(LiveTable::load(&Origin::File(replacement.0.clone()), &table, 100).expect("replacement table"));
    view.update(cx, |view, cx| {
        assert_eq!(*view.grid_table(), table);
        view.update_grid(cx, |grid| {
            grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
        });
        view.go_to_referenced_row(cx);
        view.attach_live(next, cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(
            view.runs(cx).slots.is_empty(),
            "navigation ran against the replacement connection"
        );
    });

    view.update(cx, |view, cx| {
        view.update_grid(cx, |grid| {
            grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
        });
        view.go_to_referenced_row(cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.runs(cx).slots.len(), 1, "{}", view.status);
        assert_eq!(view.cell_at(0, 1, cx), Cell::Text("replacement".into()));
    });
}

#[gpui::test]
fn clearing_a_foreign_key_peek_cancels_work_and_rejects_stale_context(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    view.update(cx, |view, _| {
        let session = view.live.as_ref().unwrap().clone();
        let table = view.grid_table().clone();
        let generation = view.fk_peek_work.generation;
        let cancel = view.fk_peek_work.cancel.clone();
        assert!(view.fk_lookup_is_current(generation, &session, &table));

        view.fk_peek = Some(crate::fk_peek_ui::FkPeekState {
            table: "customers".into(),
            fields: Vec::new(),
            sql: "SELECT 1".into(),
            params: Vec::new(),
        });
        view.clear_fk_peek();

        assert!(cancel.is_cancelled());
        assert!(view.fk_peek.is_none());
        assert!(!view.fk_lookup_is_current(generation, &session, &table));

        let other_table = table_info("customers");
        assert!(!view.fk_lookup_is_current(generation + 1, &session, &other_table));
        view.grid_is_query = true;
        assert!(!view.fk_lookup_is_current(generation + 1, &session, &table));
    });
}

#[gpui::test]
fn invalidating_background_work_cancels_a_pending_foreign_key_peek(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    view.update(cx, |view, _| {
        let session = view.live.as_ref().unwrap().clone();
        let table = view.grid_table().clone();
        let generation = view.fk_peek_work.generation;
        let cancel = view.fk_peek_work.cancel.clone();
        assert!(view.fk_lookup_is_current(generation, &session, &table));
        view.invalidate_background();
        assert!(cancel.is_cancelled());
        assert!(!view.fk_lookup_is_current(generation, &session, &table));
    });
}

#[gpui::test]
fn export_selection_or_page_copies_csv_to_clipboard(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.export_selection_or_page(cx);
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.status, "Exported 6 rows as CSV to clipboard");
        let clipboard = cx.read_from_clipboard().expect("clipboard text");
        let text = clipboard.text().expect("text");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 7, "1 header line + 6 data rows");
        assert!(lines[0].starts_with("id,customer,"));
    });

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.selection = Some(crate::Selection { anchor: 0, focus: 1 })
            });
            view.export_selection_or_page(cx);
        });
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.status, "Exported 2 rows as CSV to clipboard");
        let clipboard = cx.read_from_clipboard().expect("clipboard text");
        let text = clipboard.text().expect("text");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "1 header line + 2 data rows");
    });
}

#[gpui::test]
fn the_csv_delimiter_command_changes_exports_until_it_is_reset(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);

    view.update(cx, |view, cx| {
        view.palette.delimiter = bookie_gpui::csv_delimiter::parse_command("csv delimiter ||");
        let actions = view.palette_actions(cx);
        let set = actions
            .iter()
            .find(|action| action.id == "set-csv-delimiter")
            .expect("set action");
        assert!(set.enabled && set.label.starts_with("CSV delimiter ||"));
        assert!(bookie_gpui::palette::fuzzy_score("csv delimiter ||", &set.label) > 0);
        assert!(actions.iter().all(|action| action.id != "reset-csv-delimiter"));
        view.set_csv_delimiter();
        assert_eq!(view.status, "CSV delimiter set to \"||\"");
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.export_selection_or_page(cx)));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let text = cx.read_from_clipboard().expect("clipboard text").text().expect("text");
        assert!(
            text.lines()
                .next()
                .is_some_and(|header| header.starts_with("id||customer||")),
            "{text}"
        );
        assert!(
            view.palette_actions(cx)
                .iter()
                .any(|action| action.id == "reset-csv-delimiter")
        );
    });

    view.update(cx, |view, cx| {
        view.palette.delimiter = bookie_gpui::csv_delimiter::parse_command("csv delimiter 'x");
        let actions = view.palette_actions(cx);
        let bad = actions
            .iter()
            .find(|action| action.id == "set-csv-delimiter")
            .expect("refusal row");
        assert!(bad.enabled && bad.label.ends_with("no quote characters"));
        view.set_csv_delimiter();
        assert_eq!(view.status, "CSV delimiter refused: no quote characters");
        view.set_csv_delimiter_to(None);
        assert_eq!(view.status, "CSV delimiter reset to the comma");
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.export_selection_or_page(cx)));
    cx.run_until_parked();
    view.read_with(cx, |_, cx| {
        let text = cx.read_from_clipboard().expect("clipboard text").text().expect("text");
        assert!(
            text.lines()
                .next()
                .is_some_and(|header| header.starts_with("id,customer,"))
        );
    });
}

#[gpui::test]
fn the_export_limit_command_stops_the_csv_export_until_it_is_removed(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);

    view.update(cx, |view, cx| {
        view.palette.limit = bookie_gpui::export_limit::parse_command("export limit 1");
        let actions = view.palette_actions(cx);
        let set = actions
            .iter()
            .find(|action| action.id == "set-export-limit")
            .expect("set action");
        assert!(set.enabled && set.label.starts_with("Export limit 1"));
        assert!(actions.iter().all(|action| action.id != "reset-export-limit"));
        view.set_export_limit();
        assert_eq!(view.status, "Export limit set to 1 row");
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.export_selection_or_page(cx)));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let text = cx.read_from_clipboard().expect("clipboard text").text().expect("text");
        assert_eq!(text.lines().count(), 2, "1 header line + 1 data row: {text}");
        assert!(view.status.contains("Exported the first 1 row"), "{}", view.status);
        assert!(
            view.palette_actions(cx)
                .iter()
                .any(|action| action.id == "reset-export-limit")
        );
    });

    view.update(cx, |view, _| {
        view.palette.limit = bookie_gpui::export_limit::parse_command("export limit 0");
        view.set_export_limit();
        assert_eq!(view.status, "Export limit refused: a whole number of at least 1");
        view.set_export_limit_to(None);
        assert_eq!(view.status, "Export limit removed");
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.export_selection_or_page(cx)));
    cx.run_until_parked();
    view.read_with(cx, |_, cx| {
        let text = cx.read_from_clipboard().expect("clipboard text").text().expect("text");
        assert!(text.lines().count() > 2, "{text}");
    });
}

#[gpui::test]
fn exporting_the_page_writes_every_row_of_the_page_from_the_first(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.export_selection_or_page(cx)));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let text = cx.read_from_clipboard().expect("clipboard text").text().expect("text");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 7, "1 header line + all 6 rows: {text}");
        assert!(
            lines[1].starts_with("1,Ada,"),
            "the first row comes first: {}",
            lines[1]
        );
        assert!(lines[6].starts_with("6,"), "the last row comes last: {}", lines[6]);
        assert_eq!(view.status, "Exported 6 rows as CSV to clipboard");
    });
}

#[gpui::test]
fn header_collapse_all_and_feedback_actions(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);

    view.update(cx, |view, _| {
        assert!(view.sidebar.connection_open && view.sidebar.database_open);
        let collapse = view.sidebar.connection_open || view.sidebar.database_open;
        view.sidebar.connection_open = !collapse;
        view.sidebar.database_open = !collapse;
        assert!(!view.sidebar.connection_open && !view.sidebar.database_open);

        let collapse = view.sidebar.connection_open || view.sidebar.database_open;
        view.sidebar.connection_open = !collapse;
        view.sidebar.database_open = !collapse;
        assert!(view.sidebar.connection_open && view.sidebar.database_open);
    });

    view.update(cx, |view, cx| {
        view.live = None;
        view.show_status(cx);
        assert_eq!(view.status, "No active database connection");
    });
}

fn connect_and_settle(view: &gpui::Entity<GridView>, cx: &mut gpui::VisualTestContext, path: std::path::PathBuf) {
    cx.update(|_, cx| view.update(cx, |view, cx| view.connect(bookie_gpui::live::Origin::File(path), cx)));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
}

#[gpui::test]
fn switching_connection_drops_the_previous_sidebar_fields(cx: &mut TestAppContext) {
    let orders_copy = orders();
    let (view, cx) = open(cx);
    connect_and_settle(&view, cx, orders_copy.to_path_buf());
    let customers = table_info("customers");
    cx.update(|_, cx| view.update(cx, |view, cx| view.toggle_fields(&customers, cx)));
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert_eq!(view.sidebar.fields.len(), 1));
    let other = sqlite_fixture(&["create table t (a integer)"]);
    connect_and_settle(&view, cx, other.0.clone());
    view.read_with(cx, |view, _| {
        assert!(
            view.sidebar.fields.is_empty(),
            "fields of the old connection stayed in the sidebar"
        );
        assert!(view.sidebar.catalog.is_empty());
    });
}

#[gpui::test]
fn approval_actions_remain_visible_without_a_result_grid(cx: &mut TestAppContext) {
    use bookie_app_services::approval_prompt::{ApprovalOutcome, PendingApproval, sample_request};
    use bookie_gpui::shell::ResultView;
    let (view, cx) = open(cx);
    let (respond, mut answer) = tokio::sync::oneshot::channel();
    let tx = view.read_with(cx, |view, _| view.approval.tx.clone());
    assert!(
        tx.send(PendingApproval {
            request: sample_request("UPDATE t SET a = 1"),
            respond
        })
        .is_ok()
    );
    cx.run_until_parked();
    for result_view in [
        ResultView::Table,
        ResultView::Messages,
        ResultView::Summary,
        ResultView::Chart,
        ResultView::Plan,
    ] {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.panel.view = result_view;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
        view.read_with(cx, |view, _| {
            assert!(view.approval.current.is_some(), "approval disappeared")
        });
        assert!(cx.debug_bounds("deny-write").is_some(), "approval action is not drawn");
    }
    view.update(cx, |view, cx| {
        view.tabs.open_home();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    let bounds = cx
        .debug_bounds("deny-write")
        .expect("approval action is visible on home");
    cx.simulate_click(bounds.center(), Default::default());
    cx.run_until_parked();
    assert_eq!(answer.try_recv().ok(), Some(ApprovalOutcome::Deny));
}

#[gpui::test]
fn escape_denies_a_pending_approval_and_other_keys_leave_it_open(cx: &mut TestAppContext) {
    use bookie_app_services::approval_prompt::{ApprovalOutcome, PendingApproval, sample_request};
    let (view, cx) = open(cx);
    let (respond, mut answer) = tokio::sync::oneshot::channel();
    let tx = view.read_with(cx, |view, _| view.approval.tx.clone());
    assert!(
        tx.send(PendingApproval {
            request: sample_request("UPDATE t SET a = 1"),
            respond
        })
        .is_ok()
    );
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    cx.simulate_keystrokes("a enter space");
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.approval.current.is_some(), "a stray key answered the prompt")
    });
    assert!(answer.try_recv().is_err());
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(answer.try_recv().ok(), Some(ApprovalOutcome::Deny));
}

#[gpui::test]
fn approval_blocks_grid_and_keymap_shortcuts(cx: &mut TestAppContext) {
    use bookie_app_services::approval_prompt::{ApprovalOutcome, PendingApproval, sample_request};
    let (view, cx) = open(cx);
    let table = bookie_gpui::shell::table_info("customers");
    view.update(cx, |view, cx| {
        view.set_grid_table(table.clone());
        view.tabs.open_table(&table);
        view.sync_grid_owner(cx);
        view.update_grid(cx, |grid| {
            grid.selection = Some(crate::Selection { anchor: 0, focus: 1 })
        });
        view.update_grid(cx, |grid| {
            grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 1, column: 0 })
        });
        cx.notify();
    });
    cx.run_until_parked();
    let selection = view.read_with(cx, |view, cx| view.grid(cx).selection);
    let status = view.read_with(cx, |view, _| view.status.clone());
    let (respond, mut answer) = tokio::sync::oneshot::channel();
    let tx = view.read_with(cx, |view, _| view.approval.tx.clone());
    assert!(
        tx.send(PendingApproval {
            request: sample_request("UPDATE t SET a = 1"),
            respond
        })
        .is_ok()
    );
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    cx.simulate_keystrokes("shift-down ctrl-shift-p ctrl-alt--");
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).selection, selection);
        assert_eq!(view.status, status);
        assert!(!view.palette.open, "a keymap action opened behind the approval prompt");
        assert!(view.approval.current.is_some(), "the approval prompt must remain open");
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(answer.try_recv().ok(), Some(ApprovalOutcome::Deny));
}

#[gpui::test]
fn an_approval_request_shows_a_prompt_and_the_answer_reaches_the_sink(cx: &mut TestAppContext) {
    use bookie_app_services::approval_prompt::{ApprovalOutcome, PendingApproval, sample_request};
    let (view, cx) = open(cx);
    let (respond, mut answer) = tokio::sync::oneshot::channel();
    let tx = view.read_with(cx, |view, _| view.approval.tx.clone());
    assert!(
        tx.send(PendingApproval {
            request: sample_request("UPDATE customers SET name = 'x' WHERE id = 1"),
            respond,
        })
        .is_ok()
    );
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.approval.current.is_some(), "the prompt is shown")
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.answer_approval(ApprovalOutcome::AllowOnce, cx)));
    assert_eq!(answer.try_recv().ok(), Some(ApprovalOutcome::AllowOnce));
    view.read_with(cx, |view, _| assert!(view.approval.current.is_none()));
}

#[gpui::test]
fn a_prompt_the_sink_gave_up_on_disappears_and_the_next_one_is_shown(cx: &mut TestAppContext) {
    use bookie_app_services::approval_prompt::{PendingApproval, sample_request};
    let (view, cx) = open(cx);
    let tx = view.read_with(cx, |view, _| view.approval.tx.clone());
    let (first, first_answer) = tokio::sync::oneshot::channel();
    let (second, _second_answer) = tokio::sync::oneshot::channel();
    for (respond, sql) in [(first, "DELETE FROM a"), (second, "DELETE FROM b")] {
        assert!(
            tx.send(PendingApproval {
                request: sample_request(sql),
                respond
            })
            .is_ok()
        );
    }
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        let shown = view.approval.current.as_ref().map(|open| open.request.sql.clone());
        assert_eq!(shown.as_deref(), Some("DELETE FROM a"));
    });
    drop(first_answer);
    cx.executor().advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        let shown = view.approval.current.as_ref().map(|open| open.request.sql.clone());
        assert_eq!(
            shown.as_deref(),
            Some("DELETE FROM b"),
            "the abandoned question gave way to the next"
        );
        assert!(
            view.notices.items.iter().any(|notice| {
                !notice.read && notice.text.contains("Approval lapsed") && notice.text.contains("DELETE FROM a")
            }),
            "a lapsed request leaves an unread notice"
        );
    });
}

#[gpui::test]
fn the_affected_row_count_appears_in_an_open_approval_when_it_arrives(cx: &mut TestAppContext) {
    use bookie_app_services::approval_prompt::{ApprovalOutcome, PendingApproval, approval_detail, sample_request};
    let (view, cx) = open(cx);
    let tx = view.read_with(cx, |view, _| view.approval.tx.clone());
    let (respond, mut answer) = tokio::sync::oneshot::channel();
    let (count, row_count) = tokio::sync::watch::channel(None);
    let mut request = sample_request("DELETE FROM orders WHERE id > 10");
    request.row_count = Some(row_count);
    assert!(tx.send(PendingApproval { request, respond }).is_ok());
    cx.run_until_parked();
    let detail = |view: &crate::GridView| {
        let open = view.approval.current.as_ref().expect("open prompt");
        let (position, total) = view.approval.queue_position();
        approval_detail(&open.request, position, total)
    };
    view.read_with(cx, |view, _| {
        assert!(!detail(view).contains("affected-row count"), "{}", detail(view))
    });

    assert!(count.send(Some(42)).is_ok());
    cx.executor().advance_clock(std::time::Duration::from_secs(2));
    cx.run_until_parked();

    view.read_with(cx, |view, _| {
        assert!(detail(view).contains("affected-row count: 42"), "{}", detail(view))
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.answer_approval(ApprovalOutcome::Deny, cx)));
    assert_eq!(answer.try_recv().ok(), Some(ApprovalOutcome::Deny));
}

#[gpui::test]
fn privacy_mode_hides_the_approval_sql_but_keeps_the_statement_kind(cx: &mut TestAppContext) {
    use bookie_app_services::approval_prompt::sample_request;
    let (view, cx) = open(cx);
    let mut request = sample_request("DELETE FROM orders WHERE email = 'ada@example.com'");
    request.preview = Some("row preview with ada@example.com".into());
    request.facts.tables = vec!["orders".into()];
    let shown = view.read_with(cx, |view, _| view.approval_texts(&request));
    assert!(shown.1.contains("ada@example.com"));
    view.update(cx, |view, cx| view.toggle_privacy(cx));
    let (body, sql) = view.read_with(cx, |view, _| view.approval_texts(&request));
    assert!(
        !sql.contains("ada@example.com") && !body.contains("ada@example.com"),
        "{sql} {body}"
    );
    assert!(sql.contains("statement on orders"), "{sql}");
    assert!(!body.contains(&request.connection_name) || request.connection_name == "Connection hidden");
}

#[gpui::test]
fn privacy_mode_hides_the_sql_of_a_lapsed_approval(cx: &mut TestAppContext) {
    use bookie_app_services::approval_prompt::sample_request;
    let (view, cx) = open(cx);
    let mut request = sample_request("DELETE FROM orders WHERE email = 'ada@example.com'");
    request.facts.tables = vec!["orders".into()];
    view.update(cx, |view, cx| {
        view.toggle_privacy(cx);
        view.record_lapsed_approval(&request, cx);
    });
    view.read_with(cx, |view, _| {
        assert!(!view.status.contains("ada@example.com"), "{}", view.status);
        assert!(!view.status.contains(&request.connection_name), "{}", view.status);
        assert!(view.status.contains("statement on orders"), "{}", view.status);
    });
}

#[gpui::test]
fn toggling_dark_mode_recolours_the_statement_bars(cx: &mut TestAppContext) {
    use crate::ui_theme::ThemeExt as _;
    let (view, cx) = open(cx);
    let before = cx.update(|_, cx| bookie_gpui::theme::Theme::current(cx).success);
    cx.update(|_, cx| bookie_gpui::theme::Theme::current(cx).toggled().install(cx));
    cx.run_until_parked();
    let after = cx.update(|_, cx| bookie_gpui::theme::Theme::current(cx).success);
    assert_ne!(before, after, "the light and dark themes use different success colours");
    let bar = view.read_with(cx, |view, cx| view.sql_mark_revision(cx).recoloured_bar());
    assert_eq!(bar, Some(gpui::Hsla::from(gpui::rgb(after))));
}

#[gpui::test]
fn queued_approvals_show_their_position_and_person_or_agent_requester(cx: &mut TestAppContext) {
    use bookie_app_services::approval_prompt::{
        ApprovalOutcome, PendingApproval, Principal, approval_detail, requester_line, sample_request,
    };
    let (view, cx) = open(cx);
    let tx = view.read_with(cx, |view, _| view.approval.tx.clone());
    let (first, mut first_answer) = tokio::sync::oneshot::channel();
    let (second, mut second_answer) = tokio::sync::oneshot::channel();
    let mut agent = sample_request("DELETE FROM agent_rows");
    agent.principal = Principal::Agent {
        token: "agent-secret-token".into(),
        client: Some("codex".into()),
        model: None,
    };
    assert!(
        tx.send(PendingApproval {
            request: sample_request("DELETE FROM person_rows"),
            respond: first,
        })
        .is_ok()
    );
    assert!(
        tx.send(PendingApproval {
            request: agent,
            respond: second,
        })
        .is_ok()
    );
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.approval.queue_position(), (1, 2));
        let open = view.approval.current.as_ref().expect("first prompt");
        let (position, total) = view.approval.queue_position();
        let detail = approval_detail(&open.request, position, total);
        assert!(detail.contains("Request 1 of 2"), "{detail}");
        assert!(detail.contains(&requester_line(&Principal::human_gui())), "{detail}");
        assert!(!detail.contains("agent-secret"));
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.answer_approval(ApprovalOutcome::Deny, cx)));
    assert_eq!(first_answer.try_recv().ok(), Some(ApprovalOutcome::Deny));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.approval.queue_position(), (2, 2));
        let open = view.approval.current.as_ref().expect("second prompt");
        let (position, total) = view.approval.queue_position();
        let detail = approval_detail(&open.request, position, total);
        assert!(detail.contains("Request 2 of 2"), "{detail}");
        assert!(detail.contains("Requester: Agent codex"), "{detail}");
        assert!(!detail.contains("agent-secret"));
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.answer_approval(ApprovalOutcome::AllowOnce, cx)));
    assert_eq!(second_answer.try_recv().ok(), Some(ApprovalOutcome::AllowOnce));
}

#[gpui::test]
fn approval_attention_can_be_turned_off_without_blocking_the_dialog(cx: &mut TestAppContext) {
    use bookie_app_services::approval_prompt::{ApprovalOutcome, PendingApproval, sample_request};
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        view.edit_fonts(|fonts| fonts.approval_attention = false, cx);
    });
    let (respond, mut answer) = tokio::sync::oneshot::channel();
    let tx = view.read_with(cx, |view, _| view.approval.tx.clone());
    assert!(
        tx.send(PendingApproval {
            request: sample_request("UPDATE t SET a = 1"),
            respond,
        })
        .is_ok()
    );
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, _| {
        assert!(view.approval.current.is_some());
        assert!(!view.fonts.settings.approval_attention);
    });
    assert!(cx.debug_bounds("approve-write").is_some());
    cx.update(|_, cx| view.update(cx, |view, cx| view.answer_approval(ApprovalOutcome::Deny, cx)));
    assert_eq!(answer.try_recv().ok(), Some(ApprovalOutcome::Deny));
}

#[gpui::test]
fn switching_connection_expands_every_sidebar_schema_again(cx: &mut TestAppContext) {
    let orders_copy = orders();
    let (view, cx) = open(cx);
    connect_and_settle(&view, cx, orders_copy.to_path_buf());
    view.update(cx, |view, _| view.sidebar.collapsed_schemas.toggle("main"));
    view.read_with(cx, |view, _| {
        assert!(view.sidebar.collapsed_schemas.is_collapsed("main"))
    });
    let other = sqlite_fixture(&["create table t (a integer)"]);
    connect_and_settle(&view, cx, other.0.clone());
    view.read_with(cx, |view, _| {
        assert!(
            !view.sidebar.collapsed_schemas.is_collapsed("main"),
            "a schema collapsed on the old connection stayed collapsed on the new one"
        );
    });
}

#[gpui::test]
fn the_add_row_button_is_absent_without_a_writable_table(cx: &mut TestAppContext) {
    let orders_copy = orders();
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(800.0)));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("insert-row").is_none(),
        "no live table, nothing to add to"
    );
    connect_and_settle(&view, cx, orders_copy.to_path_buf());
    assert!(
        cx.debug_bounds("insert-row").is_none(),
        "a file opened read-only offers no Add row"
    );
}

#[gpui::test]
fn the_refresh_button_reloads_a_live_table_and_is_absent_without_a_connection(cx: &mut TestAppContext) {
    let orders_copy = orders();
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(800.0)));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("refresh-table").is_none(),
        "no live table, nothing to refresh"
    );
    connect_and_settle(&view, cx, orders_copy.to_path_buf());
    let button = cx
        .debug_bounds("refresh-table")
        .expect("a live table shows the Refresh button");
    cx.simulate_click(button.center(), Default::default());
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| assert_eq!(view.status, "Refreshed the table"));
}

#[gpui::test]
fn the_schema_chip_is_offered_only_where_the_engine_has_a_schema_context(cx: &mut TestAppContext) {
    let orders_copy = orders();
    let (view, cx) = open(cx);
    connect_and_settle(&view, cx, orders_copy.to_path_buf());
    cx.simulate_keystrokes("ctrl-t");
    cx.run_until_parked();
    assert!(cx.debug_bounds("query-connection-chip").is_some());
    assert!(
        cx.debug_bounds("query-schema-chip").is_none(),
        "SQLite has no schema or database context to choose"
    );
}

#[gpui::test]
fn the_pager_arrows_appear_only_when_there_is_more_than_one_page(cx: &mut TestAppContext) {
    let orders_copy = orders();
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(800.0)));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("pager-prev").is_some(),
        "the synthetic result spans many pages"
    );
    connect_and_settle(&view, cx, orders_copy.to_path_buf());
    assert!(
        cx.debug_bounds("pager-prev").is_none(),
        "a one-page table has nothing to page through"
    );
    assert!(cx.debug_bounds("page-size").is_some(), "the page size stays reachable");
}

#[gpui::test]
fn completed_result_export_records_a_success_notice(cx: &mut TestAppContext) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("result.csv");
    let (view, cx) = open(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_export_file_bar(cx)));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.export.file.input.as_ref().unwrap().update(cx, |input, cx| {
                input.set_content(&path.to_string_lossy(), cx);
            });
            view.write_export_file(cx);
        });
    });
    until(&view, cx, "the export finishes", |view| {
        view.status.starts_with("Wrote ")
    });
    assert!(path.is_file(), "the result was written");
    view.read_with(cx, |view, _| {
        assert!(
            view.notices.items.iter().any(|notice| {
                notice.kind == crate::notifications::NoticeKind::Success && notice.text == view.status
            })
        );
    });
}

#[gpui::test]
fn the_export_bar_opens_as_a_dialog_and_the_grid_does_not_move(cx: &mut TestAppContext) {
    let orders_copy = orders();
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(800.0)));
    cx.run_until_parked();
    connect_and_settle(&view, cx, orders_copy.to_path_buf());
    let before = cx.debug_bounds("grid-actions").expect("the strip is drawn");
    assert!(cx.debug_bounds("bar-dialog").is_none());
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_export_file_bar(cx)));
    cx.run_until_parked();
    let dialog = cx.debug_bounds("bar-dialog").expect("the export bar is a dialog");
    let after = cx.debug_bounds("grid-actions").expect("the strip is still drawn");
    assert_eq!(
        before.origin.y, after.origin.y,
        "opening the export dialog moved the grid"
    );
    assert!(dialog.size.width <= gpui::px(1400.0), "the dialog fits the window");
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.close_export_file_bar();
            cx.notify();
        })
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("bar-dialog").is_none(), "closing removes the dialog");
}

#[gpui::test]
fn export_scope_choices_wrap_inside_the_dialog_at_narrow_width(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(900.0), gpui::px(760.0)));
    view.update(cx, |view, cx| {
        view.tabs.open_table(&view.grid_table().clone());
        view.sync_grid_owner(cx);
        view.grid_is_query = true;
        view.continuous = false;
        view.set_mode(
            crate::Mode::Filtered {
                kept: Arc::new((0_u32..40_951).collect()),
            },
            cx,
        );
        view.open_export_file_bar(cx);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));

    let rows = cx.debug_bounds("export-rows").expect("export scopes are shown");
    let dialog = cx.debug_bounds("bar-dialog").expect("export dialog is shown");
    assert!(
        rows.origin.x >= dialog.origin.x,
        "rows start outside the dialog: {rows:?} {dialog:?}"
    );
    assert!(
        rows.origin.x + rows.size.width <= dialog.origin.x + dialog.size.width,
        "rows extend outside the dialog: {rows:?} {dialog:?}"
    );
    assert!(
        rows.size.height >= gpui::px(40.0),
        "three long scope choices should wrap to another line, not clip: {rows:?}"
    );
}

#[gpui::test]
fn narrow_grid_toolbar_keeps_actions_inside_window(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        view.sidebar.open = true;
        view.sidebar.width = 340.0;
        view.update_filters(cx, |filters| filters.filter_visible = true);
        cx.notify();
    });
    for width in [1100.0, 900.0] {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(800.0)));
        cx.run_until_parked();
        let actions = cx.debug_bounds("grid-actions").expect("grid actions");
        assert!(
            actions.origin.x + actions.size.width <= gpui::px(width),
            "grid actions extend outside the window at {width}"
        );
    }
}

#[gpui::test]
fn grid_toolbar_wraps_and_keeps_find_usable_with_sidebar_and_details(cx: &mut TestAppContext) {
    let fixture = orders();
    let (view, cx) = crate::write::save_ui_tests::saving_view(cx, &fixture);
    view.update(cx, |view, cx| {
        view.tabs.open_table(&view.grid_table().clone());
        view.sidebar.open = true;
        view.sidebar.width = 480.0;
        view.update_grid(cx, |grid| {
            grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 0 })
        });
        cx.notify();
    });
    for (width, row_detail, sidebar_visible) in [(620.0, false, true), (760.0, true, false), (900.0, true, true)] {
        cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(800.0)));
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.sidebar.open = true;
            view.detail_open = false;
            view.row_detail_open = row_detail;
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.render_frame(cx));
        view.read_with(cx, |view, cx| assert_eq!(view.sidebar_visible(cx), sidebar_visible));
        let grid = cx.debug_bounds("grid-table-viewport").expect("live grid");
        let toolbar = cx.debug_bounds("grid-controls").expect("grid toolbar");
        let actions = cx.debug_bounds("grid-actions").expect("grid actions");
        let find = cx.debug_bounds("grid-find-field").expect("loaded-row search");
        if width == 620.0 {
            assert!(grid.size.width >= gpui::px(bookie_gpui::theme::size::GRID_PREFERRED_MIN_WIDTH - 24.0));
        }
        for id in [
            "find-prev",
            "find-next",
            "grid-filter-menu",
            "Classic",
            "Draft",
            "Row",
            "grid-more",
        ] {
            let control = cx.debug_bounds(id).unwrap_or_else(|| panic!("{id} at {width}px"));
            assert!(
                control.origin.x >= toolbar.origin.x
                    && control.origin.x + control.size.width <= toolbar.origin.x + toolbar.size.width,
                "{id} clips outside the grid toolbar at {width}px: {control:?} {toolbar:?} {actions:?}"
            );
        }
        if row_detail {
            assert!(cx.debug_bounds("row-detail").is_some(), "row details at {width}px");
            assert!(
                find.size.width >= gpui::px(160.0),
                "loaded-row search is cramped at {width}px: {find:?}"
            );
        }
        assert!(
            toolbar.origin.x + toolbar.size.width <= gpui::px(width),
            "grid toolbar clips outside the window at {width}px: {toolbar:?}"
        );
    }
}

#[gpui::test]
fn compact_grid_menu_preserves_grid_commands(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.read_with(cx, |view, cx| {
        let groups = crate::menus::command_groups(
            view,
            &[&["first", "last"], &["compare", "export-file", "continuous"]],
            cx,
        );
        let ids: Vec<_> = groups.iter().flatten().map(|entry| entry.id).collect();
        assert_eq!(ids, ["first", "last", "compare", "export-file", "continuous"]);
    });
}

#[gpui::test]
fn a_narrow_grid_keeps_add_row_compare_and_hidden_columns_in_the_more_menu(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(crate::ui_tests::test_kit::MEDIUM), gpui::px(800.0)));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("grid-more").is_some(),
        "the narrow strip has a More menu"
    );
    assert!(cx.debug_bounds("compare").is_none(), "Compare moved into More");
    let ids: Vec<&str> = view.read_with(cx, |view, cx| {
        crate::menus::command_groups(view, crate::menus::GRID_MORE_GROUPS, cx)
            .iter()
            .flatten()
            .map(|entry| entry.id)
            .collect()
    });
    for id in [
        "insert-row",
        "compare",
        "show-hidden-columns",
        "refresh-table",
        "export-file",
    ] {
        assert!(ids.contains(&id), "{id} is missing from More: {ids:?}");
    }
}

#[gpui::test]
fn shortcut_hints_in_text_follow_the_keymap(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.keymap.rebind_taking(
                bookie_gpui::keymap::Command::SaveChanges,
                bookie_gpui::keymap::Chord::parse("ctrl-alt-s").unwrap(),
            );
            view.keymap.rebind_taking(
                bookie_gpui::keymap::Command::RunAtCursor,
                bookie_gpui::keymap::Chord::parse("ctrl-alt-r").unwrap(),
            );
            cx.notify();
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, _| {
        assert_eq!(view.save_hint("save"), "press Ctrl+Alt+S to save");
        assert!(view.editor_hint.contains("Ctrl+Alt+R"), "{}", view.editor_hint);
    });
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            view.keymap.unbind(bookie_gpui::keymap::Command::SaveChanges)
        })
    });
    view.read_with(cx, |view, _| {
        assert_eq!(view.save_hint("save"), "use Save changes to save")
    });
}

#[gpui::test]
fn tab_moves_focus_from_the_filter_field(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.update_filters(cx, |filters| filters.filter_visible = true);
            let focus = view.filters(cx).filter.read(cx).focus_handle_for_tests();
            window.focus(&focus, cx);
            cx.notify();
        });
    });
    cx.run_until_parked();
    let before = cx.update(|window, cx| window.focused(cx));
    cx.simulate_keystrokes("tab");
    cx.run_until_parked();
    let after = cx.update(|window, cx| window.focused(cx));
    assert_ne!(before, after, "Tab should move focus away from the filter field");
    cx.update(|window, cx| {
        if let Some(focus) = before.as_ref() {
            window.focus(focus, cx);
        }
    });
    cx.simulate_keystrokes("shift-tab");
    cx.run_until_parked();
    let previous = cx.update(|window, cx| window.focused(cx));
    assert_ne!(
        before, previous,
        "Shift-Tab should move focus away from the filter field"
    );
}

#[gpui::test]
fn compact_menu_can_be_opened_from_find_with_keyboard(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(720.0), gpui::px(800.0)));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let focus = view.read(cx).filters(cx).find.read(cx).focus_handle_for_tests();
        window.focus(&focus, cx);
    });
    let mut more_is_focused = false;
    for _ in 0..64 {
        cx.simulate_keystrokes("tab");
        more_is_focused = cx.update(|window, _| window.find_by_label("More grid actions").focused() == Some(true));
        if more_is_focused {
            break;
        }
    }
    assert!(more_is_focused, "Tab reaches the compact grid menu");
    cx.simulate_keystrokes("enter down enter");
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.palette.open);
        assert_eq!(view.palette.mode, crate::palette_state::PaletteMode::Columns);
    });
}
#[gpui::test]
fn real_table_grid_keyboard_and_jump_column_follow_active_tab(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |view, _| {
        let table = bookie_gpui::shell::table_info("customers");
        view.set_grid_table(table.clone());
        view.tabs.open_table(&table);
    });
    cx.simulate_keystrokes("down space shift-down");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).selection.map(|s| s.count()), Some(2));
        assert!(
            view.palette_actions(cx)
                .iter()
                .any(|a| a.id == "jump-column" && a.enabled)
        );
    });
    view.update(cx, |view, _| view.tabs.open_home());
    view.read_with(cx, |view, cx| {
        assert!(
            !view
                .palette_actions(cx)
                .iter()
                .any(|a| a.id == "jump-column" && a.enabled)
        );
    });
}

#[gpui::test]
fn a_large_sequential_scan_shows_a_full_scan_chip_in_the_plan_view(cx: &mut TestAppContext) {
    use bookie_gpui::shell::ResultView;
    let (view, cx, _orders) = open_live(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(900.0)));
    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.sync_grid_owner(cx);
        view.panel.plan = bookie_app_services::explain_plan::parse_plan(
            "Seq Scan on orders  (cost=0.00..80.00 rows=40000 width=4)\n  Filter: (customer = 'x')",
        );
        view.panel.view = ResultView::Plan;
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.debug_bounds("plan-full-scan").is_some(),
        "a 40,000-row sequential scan is flagged"
    );
}

#[gpui::test]
fn every_control_in_a_bar_has_the_bar_height(cx: &mut TestAppContext) {
    use bookie_gpui::theme::size;
    use gpui::px;
    let (_view, cx) = open(cx);
    for width in [WIDE, NARROW] {
        cx.simulate_resize(gpui::size(px(width), px(800.0)));
        cx.run_until_parked();
        let toolbar = cx.debug_bounds("main-toolbar").expect("the toolbar is drawn");
        assert_eq!(toolbar.size.height, px(crate::chrome::TOOLBAR_HEIGHT));
        assert_eq!(toolbar.size.height, px(size::SMALL_CONTROL + 2.0 * size::XS));
        let tabs = cx.debug_bounds("workspace-tabs").expect("the tab strip is drawn");
        assert_eq!(tabs.size.height, px(crate::chrome::TAB_HEIGHT));
        for id in [
            "first",
            "pager-prev",
            "load-more",
            "next",
            "last",
            "find-prev",
            "find-next",
        ] {
            if let Some(control) = cx.debug_bounds(id) {
                assert_eq!(control.size.height, px(size::COMPACT_CONTROL), "{id} at {width}");
            }
        }
        if let Some(more) =
            cx.update(|window, _| window.try_find_by_label("More grid actions").map(|node| node.bounds()))
        {
            assert_eq!(more.size.height, px(size::COMPACT_CONTROL), "More at {width}");
        }
    }
    cx.simulate_keystrokes("ctrl-t ctrl-enter");
    cx.run_until_parked();
    let toggle = cx.debug_bounds("toggle-results").expect("the results toggle is drawn");
    assert_eq!(toggle.size.height, px(size::COMPACT_CONTROL));
    assert!(cx.debug_bounds("results-header").is_some());
}

#[gpui::test]
fn the_grid_strip_has_one_export_menu_for_files_and_the_clipboard(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1500.0), gpui::px(800.0)));
    cx.run_until_parked();
    let export = cx
        .update(|window, _| window.try_find_by_label("Export").map(|node| node.bounds()))
        .expect("the Export menu is drawn");
    assert_eq!(export.size.height, gpui::px(bookie_gpui::theme::size::COMPACT_CONTROL));
    assert!(cx.debug_bounds("export").is_none(), "no separate export button");
    assert!(cx.debug_bounds("copy-csv").is_none(), "no separate Copy CSV button");
    let items = view.read_with(cx, |view, cx| {
        crate::menus::command_groups(view, crate::menus::EXPORT_GROUPS, cx)
    });
    let ids: Vec<&str> = items.iter().flatten().map(|entry| entry.id).collect();
    assert_eq!(ids, ["export-file", "export-csv"]);
    cx.update(|window, cx| view.update(cx, |view, cx| view.run_palette_id("export-file", window, cx)));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.export.file.open, "the export bar opens");
        assert!(view.formats_for(100, true).len() > 1, "more than one format is offered");
    });
}

#[gpui::test]
fn canceling_export_file_setup_preserves_the_previous_status(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|_, cx| view.update(cx, |view, _| view.status = "Query completed".into()));
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_export_file_bar(cx)));
    view.read_with(cx, |view, _| assert!(view.export.file.open));

    cx.update(|_, cx| view.update(cx, |view, _| view.close_export_file_bar()));
    view.read_with(cx, |view, _| {
        assert!(!view.export.file.open);
        assert_eq!(view.status, "Query completed");
    });
}

#[gpui::test]
fn mongo_shell_export_warns_that_failed_inserts_can_leave_documents_written(cx: &mut TestAppContext) {
    let warning = "Runs in mongosh's current database. A failure may leave some documents already inserted. Inspect the collection before rerunning the script.";
    let (view, cx) = open(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_export_file_bar(cx)));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.export.file.format = bookie_core::export::ResultFormat::MongoShell;
            cx.notify();
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.update(|window, _| {
        gpui_kit::base::test_support::texts(window)
            .iter()
            .any(|text| text.visible() && text.text() == warning)
    }));
}

#[gpui::test]
fn cancelling_a_process_asks_first_and_escape_keeps_it_running(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.ask_to_cancel_process(1, cx)));
    view.read_with(cx, |view, _| {
        assert!(view.cancel_confirm.is_none(), "an engine without cancel never asks");
        assert!(view.status.contains("not supported"), "{}", view.status);
    });
    view.update(cx, |view, _| {
        let session = view.live.as_ref().unwrap().with_driver_id("postgres");
        view.live = Some(session);
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.ask_to_cancel_process(4242, cx)));
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("cancel-process-dialog").is_some());
    view.read_with(cx, |view, _| {
        let (pid, sql) = view.cancel_confirm.as_ref().expect("a pending confirmation");
        assert_eq!((*pid, sql.as_str()), (4242, "SELECT pg_cancel_backend(4242);"));
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, _| {
        assert!(view.cancel_confirm.is_none());
        assert_eq!(view.status, "Left the server process running");
    });
    assert!(cx.debug_bounds("cancel-process-dialog").is_none());
    cx.update(|_, cx| view.update(cx, |view, cx| view.ask_to_cancel_process(4242, cx)));
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_cancel_process(cx)));
    view.read_with(cx, |view, _| {
        assert!(view.cancel_confirm.is_none());
        assert_eq!(view.status, "Canceling a server process requires a writable connection");
    });
}

#[gpui::test]
fn switching_between_the_tool_tabs_does_not_cancel_running_work(cx: &mut TestAppContext) {
    let orders_copy = orders();
    let (view, cx) = open(cx);
    connect_and_settle(&view, cx, orders_copy.to_path_buf());
    let (generation, token) = view.read_with(cx, |view, _| (view.loads.generation, view.loads.cancel.clone()));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_home();
            view.sync_grid_owner(cx);
            view.tabs.open_settings();
            view.sync_grid_owner(cx);
            view.tabs.open_history();
            view.sync_grid_owner(cx);
            view.tabs.open_audit_log();
            view.sync_grid_owner(cx);
            view.tabs.open_diagram();
            view.sync_grid_owner(cx);
            view.tabs.open_home();
            view.sync_grid_owner(cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.loads.generation, generation,
            "a tab switch must not replace the running load"
        );
    });
    assert!(!token.is_cancelled(), "a tab switch must not cancel the running load");
}

#[gpui::test]
fn the_export_dialog_is_a_form_with_rows_format_and_csv_options(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(800.0)));
    cx.run_until_parked();
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_export_file_bar(cx)));
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    for selector in [
        "export-form",
        "export-info",
        "export-rows",
        "export-format-row",
        "csv-separator",
        "csv-null",
        "csv-header",
    ] {
        assert!(cx.debug_bounds(selector).is_some(), "{selector} is shown for CSV");
    }
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.export.file.format = bookie_core::export::ResultFormat::Json;
            cx.notify();
        })
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.debug_bounds("csv-separator").is_none(),
        "CSV options are hidden for JSON"
    );
    assert!(cx.debug_bounds("export-rows").is_some());
}

#[gpui::test]
fn the_top_bar_menu_is_for_connections_and_the_editor_has_the_file_menu(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let top: Vec<&str> = view.read_with(cx, |view, cx| {
        crate::menus::command_groups(view, crate::menus::IMPORT_EXPORT_GROUPS, cx)
            .into_iter()
            .flatten()
            .map(|entry| entry.id)
            .collect()
    });
    assert_eq!(top, ["import-connections", "export-connections"]);
    let file: Vec<&str> = view.read_with(cx, |view, cx| {
        crate::menus::command_groups(view, crate::menus::FILE_GROUPS, cx)
            .into_iter()
            .flatten()
            .map(|entry| entry.id)
            .collect()
    });
    assert_eq!(
        file,
        [
            "open-sql-file",
            "save-sql-file",
            "export-file",
            "export-csv",
            "import-csv"
        ]
    );
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(800.0)));
    cx.simulate_keystrokes("ctrl-t");
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.debug_bounds("query-file-menu").is_some(),
        "the editor toolbar has Import / Export"
    );
}

#[gpui::test]
fn import_support_uses_driver_data_models_and_refuses_unknown_engines(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    for (driver, model) in [
        ("redis", bookie_core::DataModel::KeyValue),
        ("mongodb", bookie_core::DataModel::Document),
        ("postgres", bookie_core::DataModel::Relational),
    ] {
        view.update(cx, |view, _| {
            view.live = Some(view.live.as_ref().unwrap().with_driver_id(driver));
            assert_eq!(view.import_data_model(), Some(model), "{driver}");
            assert!(view.driver_imports_rows(), "{driver}");
        });
    }
    view.update(cx, |view, cx| {
        view.live = Some(view.live.as_ref().unwrap().with_driver_id("unknown"));
        assert_eq!(view.import_data_model(), None);
        assert!(!view.driver_imports_rows());
        view.open_import_bar(cx);
        assert!(!view.import.open);
        assert_eq!(view.status, "Import is not available for this database type");
    });
}

#[gpui::test]
fn compare_results_is_not_offered_for_a_live_table(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.shows_live_table());
        let compare = view
            .palette_actions(cx)
            .into_iter()
            .find(|action| action.id == "compare");
        assert!(compare.is_some_and(|action| !action.enabled));
    });
}

#[gpui::test]
fn the_session_helpers_are_off_without_a_live_table(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.read_with(cx, |view, cx| {
        assert!(!view.is_writable());
        assert!(!view.shows_live_table());
        assert_eq!(view.saved_connection_id(), None);
        assert!(!view.row_change_enabled(cx));
    });
}

#[gpui::test]
fn the_session_helpers_follow_the_live_table_and_its_saved_connection(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    view.update(cx, |view, cx| {
        assert!(view.shows_live_table());
        assert!(
            view.saved_connection_id().is_some(),
            "a file connection has a stable saved id"
        );
        assert_eq!(
            view.row_change_enabled(cx),
            view.is_writable() && view.grid(cx).source.editable()
        );
        view.grid_is_query = true;
        assert!(!view.shows_live_table(), "a query result is not a table");
    });
}

#[gpui::test]
fn foreign_key_labels_stop_retrying_a_result_whose_lookup_failed(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.fonts.settings.foreign_key_labels = true;
            view.grid_is_query = false;
            view.fk_label_requests.request = None;
            view.fk_label_requests.failed = Some(view.grid(cx).source.clone());
            view.start_fk_labels_for(vec![0, 1], cx);
            assert!(
                view.fk_label_requests.request.is_none(),
                "a failed lookup is not repeated for the same result"
            );

            view.fk_label_requests.failed = Some(std::sync::Arc::new(bookie_gpui::source::Synthetic::new(1)));
            view.start_fk_labels_for(vec![0, 1], cx);
            assert!(
                view.fk_label_requests.request.is_some(),
                "another result gets a fresh lookup"
            );
        });
    });
}

#[gpui::test]
fn switching_connections_warns_when_the_editor_keeps_its_query(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let first = sqlite_fixture(&["CREATE TABLE first_table (id INTEGER)"]);
    let second = sqlite_fixture(&["CREATE TABLE second_table (id INTEGER)"]);
    connect_and_settle(&view, cx, first.0.clone());
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT * FROM first_table", window, cx));
        });
    });
    connect_and_settle(&view, cx, first.0.clone());
    view.read_with(cx, |view, _| {
        assert!(
            !view
                .notices
                .items
                .iter()
                .any(|notice| notice.text.contains("previous connection"))
        );
    });
    connect_and_settle(&view, cx, second.0.clone());
    view.read_with(cx, |view, cx| {
        assert_eq!(view.sql_input(cx).read(cx).value(), "SELECT * FROM first_table");
        assert!(
            view.notices
                .items
                .iter()
                .any(|notice| notice.text.contains("previous connection"))
        );
    });
}

#[gpui::test]
fn the_messages_log_and_status_start_empty_for_a_different_connection(cx: &mut TestAppContext) {
    use bookie_gpui::live::{LiveTable, Origin};
    let (view, cx, orders_copy) = open_live(cx);
    view.update(cx, |view, _| {
        view.panel.messages.push(
            bookie_gpui::messages::MessageKind::Info,
            "select 1 on the first connection",
        );
        assert_eq!(view.panel.messages.entries().len(), 1);
        view.status = "TLS handshake failed".into();
    });
    let other = std::sync::Arc::new(
        LiveTable::load(
            &Origin::File(orders_copy.to_path_buf()),
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            100,
        )
        .expect("load a second session"),
    );
    view.update(cx, |view, cx| view.attach_live(other, cx));
    view.read_with(cx, |view, _| {
        assert!(view.panel.messages.entries().is_empty());
        assert!(view.status.is_empty(), "{}", view.status);
    });
}

#[gpui::test]
fn a_run_started_from_a_foreign_key_puts_its_sql_in_the_editor(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sql_input(cx)
                .update(cx, |editor, cx| editor.set_value("select 1", window, cx));
            view.run_or_ask(
                "SELECT 2".into(),
                Vec::new(),
                crate::replace_query_confirm_ui::FollowUp::Nothing,
                cx,
            );
            assert!(matches!(
                view.replace_query_confirm,
                Some(crate::replace_query_confirm_ui::PendingReplace::Run { .. })
            ));
            view.replace_query_confirm = None;
            assert_eq!(view.sql_input(cx).read(cx).value(), "select 1");
            view.sql_input(cx)
                .update(cx, |editor, cx| editor.set_value("", window, cx));
            view.show_run_sql(
                "SELECT * FROM \"orders\" WHERE \"id\" = ?",
                &[bookie_core::Value::Int(3)],
            );
            view.apply_shown_sql(window, cx);
        })
    });
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.sql_input(cx).read(cx).value().to_string(),
            "SELECT * FROM \"orders\" WHERE \"id\" = 3"
        );
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.show_run_sql("SELECT ?", &[bookie_core::Value::Bytes(vec![1])]);
            view.apply_shown_sql(window, cx);
        })
    });
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.sql_input(cx).read(cx).value().to_string(),
            "SELECT * FROM \"orders\" WHERE \"id\" = 3",
            "values that cannot be written safely leave the editor alone"
        );
    });
}

#[gpui::test]
fn an_export_failure_is_shown_inside_the_open_export_dialog(cx: &mut TestAppContext) {
    let (view, cx, orders) = open_live(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_export_file_bar(cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("export-error").is_none());
    let input = view.read_with(cx, |view, _| view.export.file.input.clone().expect("path input"));
    let invalid_path = orders.join("export.txt");
    input.update(cx, |input, cx| {
        input.set_content(&invalid_path.display().to_string(), cx)
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.write_export_file(cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("export-error").is_some());
    view.read_with(cx, |view, _| {
        assert!(view.export.file.error.as_ref().is_some_and(|error| !error.is_empty()));
    });

    let path = orders.join("missing-directory").join("export");
    input.update(cx, |input, cx| input.set_content(&path.display().to_string(), cx));
    cx.update(|_, cx| view.update(cx, |view, cx| view.write_export_file(cx)));
    until(&view, cx, "the failed export to be shown in its form", |view| {
        view.export.file.error.is_some()
    });
    assert!(cx.debug_bounds("export-error").is_some());
    view.read_with(cx, |view, _| {
        assert!(view.export.file.open, "a failed export keeps the form open");
        assert!(view.export.file.error.as_ref().is_some_and(|error| !error.is_empty()));
    });
    view.update(cx, |view, cx| {
        view.close_export_file_bar();
        view.open_export_file_bar(cx);
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("export-error").is_none(),
        "reopening starts without the old error"
    );
}

#[gpui::test]
fn the_editor_keeps_a_carriage_return_in_text_it_is_given(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT 'a\r\nb'", window, cx))
        })
    });
    view.read_with(cx, |view, cx| {
        let text = view.sql_input(cx).read(cx).value().to_string();
        assert!(text.contains('\r'), "the editor dropped the carriage return: {text:?}");
    });
}

#[gpui::test]
fn a_footer_status_clears_on_tab_change_but_keeps_a_new_tab_message(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.sync_grid_owner(cx);
        view.status = "Query is ready".into();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));

    view.update(cx, |view, cx| {
        view.tabs.open_settings();
        view.sync_grid_owner(cx);
        view.status = "Settings are ready".into();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Settings are ready");
    });

    view.update(cx, |view, cx| {
        view.tabs.open_history();
        view.sync_grid_owner(cx);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, _| {
        assert!(view.status.is_empty(), "the previous tab's status does not follow");
    });
}

#[gpui::test]
fn a_running_query_shows_its_status_again_when_you_return_to_the_query_tab(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.sync_grid_owner(cx);
        view.queries.cancel = tokio_util::sync::CancellationToken::new();
        view.panel.running = Some((view.queries.generation, std::time::Instant::now()));
        view.status = crate::editor::runs::RUNNING_STATUS.into();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    view.update(cx, |view, cx| {
        view.tabs.open_history();
        view.sync_grid_owner(cx);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.sync_grid_owner(cx);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, crate::editor::runs::RUNNING_STATUS);
    });
}

#[gpui::test]
fn a_late_background_status_does_not_replace_the_current_tab_status(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.sync_grid_owner(cx);
        view.status = "Query is running".into();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));

    view.update(cx, |view, cx| {
        view.begin_background(
            crate::Work::Query,
            cx,
            |_| (),
            |view, ()| view.status = "Query finished".into(),
        );
        view.tabs.open_settings();
        view.sync_grid_owner(cx);
        view.status = "Settings are ready".into();
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Settings are ready");
    });
}

fn rows_after_rule_on_a_query_result(cx: &mut TestAppContext, second: Option<(&str, bool)>) -> u64 {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        let focus = view.read(cx).table_focus(cx);
        window.focus(&focus, cx);
    });
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx).update(cx, |input, cx| {
                input.set_value("SELECT customer FROM orders", window, cx)
            })
        })
    });
    cx.simulate_keystrokes("ctrl-enter");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            assert!(view.grid_is_query, "a result is showing");
            view.open_filter_rule_bar(cx);
            assert!(
                view.filters(cx).rule.open,
                "the dialog opens on a result: {}",
                view.status
            );
            view.filters(cx)
                .rule
                .column
                .clone()
                .expect("column field")
                .update(cx, |input, cx| input.set_content("customer", cx));
            view.filters(cx)
                .rule
                .value
                .clone()
                .expect("value field")
                .update(cx, |input, cx| input.set_content("Ada", cx));
            if let Some((value, any)) = second {
                view.add_filter_condition(cx);
                view.set_condition_column(0, "customer", cx);
                view.filters(cx).rule.extra[0]
                    .value
                    .clone()
                    .update(cx, |input, cx| input.set_content(value, cx));
                view.update_filters(cx, |filters| filters.rule.any = any);
            }
            view.run_filter_rule(cx);
        })
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(!view.filters(cx).rule.open, "{}", view.status);
        view.dataset_count(cx)
    })
}

#[gpui::test]
fn a_rule_on_a_query_result_opens_as_wrapped_sql_in_the_editor_unrun(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        let focus = view.read(cx).table_focus(cx);
        window.focus(&focus, cx);
    });
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx).update(cx, |input, cx| {
                input.set_value("SELECT customer FROM orders;", window, cx)
            })
        })
    });
    cx.simulate_keystrokes("ctrl-enter");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    let runs_before = view.read_with(cx, |view, cx| view.runs(cx).slots.len());
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_filter_rule_bar(cx);
            view.filters(cx)
                .rule
                .column
                .clone()
                .expect("column field")
                .update(cx, |input, cx| input.set_content("customer", cx));
            view.filters(cx)
                .rule
                .value
                .clone()
                .expect("value field")
                .update(cx, |input, cx| input.set_content("Ada", cx));
            assert!(view.can_open_rule_in_editor(cx));
            view.open_rule_in_editor(window, cx);
        })
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(!view.filters(cx).rule.open, "{}", view.status);
        assert_eq!(view.tabs.current(), &bookie_gpui::shell::Tab::Query);
        let text = view.sql_input(cx).read(cx).value().to_string();
        assert!(
            text.starts_with("SELECT * FROM (\nSELECT customer FROM orders\n) q\nWHERE "),
            "{text}"
        );
        assert!(text.contains("'Ada'"), "{text}");
        assert_eq!(view.runs(cx).slots.len(), runs_before, "nothing ran");
    });
}

fn rows_before_and_after_a_cell_filter(cx: &mut TestAppContext, exclude: bool) -> (u64, u64, String) {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        let focus = view.read(cx).table_focus(cx);
        window.focus(&focus, cx);
    });
    cx.simulate_keystrokes("ctrl-t");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx).update(cx, |input, cx| {
                input.set_value("SELECT customer FROM orders", window, cx)
            })
        })
    });
    cx.simulate_keystrokes("ctrl-enter");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    let before = view.read_with(cx, |view, cx| view.dataset_count(cx));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            assert!(view.grid_is_query, "a result is showing");
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 0 })
            });
            assert!(view.cell_filter_enabled(cx));
            view.filter_by_active_cell(exclude, cx);
        })
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| (before, view.dataset_count(cx), view.status.clone()))
}

#[gpui::test]
fn filter_by_this_value_keeps_only_the_rows_equal_to_the_active_cell(cx: &mut TestAppContext) {
    let (before, after, status) = rows_before_and_after_a_cell_filter(cx, false);
    assert!(after >= 1 && after < before, "{before} rows became {after}: {status}");
}

#[gpui::test]
fn exclude_this_value_is_the_complement_of_filter_by_this_value(cx: &mut TestAppContext) {
    let (before, kept, _) = rows_before_and_after_a_cell_filter(cx, false);
    let (_, dropped, status) = rows_before_and_after_a_cell_filter(cx, true);
    assert_eq!(kept + dropped, before, "keeping and excluding split the rows: {status}");
}

#[gpui::test]
fn the_rule_dialog_filters_the_loaded_rows_of_a_query_result(cx: &mut TestAppContext) {
    assert_eq!(
        rows_after_rule_on_a_query_result(cx, None),
        2,
        "two orders belong to Ada"
    );
}

#[gpui::test]
fn two_conditions_on_a_result_narrow_with_all(cx: &mut TestAppContext) {
    assert_eq!(
        rows_after_rule_on_a_query_result(cx, Some(("nobody-has-this-name", false))),
        0
    );
}

#[gpui::test]
fn any_condition_on_a_result_keeps_rows_matching_either(cx: &mut TestAppContext) {
    assert_eq!(
        rows_after_rule_on_a_query_result(cx, Some(("nobody-has-this-name", true))),
        2
    );
}
