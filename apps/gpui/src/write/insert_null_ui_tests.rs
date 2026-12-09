use gpui::TestAppContext;
use gpui_kit::test::{TestQueryExt, TestWindowExt};

use crate::ui_tests::test_kit::orders;
use crate::write::save_ui_tests::{saving_view, settle_saving, write_session};
use bookie_gpui::source::ResultSource;

#[gpui::test]
fn setting_a_new_row_field_to_null_inserts_sql_null(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    cx.simulate_keystrokes("ctrl-n");
    settle_saving(cx);

    let note_index = view.read_with(cx, |view, _| {
        view.insert
            .fields
            .iter()
            .position(|field| field.name == "note")
            .expect("the nullable note is shown")
    });
    let set_null = cx.update(|window, cx| {
        window.render_frame(cx);
        window.find(("insert-null", note_index)).bounds()
    });
    cx.simulate_click(set_null.center(), Default::default());
    settle_saving(cx);
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find_by_label("Use input").is_some());
    });
    view.read_with(cx, |view, _| {
        assert!(
            view.insert
                .fields
                .iter()
                .find(|field| field.name == "note")
                .is_some_and(|field| field.explicit_null && field.nullable),
            "the nullable note is explicitly set to NULL"
        );
    });

    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            for (name, value) in [("customer", "Explicit NULL"), ("total", "4.5"), ("paid", "1")] {
                let field = view
                    .insert
                    .fields
                    .iter()
                    .find(|field| field.name == name)
                    .expect("insert field");
                field.input.update(cx, |input, cx| input.set_content(value, cx));
            }
            view.review_insert(cx);
        })
    });
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        let pending = view.save.pending.as_ref().expect("insert review is shown");
        assert!(pending.plan.preview.contains("NULL"), "{}", pending.plan.preview);
    });
    let before_insert = bookie_gpui::live::LiveSession::open(&bookie_gpui::live::Origin::File(path.to_path_buf()))
        .expect("open orders");
    assert_eq!(
        before_insert
            .run_query("SELECT note FROM orders WHERE customer = 'Explicit NULL'", 10)
            .expect("query orders")
            .total(),
        0,
        "nothing is inserted before confirmation"
    );

    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    settle_saving(cx);
    let live = bookie_gpui::live::LiveSession::open(&bookie_gpui::live::Origin::File(path.to_path_buf()))
        .expect("open inserted row");
    let result = live
        .run_query("SELECT note FROM orders WHERE customer = 'Explicit NULL'", 10)
        .expect("read inserted row");
    assert_eq!(result.total(), 1);
    assert_eq!(result.row(0)[0], bookie_gpui::model::Cell::Null);
}
