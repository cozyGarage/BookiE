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
        view.attach_live(table.clone(), cx);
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
    assert!(
        cx.debug_bounds("grid-filter-menu").is_some(),
        "one funnel offers every filter"
    );
    assert!(
        cx.debug_bounds("toggle-where").is_none(),
        "the separate WHERE button is gone"
    );
    cx.update(|window, cx| view.update(cx, |view, cx| view.focus_where(window, cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("server-filter-row").is_some());

    view.update(cx, |view, cx| {
        view.tabs.open_query();
        view.sync_grid_owner(cx);
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("server-filter-row").is_none());
}

#[gpui::test]
fn ctrl_space_completes_a_column_name_in_the_where_row(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_first_two_orders(cx);
    cx.update(|window, cx| view.update(cx, |view, cx| view.focus_where(window, cx)));
    cx.run_until_parked();
    cx.simulate_input("paid = 1 AND cust");
    cx.simulate_keystrokes("ctrl-space");
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let input = view.server_filter(cx).input.as_ref().expect("filter input");
        assert_eq!(input.read(cx).content(), "paid = 1 AND \"customer\"");
    });
}

#[gpui::test]
fn the_sort_chip_is_visible_while_the_server_filter_row_is_closed(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_first_two_orders(cx);
    cx.simulate_resize(gpui::size(gpui::px(720.0), gpui::px(800.0)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("server-filter-row").is_none());
    assert!(
        cx.debug_bounds("sort-chip").is_none(),
        "unsorted tables have no sort chip"
    );

    view.update(cx, |view, cx| {
        view.update_grid(cx, |grid| {
            grid.local_sort = Some(bookie_app_services::sort_keys::SortKeys::single(
                "a_very_long_customer_identifier_that_would_hide_the_sort_direction",
                false,
            ))
        });
        cx.notify();
    });
    cx.run_until_parked();

    assert!(cx.debug_bounds("server-filter-row").is_none());
    let direction = cx
        .debug_bounds("sort-chip-direction")
        .expect("sort direction is rendered separately from the column name");
    assert!(direction.size.width > gpui::px(0.0), "direction text has visible width");
}

#[gpui::test]
fn a_query_sort_indicator_ignores_a_saved_table_sort(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_first_two_orders(cx);
    view.update(cx, |view, cx| {
        view.grid_is_query = true;
        let table = view.grid_table().clone();
        view.remember_table_sort(
            &table,
            Some(bookie_app_services::sort_keys::SortKeys::single(
                "previous_table_sort",
                true,
            )),
            cx,
        );
        view.update_grid(cx, |grid| {
            grid.local_sort = Some(bookie_app_services::sort_keys::SortKeys::single("id", false))
        });
        cx.notify();
    });
    cx.run_until_parked();

    view.read_with(cx, |view, cx| {
        assert!(view.current_sort(cx).is_some_and(|sort| sort.keys()
            == [bookie_app_services::read_session::TableSort {
                column: "id".into(),
                ascending: false
            }]));
    });
    assert!(cx.debug_bounds("sort-chip").is_some());
}

#[gpui::test]
fn a_where_filter_runs_on_the_server_not_on_the_loaded_rows(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_first_two_orders(cx);
    view.read_with(cx, |view, cx| assert_eq!(view.grid(cx).source.total(), 2));

    submit_where(&view, cx, "id = 6");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).source.total(), 1, "{}", view.status);
        assert_eq!(view.grid(cx).source.row(0)[0], Cell::Int(6));
        assert!(matches!(view.tabs.current(), bookie_gpui::shell::Tab::Table(_)));
    });

    submit_where(&view, cx, "id = = 1");
    view.read_with(cx, |view, cx| {
        assert_eq!(
            view.grid(cx).source.total(),
            1,
            "a failed WHERE keeps the previous grid"
        );
        assert_eq!(view.grid(cx).source.row(0)[0], Cell::Int(6));
        assert!(!view.status.is_empty(), "the database error is reported");
    });

    cx.update(|window, cx| view.update(cx, |view, cx| view.run_palette_id("clear-where", window, cx)));
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).source.total(), 6, "{}", view.status);
        assert_eq!(view.grid(cx).source.row(0)[0], Cell::Int(1));
    });
}

