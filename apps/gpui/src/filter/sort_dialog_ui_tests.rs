use gpui::{Modifiers, TestAppContext, VisualTestContext};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};

use crate::GridView;
use crate::live_ui_tests::open_live;
use crate::ui::keys::Surface;
use bookie_app_services::read_session::TableSort;
use bookie_app_services::sort_keys::SortKeys;

fn key(column: &str, ascending: bool) -> TableSort {
    TableSort {
        column: column.into(),
        ascending,
    }
}

fn keys(view: &gpui::Entity<GridView>, cx: &mut VisualTestContext) -> Vec<TableSort> {
    view.read_with(cx, |view, cx| {
        view.grid(cx)
            .local_sort
            .as_ref()
            .map(|sort| sort.keys().to_vec())
            .unwrap_or_default()
    })
}

fn click_header_sort(cx: &mut VisualTestContext, column: &str, modifiers: Modifiers) {
    cx.update(|window, cx| window.render_frame(cx));
    let selector = [
        ("id", "column-header-name-0"),
        ("customer", "column-header-name-1"),
        ("total", "column-header-name-2"),
        ("paid", "column-header-name-3"),
        ("note", "column-header-name-4"),
    ]
    .iter()
    .find_map(|(name, selector)| (*name == column).then_some(*selector))
    .expect("an orders column");
    let name = cx.debug_bounds(selector).expect("the column header");
    cx.simulate_click(name.center(), modifiers);
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx.debug_bounds(selector).expect(selector);
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
fn shift_click_adds_a_key_cycles_it_and_removes_it(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.run_until_parked();
    click_header_sort(cx, "paid", Modifiers::default());
    assert_eq!(keys(&view, cx), vec![key("paid", true)]);

    click_header_sort(cx, "customer", Modifiers::shift());
    assert_eq!(keys(&view, cx), vec![key("paid", true), key("customer", true)]);
    click_header_sort(cx, "customer", Modifiers::shift());
    assert_eq!(keys(&view, cx), vec![key("paid", true), key("customer", false)]);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.grid(cx).local_order.as_deref(), Some(&vec![1_u32, 5, 3, 4, 2, 0]));
    });
    click_header_sort(cx, "customer", Modifiers::shift());
    assert_eq!(keys(&view, cx), vec![key("paid", true)]);
}

#[gpui::test]
fn a_plain_click_replaces_every_key_with_one(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.run_until_parked();
    click_header_sort(cx, "paid", Modifiers::default());
    click_header_sort(cx, "customer", Modifiers::shift());
    assert_eq!(keys(&view, cx).len(), 2);
    click_header_sort(cx, "id", Modifiers::default());
    assert_eq!(keys(&view, cx), vec![key("id", true)]);
}

#[gpui::test]
fn a_fourth_key_is_refused_with_a_message_and_keeps_the_sort(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.run_until_parked();
    click_header_sort(cx, "paid", Modifiers::default());
    click_header_sort(cx, "customer", Modifiers::shift());
    click_header_sort(cx, "total", Modifiers::shift());
    assert_eq!(keys(&view, cx).len(), 3);
    cx.update(|_, cx| view.update(cx, |view, cx| view.click_sort_column(0, "id", true, cx)));
    view.read_with(cx, |view, _| {
        assert!(view.status.contains("at most 3"), "{}", view.status)
    });
    cx.run_until_parked();
    assert_eq!(keys(&view, cx).len(), 3);
}

fn sorted_view(
    cx: &mut TestAppContext,
) -> (
    gpui::Entity<GridView>,
    &mut VisualTestContext,
    crate::ui_tests::test_kit::Orders,
) {
    let (view, cx, orders) = open_live(cx);
    cx.run_until_parked();
    click_header_sort(cx, "paid", Modifiers::default());
    click_header_sort(cx, "customer", Modifiers::shift());
    click_header_sort(cx, "customer", Modifiers::shift());
    (view, cx, orders)
}

