use gpui::TestAppContext;

use crate::{Tab, ui_tests};

#[gpui::test]
fn title_tracks_the_active_tab(cx: &mut TestAppContext) {
    let (view, cx) = ui_tests::open(cx);
    let title = view.read_with(cx, |view, _| format!("{} — BookiE", view.tabs.current().title()));
    assert_eq!(cx.window_title().as_deref(), Some(title.as_str()));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            cx.notify();
        })
    });
    cx.run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("Query 1 — BookiE"));
}

#[gpui::test]
fn privacy_shortcut_masks_the_native_title_without_renaming_the_tab(cx: &mut TestAppContext) {
    let (view, cx) = ui_tests::open(cx);
    let table = bookie_core::TableInfo {
        name: "items".into(),
        schema: Some("private_catalog_probe".into()),
    };
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_table(&table);
            cx.notify();
        });
    });
    cx.run_until_parked();
    assert_eq!(
        cx.window_title().as_deref(),
        Some("private_catalog_probe.items — BookiE")
    );

    cx.simulate_keystrokes("ctrl-shift-f12");
    cx.run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("BookiE"));
    view.read_with(cx, |view, _| {
        assert_eq!(view.tab_title_for_display(view.tabs.current()), "items");
        assert_eq!(view.tabs.current(), &Tab::Table(table));
    });
    cx.simulate_keystrokes("ctrl-shift-f12");
    cx.run_until_parked();
    assert_eq!(
        cx.window_title().as_deref(),
        Some("private_catalog_probe.items — BookiE")
    );
}
