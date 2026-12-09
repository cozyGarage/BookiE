use super::*;

#[gpui::test]
fn editing_a_blob_in_a_text_column_saves_bytes_not_the_preview_label(cx: &mut TestAppContext) {
    use bookie_gpui::model::{Cell, CellText};
    let path = orders();
    let original: Vec<u8> = (0..=u8::MAX).collect();
    let replacement: Vec<u8> = original.iter().rev().copied().collect();
    let hex = original.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        use bookie_core::ConnectOptions;
        let connection = drivers_registry::default_registry()
            .get("sqlite")
            .expect("SQLite driver")
            .connect(ConnectOptions {
                database: path.to_string_lossy().to_string(),
                ..Default::default()
            })
            .await
            .expect("SQLite connection");
        connection
            .execute(&format!("UPDATE orders SET customer = X'{hex}' WHERE id = 1"))
            .await
            .expect("store a BLOB in the TEXT column");
    });
    let (view, cx) = saving_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let cell = view.cell_at(0, 1, cx);
            assert_eq!(cell, Cell::Bytes(original.clone()));
            assert_eq!(view.grid(cx).source.columns()[1].data_type, "TEXT");
            let preview = bookie_gpui::preview::cell_preview(&cell);
            assert!(preview.ends_with("(256 bytes total)"), "{preview}");
            view.set_binary_mode(1, crate::binary_mode::BinaryMode::Hex, cx);
            view.start_edit(0, 1, window, cx);
            assert!(
                view.cell_edit(cx)
                    .active
                    .as_ref()
                    .is_some_and(|editing| editing.full_value)
            );
            let editor = view.cell_edit(cx).value_editor.clone();
            assert_eq!(editor.read(cx).value().as_ref(), cell.display());
            assert_ne!(editor.read(cx).value().as_ref(), preview);
            editor.update(cx, |editor, cx| {
                editor.set_value(&Cell::Bytes(replacement.clone()).display(), window, cx);
            });
            view.apply_active_cell_edit(window, cx);
        });
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.request_save(cx)));
    until(&view, cx, "save review", |view| view.save.pending.is_some());
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    until_with_context(&view, cx, "save finishes", |view, cx| {
        !view.save.busy && view.save.pending.is_none() && view.cell_edit(cx).edits.is_empty()
    });
    let saved = bookie_gpui::live::LiveSession::open(&bookie_gpui::live::Origin::File(path.to_path_buf()))
        .expect("reopen SQLite file");
    use bookie_gpui::source::ResultSource;
    let stored = saved
        .run_query("SELECT customer FROM orders WHERE id = 1", 10)
        .expect("read saved BLOB")
        .row(0)[0]
        .clone();
    assert_eq!(stored, Cell::Bytes(replacement));
}
