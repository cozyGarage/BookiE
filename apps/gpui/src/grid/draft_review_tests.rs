use gpui::TestAppContext;
use gpui_kit::test::TestWindowExt;

use crate::grid_edit::EditMode;
use crate::ui_tests::test_kit::orders;
use crate::write::save_ui_tests::{saved_customer, saving_view, settle_saving};

#[gpui::test]
fn draft_mode_queues_edits_without_opening_a_write_review(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|window, cx| window.render_frame(cx));
    let mode = cx.debug_bounds("Draft").expect("writable grid offers Draft mode");
    cx.simulate_click(mode.center(), Default::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.start_edit_mode(0, 1, EditMode::Inline, window, cx);
            view.cell_edit
                .editor
                .update(cx, |editor, cx| editor.set_content("Queued customer", cx));
            view.apply_active_cell_edit(window, cx);
            view.request_save(cx);
        });
    });
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(view.save.pending.is_none());
        assert!(view.cell_edit.edits.is_empty());
        assert!(view.needs_close_confirmation());
    });
    assert_eq!(saved_customer(&path, 1), "Ada");
}
