use gpui::{Entity, TestAppContext, VisualTestContext};
use gpui_kit::component::input::{LineDecorationProvider as _, Position};
use gpui_kit::test::TestWindowExt as _;

use super::GutterBookmarks;
use crate::GridView;
use crate::live_ui_tests::open_live;

const SCRIPT: &str = "SELECT 1;\nSELECT 2;\nSELECT 3;\nSELECT 4;\nSELECT 5;";

fn open_script(cx: &mut TestAppContext) -> (Entity<GridView>, &mut VisualTestContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_input(cx).update(cx, |input, cx| {
                input.set_value(SCRIPT, window, cx);
                input.focus(window, cx);
            });
        })
    });
    cx.run_until_parked();
    (view, cx)
}

fn move_to(view: &Entity<GridView>, line: u32, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx).update(cx, |input, cx| {
                input.set_cursor_position(Position::new(line, 0), window, cx)
            })
        })
    });
}

fn marked(view: &Entity<GridView>, cx: &mut VisualTestContext) -> Vec<u32> {
    view.read_with(cx, |view, _| view.bookmarks.set.borrow().to_lines())
}

fn cursor_line(view: &Entity<GridView>, cx: &mut VisualTestContext) -> u32 {
    view.read_with(cx, |view, cx| view.sql_input(cx).read(cx).cursor_position().line)
}

fn run(view: &Entity<GridView>, id: &'static str, cx: &mut VisualTestContext) {
    cx.update(|window, cx| view.update(cx, |view, cx| view.run_palette_id(id, window, cx)));
    cx.run_until_parked();
}

#[gpui::test]
fn the_palette_toggles_jumps_wraps_and_clears_bookmarks(cx: &mut TestAppContext) {
    let (view, cx) = open_script(cx);
    for line in [1, 3] {
        move_to(&view, line, cx);
        run(&view, "toggle-bookmark", cx);
    }
    assert_eq!(marked(&view, cx), [1, 3]);

    move_to(&view, 0, cx);
    run(&view, "next-bookmark", cx);
    assert_eq!(cursor_line(&view, cx), 1);
    run(&view, "next-bookmark", cx);
    assert_eq!(cursor_line(&view, cx), 3);
    run(&view, "next-bookmark", cx);
    assert_eq!(cursor_line(&view, cx), 1, "next wraps to the first bookmark");
    run(&view, "previous-bookmark", cx);
    assert_eq!(cursor_line(&view, cx), 3, "previous wraps to the last bookmark");

    run(&view, "toggle-bookmark", cx);
    assert_eq!(marked(&view, cx), [1]);
    run(&view, "clear-bookmarks", cx);
    assert!(marked(&view, cx).is_empty());
    let enabled = |id: &str, view: &Entity<GridView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, cx| {
            view.palette_actions(cx)
                .iter()
                .find(|action| action.id == id)
                .map(|action| action.enabled)
        })
    };
    assert_eq!(enabled("toggle-bookmark", &view, cx), Some(true));
    assert_eq!(enabled("next-bookmark", &view, cx), Some(false));
    assert_eq!(enabled("clear-bookmarks", &view, cx), Some(false));
}

#[gpui::test]
fn the_default_shortcuts_toggle_and_jump(cx: &mut TestAppContext) {
    let (view, cx) = open_script(cx);
    move_to(&view, 2, cx);
    cx.simulate_keystrokes("ctrl-f2");
    assert_eq!(marked(&view, cx), [2]);
    move_to(&view, 4, cx);
    cx.simulate_keystrokes("ctrl-f2");
    assert_eq!(marked(&view, cx), [2, 4]);
    cx.simulate_keystrokes("ctrl-shift-up");
    assert_eq!(cursor_line(&view, cx), 2);
    cx.simulate_keystrokes("ctrl-shift-down");
    assert_eq!(cursor_line(&view, cx), 4);
}

