use super::*;

#[gpui::test]
fn a_column_can_take_a_name_freed_by_a_reviewed_drop(cx: &mut TestAppContext) {
    use bookie_app_services::structure_change_plan::StructureChangeKind::{DropColumn, RenameColumn};

    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    let original = scalar_text(&view, cx, "SELECT customer FROM orders WHERE id = 1");

    for (kind, text, expected_columns) in [
        (DropColumn, "note", "id,customer,total,paid"),
        (RenameColumn, "customer note", "id,note,total,paid"),
    ] {
        cx.update(|_, cx| view.update(cx, |view, cx| view.open_structure_bar(kind, cx)));
        set_structure_text(&view, cx, text);
        cx.update(|_, cx| view.update(cx, |view, cx| view.review_structure(cx)));
        until(&view, cx, "structure review", |view| view.save.pending.is_some());
        cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
        until_with_context(&view, cx, "structure save", |view, _| {
            !view.save.busy && view.save.pending.is_none()
        });
        view.read_with(cx, |view, _| {
            assert!(
                view.save.banner.as_ref().is_some_and(|(_, error)| !error),
                "{:?}",
                view.save.banner
            );
        });
        assert_eq!(table_columns_of(&view, cx), expected_columns);
    }

    assert_eq!(scalar_text(&view, cx, "SELECT note FROM orders WHERE id = 1"), original);
}
