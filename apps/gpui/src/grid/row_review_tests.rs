use gpui::TestAppContext;
use gpui_kit::test::TestWindowExt;

use crate::grid_edit::EditMode;
use crate::ui_tests::{table_cell_id, test_kit::orders};
use crate::write::save_ui_tests::{saved_customer, saving_view, settle_saving};

fn select_edit_mode(cx: &mut gpui::VisualTestContext, label: &'static str) {
    cx.update(|window, cx| window.render_frame(cx));
    let mode = cx.debug_bounds(label).expect("writable grid offers a send mode");
    cx.simulate_click(mode.center(), Default::default());
    cx.run_until_parked();
}

#[gpui::test]
fn row_mode_reviews_before_leaving_the_edited_row(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    select_edit_mode(cx, "Row");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.start_edit_mode(0, 1, EditMode::Inline, window, cx);
            view.cell_edit(cx)
                .editor
                .clone()
                .update(cx, |editor, cx| editor.set_content("Changed by Row mode", cx));
            view.apply_active_cell_edit(window, cx);
        });
    });
    cx.update(|window, cx| window.render_frame(cx));
    let same_row = cx.update(|window, _| window.find(table_cell_id(0, 2)).bounds());
    cx.simulate_click(same_row.center(), Default::default());
    settle_saving(cx);
    view.read_with(cx, |view, _| assert!(view.save.pending.is_none()));

    let next_row = cx.update(|window, _| window.find(table_cell_id(1, 1)).bounds());
    cx.simulate_click(next_row.center(), Default::default());
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        let pending = view.save.pending.as_ref().expect(&view.status);
        assert!(pending.plan.preview.contains("Changed by Row mode"));
        assert_eq!(pending.plan.expect_one.len(), 1);
        assert_eq!(view.grid(cx).cell_cursor.map(|cursor| cursor.row), Some(0));
    });
    assert_eq!(saved_customer(&path, 1), "Ada");
    cx.simulate_keystrokes("escape");
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.save.pending.is_none());
        assert_eq!(view.cell_edit(cx).edits.len(), 1);
    });
    assert_eq!(saved_customer(&path, 1), "Ada");
}

#[gpui::test]
fn row_mode_reviews_before_crossing_a_page_with_the_same_cursor_offset(cx: &mut TestAppContext) {
    use crate::ui_tests::test_kit::until;
    use crate::write::save_ui_tests::write_session;
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    select_edit_mode(cx, "Row");
    let write = write_session(&path, false);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
            let value = view.grid(cx).pager.resized(1);
            view.update_grid(cx, |grid| grid.pager = value);
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
            view.start_edit_mode(0, 1, EditMode::Inline, window, cx);
            view.cell_edit(cx)
                .editor
                .clone()
                .update(cx, |editor, cx| editor.set_content("Changed before paging", cx));
            view.apply_active_cell_edit(window, cx);
        });
    });
    cx.simulate_keystrokes("down");
    until(&view, cx, "row review", |view| view.save.pending.is_some());
    view.read_with(cx, |view, cx| assert_eq!(view.grid(cx).pager.page(), 0));
    assert_eq!(saved_customer(&path, 1), "Ada");

    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    until(&view, cx, "row saved and reloaded", |view| !view.save.busy);
    assert_eq!(saved_customer(&path, 1), "Changed before paging");
    assert_eq!(saved_customer(&path, 2), "Grace");
}

#[gpui::test]
fn row_mode_rejects_a_multirow_paste_as_one_operation(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    select_edit_mode(cx, "Row");

    let paste = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("Zed\nYan".into()));
            view.update(cx, |view, cx| {
                view.update_grid(cx, |grid| {
                    grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
                });
                view.paste_cells(cx);
            });
        });
    };
    paste(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.cell_edit(cx).edits.is_empty());
        assert!(view.save.pending.is_none());
    });

    select_edit_mode(cx, "Classic");
    paste(cx);
    view.read_with(cx, |view, cx| assert_eq!(view.cell_edit(cx).edits.len(), 2));
}

#[gpui::test]
fn a_row_mode_apply_goes_through_review_and_is_verified_by_re_reading_the_row(cx: &mut TestAppContext) {
    use crate::ui_tests::test_kit::until;
    use crate::write::save_ui_tests::write_session;
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    select_edit_mode(cx, "Row");
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.start_edit_mode(0, 1, EditMode::Inline, window, cx);
            view.cell_edit(cx)
                .editor
                .clone()
                .update(cx, |editor, cx| editor.set_content("Row verified", cx));
            view.apply_active_cell_edit(window, cx);
        });
    });
    cx.update(|window, cx| window.render_frame(cx));
    let next_row = cx.update(|window, _| window.find(table_cell_id(1, 1)).bounds());
    cx.simulate_click(next_row.center(), Default::default());
    settle_saving(cx);
    view.read_with(cx, |view, _| assert!(view.save.pending.is_some(), "{}", view.status));
    assert_eq!(saved_customer(&path, 1), "Ada", "review alone writes nothing");
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    until(&view, cx, "the row is verified", |view| {
        view.status.contains("verified") || view.status.contains("Could not")
    });
    view.read_with(cx, |view, _| {
        assert!(
            view.status.contains("verified by re-reading the rows"),
            "{}",
            view.status
        )
    });
    assert_eq!(saved_customer(&path, 1), "Row verified");
}
