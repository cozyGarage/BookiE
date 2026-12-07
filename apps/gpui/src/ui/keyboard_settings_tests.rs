use bookie_gpui::keymap::{Chord, Command, Keymap};
use gpui::{Focusable, TestAppContext};
use gpui_kit::test::TestWindowExt;

use crate::ui_tests::open;

fn record(view: &gpui::Entity<crate::GridView>, cx: &mut gpui::VisualTestContext, command: Command, keys: &str) {
    cx.update(|window, cx| view.update(cx, |view, cx| view.start_recording_shortcut(command, window, cx)));
    cx.simulate_keystrokes(keys);
    cx.run_until_parked();
}

#[gpui::test]
fn a_recorded_shortcut_replaces_the_old_one_and_names_the_command_it_takes_from(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    record(&view, cx, Command::Filter, "ctrl-g");
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.keymap.binding(Command::Filter),
            Some(&Chord::parse("ctrl-g").unwrap())
        );
        assert_eq!(view.recording_shortcut, None);
    });

    record(&view, cx, Command::Filter, "ctrl-b");
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.keymap.binding(Command::Filter),
            Some(&Chord::parse("ctrl-g").unwrap()),
            "a used shortcut is not taken until the user confirms"
        );
        assert!(view.keymap.binding(Command::ToggleSidebar).is_some());
        assert!(view.pending_shortcut.is_some());
        assert!(view.status.contains(Command::ToggleSidebar.title()), "{}", view.status);
    });
    view.update(cx, |view, cx| view.replace_pending_shortcut(cx));
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.keymap.binding(Command::Filter),
            Some(&Chord::parse("ctrl-b").unwrap())
        );
        assert_eq!(view.keymap.binding(Command::ToggleSidebar), None);
        assert!(view.pending_shortcut.is_none());
        assert!(view.status.contains(Command::ToggleSidebar.title()), "{}", view.status);
    });

    record(&view, cx, Command::Filter, "escape");
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.keymap.binding(Command::Filter),
            Some(&Chord::parse("ctrl-b").unwrap())
        );
        assert_eq!(view.status, "Shortcut unchanged");
    });

    view.update(cx, |view, cx| {
        view.remove_shortcut(Command::Filter, cx);
        assert_eq!(view.keymap.binding(Command::Filter), None);
        view.reset_shortcut(Command::Filter, cx);
        view.reset_shortcut(Command::ToggleSidebar, cx);
        assert_eq!(view.keymap, Keymap::default());
    });
}

#[gpui::test]
fn resetting_a_shortcut_asks_before_replacing_its_current_owner(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        let default = Keymap::default().binding(Command::ToggleSidebar).cloned().unwrap();
        view.keymap.rebind_taking(Command::Filter, default.clone());
        view.reset_shortcut(Command::ToggleSidebar, cx);
        assert_eq!(view.keymap.binding(Command::Filter), Some(&default));
        assert_eq!(view.keymap.binding(Command::ToggleSidebar), None);
        assert!(view.pending_shortcut.is_some());
        view.keep_existing_shortcut(cx);
        assert_eq!(view.keymap.binding(Command::Filter), Some(&default));
        view.reset_shortcut(Command::ToggleSidebar, cx);
        view.replace_pending_shortcut(cx);
        assert_eq!(view.keymap.binding(Command::Filter), None);
        assert_eq!(view.keymap.binding(Command::ToggleSidebar), Some(&default));
    });
}

#[gpui::test]
fn keeping_the_existing_shortcut_leaves_both_commands_as_they_were(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let before = view.read_with(cx, |view, _| view.keymap.clone());
    record(&view, cx, Command::Filter, "ctrl-b");
    view.update(cx, |view, cx| view.keep_existing_shortcut(cx));
    view.read_with(cx, |view, _| {
        assert_eq!(view.keymap, before);
        assert!(view.pending_shortcut.is_none());
        assert_eq!(view.status, "Shortcut unchanged");
    });
}

