use gpui::TestAppContext;

use crate::live_ui_tests::open_live;
use crate::render_probe;

fn parts(renders: usize) -> std::collections::BTreeMap<&'static str, usize> {
    ["grid", "sidebar", "status_bar", "tab_bar", "toolbar"]
        .into_iter()
        .map(|part| (part, renders))
        .collect()
}

#[gpui::test]
fn typing_in_the_sidebar_search_renders_every_window_part_once(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        let handle = view.read(cx).sidebar.search.read(cx).focus_handle_for_tests();
        window.focus(&handle, cx);
    });
    cx.run_until_parked();
    cx.simulate_input("o");
    cx.run_until_parked();
    render_probe::take();
    cx.simulate_input("r");
    cx.run_until_parked();
    assert_eq!(render_probe::take(), parts(1));
}

#[gpui::test]
fn one_notify_renders_every_window_part_once(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.run_until_parked();
    render_probe::take();
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(render_probe::take(), parts(1));
}

#[gpui::test]
fn typing_in_the_sql_editor_renders_every_window_part_once(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_input(cx).update(cx, |editor, cx| editor.focus(window, cx));
        })
    });
    cx.run_until_parked();
    cx.simulate_input("S");
    cx.run_until_parked();
    render_probe::take();
    cx.simulate_input("E");
    cx.run_until_parked();
    assert_eq!(render_probe::take(), parts(1));
}
