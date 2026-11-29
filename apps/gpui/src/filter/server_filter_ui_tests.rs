use std::time::Instant;

use gpui::{TestAppContext, VisualTestContext};

use crate::GridView;
use crate::text_input;
use crate::ui_tests::test_kit::orders;
use bookie_core::TableInfo;
use bookie_gpui::live::{LiveTable, Origin};
use bookie_gpui::model::Cell;

fn open_first_two_orders(
    cx: &mut TestAppContext,
) -> (
    gpui::Entity<GridView>,
    &mut VisualTestContext,
    crate::ui_tests::test_kit::Orders,
) {
    let orders_copy = orders();
    let table = std::sync::Arc::new(
        LiveTable::load(
            &Origin::File(orders_copy.to_path_buf()),
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            2,
        )
        .expect("load"),
    );
    cx.update(text_input::bind_keys);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let mut view = GridView::with_source(table.clone(), Instant::now(), window, cx);
        view.attach_live(table.clone());
        view
    });
    (view, cx, orders_copy)
}

fn submit_where(view: &gpui::Entity<GridView>, cx: &mut VisualTestContext, text: &str) {
    cx.run_until_parked();
    cx.update(|window, cx| view.update(cx, |view, cx| view.run_palette_id("where", window, cx)));
    cx.simulate_keystrokes("ctrl-a backspace");
    if !text.is_empty() {
        cx.simulate_input(text);
    }
    cx.simulate_keystrokes("enter");
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
}

#[gpui::test]
fn where_stays_in_the_table_view_and_opens_on_demand(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_first_two_orders(cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("server-filter-row").is_none());
    let toggle = cx.debug_bounds("toggle-where").expect("the table offers WHERE");
    cx.simulate_click(toggle.center(), Default::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("server-filter-row").is_some());

    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.sync_grid_owner();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("server-filter-row").is_none());
    assert!(cx.debug_bounds("toggle-where").is_none());
}

#[gpui::test]
fn the_sort_direction_remains_visible_when_the_server_filter_row_is_compact(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_first_two_orders(cx);
    cx.simulate_resize(gpui::size(gpui::px(720.0), gpui::px(800.0)));
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.prepare_server_filter(cx);
            view.focus_where(window, cx);
        })
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("sort-chip").is_none(),
        "unsorted tables have no sort chip"
    );

    view.update(cx, |view, cx| {
        view.local_sort = Some(bookie_app_services::read_session::TableSort {
            column: "a_very_long_customer_identifier_that_would_hide_the_sort_direction".into(),
            ascending: false,
        });
        cx.notify();
    });
    cx.run_until_parked();

    let row = cx
        .debug_bounds("server-filter-row")
        .expect("server filter row is visible");
    let direction = cx
        .debug_bounds("sort-chip-direction")
        .expect("sort direction is rendered separately from the column name");
    assert!(direction.size.width > gpui::px(0.0), "direction text has visible width");
    assert!(
        direction.origin.x >= row.origin.x,
        "direction starts inside the filter row"
    );
    assert!(direction.right() <= row.right(), "direction is not clipped by the row");
    assert!(
        direction.bottom() <= row.bottom(),
        "wrapped direction stays inside the row"
    );
}

#[gpui::test]
fn a_where_filter_runs_on_the_server_not_on_the_loaded_rows(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_first_two_orders(cx);
    view.read_with(cx, |view, _| assert_eq!(view.source.total(), 2));

    submit_where(&view, cx, "id = 6");
    view.read_with(cx, |view, _| {
        assert_eq!(view.source.total(), 1, "{}", view.status);
        assert_eq!(view.source.row(0)[0], Cell::Int(6));
        assert!(matches!(view.tabs.current(), bookie_gpui::shell::Tab::Table(_)));
    });

    submit_where(&view, cx, "id = = 1");
    view.read_with(cx, |view, _| {
        assert_eq!(view.source.total(), 1, "a failed WHERE keeps the previous grid");
        assert_eq!(view.source.row(0)[0], Cell::Int(6));
        assert!(!view.status.is_empty(), "the database error is reported");
    });

    cx.update(|window, cx| view.update(cx, |view, cx| view.run_palette_id("clear-where", window, cx)));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(view.source.total(), 6, "{}", view.status);
        assert_eq!(view.source.row(0)[0], Cell::Int(1));
    });
}

#[gpui::test]
fn the_row_count_respects_the_where_filter(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_first_two_orders(cx);
    submit_where(&view, cx, "customer = 'Ada'");
    view.read_with(cx, |view, _| assert_eq!(view.source.total(), 2, "{}", view.status));
    cx.update(|window, cx| view.update(cx, |view, cx| view.run_palette_id("count-table-rows", window, cx)));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.status.contains(" 2 rows"), "{}", view.status);
    });
}

#[gpui::test]
fn changing_connection_clears_where_text_for_the_same_table(cx: &mut TestAppContext) {
    let orders_copy = orders();
    let (view, cx, _orders) = open_first_two_orders(cx);
    submit_where(&view, cx, "id = 6");

    let table = std::sync::Arc::new(
        LiveTable::load(
            &Origin::File(orders_copy.to_path_buf()),
            &TableInfo {
                schema: None,
                name: "orders".into(),
            },
            2,
        )
        .expect("load second connection"),
    );
    cx.update(|_window, cx| view.update(cx, |view, _| view.attach_live(table)));
    cx.update(|_, cx| view.update(cx, |view, cx| view.prepare_server_filter(cx)));

    view.read_with(cx, |view, cx| {
        assert!(view.table_where(&view.catalog.grid_table).is_empty());
        let input = view.search.server.input.as_ref().expect("filter input");
        assert!(input.read(cx).content().is_empty());
    });
}