#[gpui::test]
fn the_recorder_refuses_plain_and_shift_only_printable_keys(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let before = view.read_with(cx, |view, _| view.keymap.binding(Command::Filter).cloned());
    record(&view, cx, Command::Filter, "g");
    view.read_with(cx, |view, _| {
        assert_eq!(view.keymap.binding(Command::Filter), before.as_ref());
        assert_eq!(view.recording_shortcut, None);
        assert!(
            view.status.contains("Ctrl") || view.status.contains("Alt") || view.status.contains("function"),
            "{}",
            view.status
        );
    });

    record(&view, cx, Command::Filter, "shift-g");
    view.read_with(cx, |view, _| {
        assert_eq!(view.keymap.binding(Command::Filter), before.as_ref());
        assert_eq!(view.recording_shortcut, None);
        assert!(
            view.status.contains("Ctrl") || view.status.contains("Alt") || view.status.contains("function"),
            "{}",
            view.status
        );
    });
}

#[gpui::test]
fn a_plain_bound_key_does_not_run_while_typing_in_the_editor_or_a_form_field(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |view, _| {
        view.keymap
            .rebind_taking(Command::ToggleSidebar, Chord::new(false, false, false, "g"));
        view.sidebar.open = true;
    });

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_input(cx).update(cx, |editor, cx| editor.focus(window, cx));
        });
    });
    cx.simulate_keystrokes("g");
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.sidebar.open, "plain g must type into the SQL editor");
    });

    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.update_filters(cx, |filters| filters.filter_visible = true);
            window.focus(&view.filters(cx).filter.read(cx).focus_handle(cx), cx);
        });
    });
    cx.simulate_keystrokes("g");
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.sidebar.open, "plain g must type into the filter field");
    });
}

#[gpui::test]
fn the_palette_opens_settings_on_the_keyboard_page(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(900.0)));
    cx.update(|window, cx| view.update(cx, |view, cx| view.run_palette_id("keyboard-shortcuts", window, cx)));
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("settings-card").is_some(), "the settings page is shown");
    assert!(
        cx.debug_bounds("shortcut-filter").is_some(),
        "the keyboard page lists every shortcut"
    );
    assert!(cx.debug_bounds("shortcut-palette").is_some());
}

#[gpui::test]
fn keyboard_actions_fit_inside_settings_at_narrow_width(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(900.0), gpui::px(900.0)));
    cx.update(|window, cx| view.update(cx, |view, cx| view.run_palette_id("keyboard-shortcuts", window, cx)));
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    view.update(cx, |view, cx| view.remove_shortcut(Command::Palette, cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    let reset = cx.debug_bounds("shortcut-reset-palette").expect("Reset is visible");
    cx.simulate_click(reset.center(), Default::default());
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert_eq!(
            view.keymap.binding(Command::Palette),
            Keymap::default().binding(Command::Palette)
        );
    });
}

#[gpui::test]
fn the_appearance_page_lists_every_theme_and_applies_one_on_click(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    cx.simulate_resize(gpui::size(gpui::px(1400.0), gpui::px(2400.0)));
    cx.update(|_, cx| crate::ui_theme::load_bundled_themes(cx));
    view.update(cx, |view, cx| {
        view.open_settings_page(crate::keyboard_settings_ui::SettingsPage::Appearance, cx);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    let names = cx.update(|_, cx| crate::GridView::theme_names(cx));
    assert_eq!(names.len(), 20, "two built-in themes and 18 bundled ones: {names:?}");
    assert!(
        cx.debug_bounds("theme-option-BookiE Light").is_some(),
        "the current theme is listed"
    );
    let nord = cx
        .debug_bounds("theme-option-Nord")
        .expect("Nord is listed with a Use button");
    cx.simulate_click(nord.center(), Default::default());
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.fonts.settings.theme, "Nord");
        assert!(<bookie_gpui::theme::Theme as crate::ui_theme::ThemeExt>::current(cx).dark);
    });
}