#[gpui::test]
fn the_chip_names_every_key_and_its_clear_button_removes_the_sort(cx: &mut TestAppContext) {
    let (view, cx, _orders) = sorted_view(cx);
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("sort-chip").is_some());
    view.read_with(cx, |view, cx| {
        let sort = view.current_sort(cx).expect("the grid is sorted");
        assert_eq!(sort.len(), 2);
    });
    click(cx, "sort-chip-clear");
    assert!(keys(&view, cx).is_empty());
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("sort-chip").is_none());
}

#[gpui::test]
fn the_sort_by_dialog_opens_from_the_palette_with_the_current_keys(cx: &mut TestAppContext) {
    let (view, cx, _orders) = sorted_view(cx);
    cx.update(|window, cx| view.update(cx, |view, cx| view.run_palette_id("sort-by", window, cx)));
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, cx| {
        assert_eq!(view.top_surface(cx), Some(Surface::SortBy));
        assert_eq!(
            view.filters(cx).sort.keys,
            vec![key("paid", true), key("customer", false)]
        );
    });
    assert!(cx.debug_bounds("bar-dialog").is_some());
    assert!(cx.debug_bounds("sort-key-0").is_some());
    assert!(cx.debug_bounds("sort-key-1").is_some());
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |view, cx| assert_eq!(view.top_surface(cx), None));
}

#[gpui::test]
fn the_sort_by_dialog_adds_reorders_and_applies_keys(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.run_until_parked();
    cx.update(|_, cx| view.update(cx, |view, cx| view.open_sort_dialog(cx)));
    cx.update(|window, cx| window.render_frame(cx));
    click(cx, "add-sort-key");
    cx.update(|window, cx| window.render_frame(cx));
    click(cx, "sort-key-direction-1");
    cx.update(|window, cx| window.render_frame(cx));
    click(cx, "sort-key-up-1");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.filters(cx).sort.keys.len(), 2);
        assert!(!view.filters(cx).sort.keys[0].ascending, "the flipped key moved first");
    });
    click(cx, "apply-sort-by");
    view.read_with(cx, |view, cx| {
        assert_eq!(view.top_surface(cx), None);
        assert_eq!(view.grid(cx).local_sort.as_ref().map(SortKeys::len), Some(2));
    });
}

#[gpui::test]
fn the_sort_by_dialog_refuses_a_fourth_key_and_a_repeated_column(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.run_until_parked();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.open_sort_dialog(cx);
            view.add_sort_key(cx);
            view.add_sort_key(cx);
            assert_eq!(view.filters(cx).sort.keys.len(), 3);
            view.add_sort_key(cx);
            assert_eq!(view.filters(cx).sort.keys.len(), 3);
            assert!(view.status.contains("at most 3"), "{}", view.status);
            let taken = view.filters(cx).sort.keys[0].column.clone();
            view.set_sort_key_column(1, &taken, cx);
            assert_ne!(view.filters(cx).sort.keys[1].column, taken);
            assert!(view.status.contains("already a sort key"), "{}", view.status);
        })
    });
}

#[gpui::test]
fn the_funnel_menu_offers_sort_by(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.run_until_parked();
    let funnel = cx.debug_bounds("grid-filter-menu").expect("filter menu");
    cx.simulate_click(funnel.center(), Modifiers::default());
    cx.run_until_parked();
    let entry = cx.update(|window, _| window.find_by_label("Sort by…").bounds());
    cx.simulate_click(entry.center(), Modifiers::default());
    cx.run_until_parked();
    view.read_with(cx, |view, cx| assert_eq!(view.top_surface(cx), Some(Surface::SortBy)));
}

#[gpui::test]
fn a_dialog_apply_after_the_table_changed_is_refused(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.run_until_parked();
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.open_sort_dialog(cx);
            view.update_filters(cx, |filters| {
                filters.sort.table = Some(bookie_gpui::shell::table_info("elsewhere"))
            });
            view.apply_sort_dialog(cx);
            assert!(view.grid(cx).local_sort.is_none());
            assert!(!view.filters(cx).sort.open);
        })
    });
}