#[gpui::test]
fn bookmarks_are_listed_in_the_keyboard_shortcuts_with_their_chords(cx: &mut TestAppContext) {
    let (view, cx) = open_script(cx);
    let shortcut = |id: &str, view: &Entity<GridView>, cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| view.action_shortcut(id))
    };
    assert_eq!(shortcut("toggle-bookmark", &view, cx).as_deref(), Some("Ctrl+F2"));
    assert_eq!(shortcut("next-bookmark", &view, cx).as_deref(), Some("Ctrl+Shift+Down"));
    assert_eq!(
        shortcut("previous-bookmark", &view, cx).as_deref(),
        Some("Ctrl+Shift+Up")
    );
}

#[gpui::test]
fn the_gutter_marks_exactly_the_bookmarked_visible_rows(cx: &mut TestAppContext) {
    let (view, cx) = open_script(cx);
    for line in [1, 4] {
        move_to(&view, line, cx);
        run(&view, "toggle-bookmark", cx);
    }
    cx.update(|window, cx| window.render_frame(cx));
    let provider = view.read_with(cx, |view, _| GutterBookmarks(view.bookmarks.set.clone()));
    assert!(provider.has_gutter_icons());
    let rows = |range: std::ops::Range<usize>, cx: &mut VisualTestContext| -> Vec<usize> {
        cx.update(|_, cx| {
            provider
                .line_decorations(range, cx)
                .iter()
                .filter(|mark| mark.gutter_icon().is_some())
                .map(|mark| mark.row())
                .collect()
        })
    };
    assert_eq!(rows(0..5, cx), [1, 4]);
    assert_eq!(rows(2..5, cx), [4], "rows scrolled out of view are not asked for");
}

#[gpui::test]
fn bookmarks_follow_their_lines_when_text_is_typed_above_them(cx: &mut TestAppContext) {
    let (view, cx) = open_script(cx);
    move_to(&view, 3, cx);
    run(&view, "toggle-bookmark", cx);
    move_to(&view, 0, cx);
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(
        marked(&view, cx),
        [4],
        "a new line above pushes the bookmark down with its text"
    );
    cx.simulate_keystrokes("backspace");
    cx.run_until_parked();
    assert_eq!(marked(&view, cx), [3], "removing it pulls the bookmark back");
}

#[gpui::test]
fn bookmarks_on_deleted_lines_are_dropped(cx: &mut TestAppContext) {
    let (view, cx) = open_script(cx);
    for line in [1, 2, 4] {
        move_to(&view, line, cx);
        run(&view, "toggle-bookmark", cx);
    }
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx).update(cx, |input, cx| {
                input.set_value("SELECT 1;\nSELECT 4;\nSELECT 5;", window, cx);
            })
        })
    });
    cx.run_until_parked();
    move_to(&view, 0, cx);
    run(&view, "next-bookmark", cx);
    assert_eq!(
        marked(&view, cx),
        [1, 2],
        "a bookmark past the end of the text is dropped"
    );
    assert_eq!(cursor_line(&view, cx), 1);
}

#[gpui::test]
fn bookmarks_come_back_with_a_reopened_closed_query(cx: &mut TestAppContext) {
    let (view, cx) = open_script(cx);
    for line in [0, 3] {
        move_to(&view, line, cx);
        run(&view, "toggle-bookmark", cx);
    }
    let store = view.read_with(cx, |view, _| view.closed_drafts.clone().expect("a draft store"));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let index = view.tabs.active;
            view.close_tab(index, cx);
        })
    });
    assert_eq!(store.len(), 1);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.search.closed = Default::default();
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("", window, cx));
            view.forget_bookmarks();
        })
    });
    assert!(marked(&view, cx).is_empty());
    cx.update(|window, cx| view.update(cx, |view, cx| view.reopen_closed_tab(window, cx)));
    cx.run_until_parked();
    assert_eq!(marked(&view, cx), [0, 3]);
}

#[gpui::test]
fn restoring_bookmarks_ignores_lines_the_text_does_not_have(cx: &mut TestAppContext) {
    let (view, cx) = open_script(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.restore_bookmarks(&[0, 2, 40, 9000], cx)));
    assert_eq!(marked(&view, cx), [0, 2]);
}

#[gpui::test]
fn bookmark_commands_do_nothing_outside_the_editor_tab(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_history();
            view.run_command(bookie_gpui::keymap::Command::ToggleBookmark, window, cx);
        })
    });
    assert!(marked(&view, cx).is_empty());
}