#[gpui::test]
fn the_row_count_respects_the_where_filter(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_first_two_orders(cx);
    submit_where(&view, cx, "customer = 'Ada'");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).source.total(), 2, "{}", view.status)
    });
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
    cx.update(|_window, cx| view.update(cx, |view, cx| view.attach_live(table, cx)));
    cx.update(|_, cx| view.update(cx, |view, cx| view.prepare_server_filter(cx)));

    view.read_with(cx, |view, cx| {
        assert!(view.table_where(view.grid_table(), cx).is_empty());
        let input = view.server_filter(cx).input.as_ref().expect("filter input");
        assert!(input.read(cx).content().is_empty());
    });
}

fn show_table_tab(view: &gpui::Entity<GridView>, cx: &mut VisualTestContext) {
    view.update(cx, |view, cx| {
        let table = crate::Tab::Table(view.grid_table().clone());
        view.tabs.active = view.tabs.items.iter().position(|tab| *tab == table).expect("table tab");
        view.sync_grid_owner(cx);
        cx.notify();
    });
    cx.run_until_parked();
}

#[gpui::test]
fn the_loaded_row_filter_stays_with_its_grid_across_a_visit_to_the_query_grid(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_first_two_orders(cx);
    view.update(cx, |view, cx| {
        let (find, filter) = view.update_filters(cx, |filters| {
            filters.filter_visible = true;
            (filters.find.clone(), filters.filter.clone())
        });
        filter.update(cx, |filter, cx| filter.set_content("label contains 7", cx));
        find.update(cx, |find, cx| find.set_content("Ada", cx));
        view.tabs.open_query();
        view.sync_grid_owner(cx);
        cx.notify();
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.grid_is_query);
        assert!(
            !view.filters(cx).filter_visible,
            "the query grid has its own filter row"
        );
        assert_eq!(view.filters(cx).filter.read(cx).content(), "");
        assert_eq!(view.filters(cx).find.read(cx).content(), "");
    });
    show_table_tab(&view, cx);
    view.read_with(cx, |view, cx| {
        assert!(!view.grid_is_query);
        assert!(view.filters(cx).filter_visible, "the table keeps its filter row open");
        assert_eq!(view.filters(cx).filter.read(cx).content(), "label contains 7");
        assert_eq!(view.filters(cx).find.read(cx).content(), "Ada");
    });
}

#[gpui::test]
fn loading_a_table_resets_only_its_own_grid_matches(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_first_two_orders(cx);
    view.update(cx, |view, cx| {
        view.update_filters(cx, |filters| filters.cursor.set(vec![1]));
        view.query_pane(cx)
            .update(cx, |pane, _| pane.filters.cursor.set(vec![0]));
        let source = view.shown_table_pane(cx).read(cx).view.source.clone();
        assert!(view.show_loaded_table(bookie_gpui::shell::table_info("customers"), source, cx));
    });
    view.read_with(cx, |view, cx| {
        assert!(
            view.filters(cx).cursor.matches.is_empty(),
            "a new table drops the old matches"
        );
        assert_eq!(view.query_pane(cx).read(cx).filters.cursor.matches, vec![0]);
    });

    view.update(cx, |view, cx| {
        view.update_filters(cx, |filters| filters.cursor.set(vec![1]));
        view.tabs.open_query();
        view.sync_grid_owner(cx);
        let source = view.shown_table_pane(cx).read(cx).view.source.clone();
        assert!(view.cache_loaded_table(bookie_gpui::shell::table_info("orders"), source, cx));
    });
    view.read_with(cx, |view, cx| {
        assert!(view.grid_is_query);
        let orders = view.table_pane_for(&bookie_gpui::shell::table_info("orders")).unwrap();
        assert!(orders.read(cx).filters.cursor.matches.is_empty());
        let customers = view
            .table_pane_for(&bookie_gpui::shell::table_info("customers"))
            .unwrap();
        assert_eq!(customers.read(cx).filters.cursor.matches, vec![1]);
    });
}

#[gpui::test]
fn the_funnel_counts_the_filters_that_are_active(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_first_two_orders(cx);
    view.read_with(cx, |view, cx| assert_eq!(view.active_filter_count(cx), 0));
    submit_where(&view, cx, "id = 6");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.active_filter_count(cx), 1, "{}", view.status)
    });
    view.update(cx, |view, cx| {
        view.set_mode(
            crate::Mode::Filtered {
                kept: std::sync::Arc::new(vec![0]),
            },
            cx,
        );
        cx.notify();
    });
    view.read_with(cx, |view, cx| assert_eq!(view.active_filter_count(cx), 2));
    cx.update(|window, cx| view.update(cx, |view, cx| view.focus_where(window, cx)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("server-filter-row").is_some());
    view.update(cx, |view, cx| {
        view.clear_all_filters(cx);
        cx.notify();
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("server-filter-row").is_none(),
        "clearing closes the WHERE row"
    );
    view.read_with(cx, |view, cx| {
        assert_eq!(view.active_filter_count(cx), 0);
        assert!(matches!(view.grid(cx).mode, crate::Mode::All));
        assert_eq!(
            view.grid(cx).source.total(),
            6,
            "the server WHERE filter is cleared and the whole table is back"
        );
    });
}

#[gpui::test]
fn clearing_only_a_loaded_row_filter_does_not_reload_the_table(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_first_two_orders(cx);
    view.update(cx, |view, cx| {
        view.set_mode(
            crate::Mode::Filtered {
                kept: std::sync::Arc::new(vec![0]),
            },
            cx,
        );
        assert_eq!(view.active_filter_count(cx), 1);
        view.clear_all_filters(cx);
        cx.notify();
    });
    cx.executor().advance_clock(std::time::Duration::from_secs(1));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(matches!(view.grid(cx).mode, crate::Mode::All));
        assert!(
            view.status.is_empty(),
            "a server reload would set a status message: {}",
            view.status
        );
        assert_eq!(view.grid(cx).source.total(), 2);
    });
}

#[gpui::test]
fn clear_all_is_available_while_a_filter_row_is_open_even_with_nothing_applied(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_first_two_orders(cx);
    view.read_with(cx, |view, cx| {
        assert!(!view.can_clear_filters(cx), "nothing to clear yet")
    });
    view.update(cx, |view, cx| {
        view.update_filters(cx, |filters| filters.filter_visible = true);
        cx.notify();
    });
    view.read_with(cx, |view, cx| {
        assert!(
            view.can_clear_filters(cx),
            "an open loaded-row filter row can be cleared"
        )
    });
    view.update(cx, |view, cx| {
        view.clear_all_filters(cx);
        cx.notify();
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(!view.can_clear_filters(cx), "clearing closes the row")
    });
    cx.update(|window, cx| view.update(cx, |view, cx| view.focus_where(window, cx)));
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert!(view.can_clear_filters(cx), "an open WHERE row can be cleared too")
    });
}

#[test]
fn a_reserved_word_column_is_never_completed_bare() {
    assert_eq!(
        super::server_filter_ui::completion_name("postgres", "order"),
        "\"order\""
    );
    assert_eq!(super::server_filter_ui::completion_name("mysql", "group"), "`group`");
}

#[gpui::test]
fn the_where_row_completes_null_and_operators_as_well_as_columns(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_first_two_orders(cx);
    cx.update(|window, cx| view.update(cx, |view, cx| view.focus_where(window, cx)));
    cx.run_until_parked();
    cx.simulate_input("custo");
    cx.simulate_keystrokes("ctrl-space");
    cx.simulate_input(" IS nu");
    cx.simulate_keystrokes("ctrl-space");
    cx.simulate_input(" an");
    cx.simulate_keystrokes("ctrl-space");
    cx.run_until_parked();
    let text = view.read_with(cx, |view, cx| {
        view.server_filter(cx)
            .input
            .as_ref()
            .expect("the WHERE row exists")
            .read(cx)
            .content()
            .to_string()
    });
    assert_eq!(text, "\"customer\" IS NULL AND");
}
