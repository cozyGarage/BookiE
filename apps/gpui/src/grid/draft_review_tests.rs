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
            view.cell_edit(cx)
                .editor
                .clone()
                .update(cx, |editor, cx| editor.set_content("Queued customer", cx));
            view.apply_active_cell_edit(window, cx);
            view.request_save(cx);
        });
    });
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.save.pending.is_none());
        assert!(view.cell_edit(cx).edits.is_empty());
        assert!(view.needs_close_confirmation(cx));
    });
    assert_eq!(saved_customer(&path, 1), "Ada");
}

#[gpui::test]
fn drafts_reopen_their_table_and_keep_other_drafts_queued(cx: &mut TestAppContext) {
    use crate::ui_tests::test_kit::until;
    use crate::write::save_ui_tests::write_session;
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|window, cx| window.render_frame(cx));
    let mode = cx.debug_bounds("Draft").expect("draft mode");
    cx.simulate_click(mode.center(), Default::default());
    cx.run_until_parked();
    let write = write_session(&path, false);
    let queue = |cx: &mut gpui::VisualTestContext, value: &str| {
        cx.update(|window, cx| {
            view.update(cx, |view, cx| {
                view.start_edit_mode(0, 1, EditMode::Inline, window, cx);
                view.cell_edit(cx)
                    .editor
                    .clone()
                    .update(cx, |editor, cx| editor.set_content(value, cx));
                view.apply_active_cell_edit(window, cx);
                view.request_save(cx);
            });
        });
    };
    let attach_write = |cx: &mut gpui::VisualTestContext| {
        cx.update(|_, cx| {
            view.update(cx, |view, _| {
                view.save.write = Some((
                    view.live.as_ref().and_then(|live| live.writable).expect("writable"),
                    write.clone(),
                ));
            });
        });
    };
    attach_write(cx);
    queue(cx, "Order edit");
    let order = view.read_with(cx, |view, _| view.queued_drafts[0].id);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_table_named(&bookie_gpui::shell::table_info("customers"), window, cx)
        });
    });
    until(&view, cx, "customers grid", |view| {
        view.catalog.grid_table.name == "customers"
    });
    queue(cx, "Customer edit");
    view.read_with(cx, |view, _| assert_eq!(view.queued_draft_edit_count(), 2));

    let review_order = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| view.update(cx, |view, cx| view.review_grid_draft(order, window, cx)));
        until(&view, cx, "orders SQL review", |view| view.save.pending.is_some());
        view.read_with(cx, |view, _| {
            assert_eq!(view.catalog.grid_table.name, "orders");
            let plan = &view.save.pending.as_ref().expect("review").plan;
            assert!(plan.preview.contains("Order edit"));
            assert!(!plan.preview.contains("Customer edit"));
        });
    };

    review_order(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.cancel_save(cx)));
    assert_eq!(saved_customer(&path, 1), "Ada");
    view.read_with(cx, |view, _| assert_eq!(view.queued_draft_edit_count(), 2));
    let external_update = |value: &str| {
        write
            .apply(
                &bookie_core::TableInfo {
                    schema: None,
                    name: "orders".into(),
                },
                &bookie_app_services::write_capabilities::TableWriteIntent::Other,
                &[(
                    "UPDATE orders SET customer = ? WHERE id = 1".into(),
                    vec![bookie_core::Value::Text(value.into())],
                )],
                &[0],
                &tokio_util::sync::CancellationToken::new(),
            )
            .ok()
            .expect("external update");
    };
    external_update("Another writer");
    review_order(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    until(&view, cx, "stale draft rejected", |view| !view.save.busy);
    assert_eq!(saved_customer(&path, 1), "Another writer");
    view.read_with(cx, |view, _| assert_eq!(view.queued_draft_edit_count(), 2));

    external_update("Ada");
    attach_write(cx);
    review_order(cx);
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    crate::ui_tests::test_kit::until_with_context(&view, cx, "draft applied and verified", |view, _| {
        !view.save.busy && view.grid_draft(order).is_none()
    });
    assert_eq!(saved_customer(&path, 1), "Order edit");
    view.read_with(cx, |view, _| assert_eq!(view.queued_draft_edit_count(), 1));
}

fn column_info(name: &str, data_type: &str, primary_key: bool) -> bookie_core::ColumnInfo {
    bookie_core::ColumnInfo {
        name: name.into(),
        data_type: data_type.into(),
        nullable: true,
        primary_key,
        is_auto_increment: false,
        default_value: None,
        is_generated: false,
        comment: None,
        collation: None,
        ddl_data_type: None,
        enum_type: None,
        domain_type: None,
    }
}

#[gpui::test]
fn a_draft_notices_changed_columns_and_a_review_on_another_table_says_why(cx: &mut TestAppContext) {
    use crate::ui_tests::test_kit::until;
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|window, cx| window.render_frame(cx));
    let mode = cx.debug_bounds("Draft").expect("draft mode");
    cx.simulate_click(mode.center(), Default::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.start_edit_mode(0, 1, EditMode::Inline, window, cx);
            view.cell_edit(cx)
                .editor
                .clone()
                .update(cx, |editor, cx| editor.set_content("Queued customer", cx));
            view.apply_active_cell_edit(window, cx);
            view.request_save(cx);
        });
    });
    settle_saving(cx);
    let id = view.read_with(cx, |view, _| view.queued_drafts[0].id);
    view.read_with(cx, |view, _| {
        let draft = view.grid_draft(id).expect("queued draft");
        let current: Vec<_> = draft
            .columns
            .iter()
            .map(|column| column_info(&column.name, &column.data_type, column.primary_key))
            .collect();
        assert!(draft.validate_columns(&current).is_ok());
        assert!(draft.validate_columns(&current[1..]).is_err(), "a dropped column");
        let mut added = current.clone();
        added.push(column_info("extra", "text", false));
        assert!(draft.validate_columns(&added).is_err(), "an added column");
        let mut retyped = current.clone();
        retyped[1].data_type = "integer".into();
        assert!(draft.validate_columns(&retyped).is_err(), "a changed type");
        let mut rekeyed = current.clone();
        rekeyed[1].primary_key = !rekeyed[1].primary_key;
        assert!(draft.validate_columns(&rekeyed).is_err(), "a changed key flag");
    });
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.open_table_named(&bookie_gpui::shell::table_info("customers"), window, cx)
        });
    });
    until(&view, cx, "customers grid", |view| {
        view.catalog.grid_table.name == "customers"
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.prepare_grid_draft(id, cx)));
    view.read_with(cx, |view, _| {
        assert_eq!(view.status, "Open the draft's table to review it");
        assert!(view.save.pending.is_none());
        assert!(view.grid_draft(id).is_some(), "the draft stays queued");
    });
}

fn draft_view<'a>(
    cx: &'a mut TestAppContext,
    path: &std::path::Path,
) -> (gpui::Entity<crate::GridView>, &'a mut gpui::VisualTestContext) {
    let (view, cx) = saving_view(cx, path);
    cx.update(|window, cx| window.render_frame(cx));
    let mode = cx.debug_bounds("Draft").expect("draft mode");
    cx.simulate_click(mode.center(), Default::default());
    cx.run_until_parked();
    (view, cx)
}

fn edit_first_cell(view: &gpui::Entity<crate::GridView>, cx: &mut gpui::VisualTestContext, value: &str) {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.start_edit_mode(0, 1, EditMode::Inline, window, cx);
            view.cell_edit(cx)
                .editor
                .clone()
                .update(cx, |editor, cx| editor.set_content(value, cx));
            view.apply_active_cell_edit(window, cx);
            view.request_save(cx);
        });
    });
    settle_saving(cx);
}

#[gpui::test]
fn discarding_a_draft_asks_first_and_keep_leaves_it_queued(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = draft_view(cx, &path);
    edit_first_cell(&view, cx, "Queued customer");
    let id = view.read_with(cx, |view, _| view.queued_drafts[0].id);
    cx.update(|_, cx| view.update(cx, |view, cx| view.ask_to_discard_draft(id, cx)));
    view.read_with(cx, |view, cx| {
        assert_eq!(view.discard_draft_confirm, Some(id));
        assert_eq!(view.top_surface(cx), Some(crate::ui::keys::Surface::DiscardDraft));
        assert!(view.grid_draft(id).is_some(), "asking does not discard");
    });
    cx.update(|_, cx| view.update(cx, |view, cx| view.close_top_surface(cx)));
    view.read_with(cx, |view, _| {
        assert!(view.discard_draft_confirm.is_none());
        assert!(view.grid_draft(id).is_some(), "Escape keeps the draft");
        assert_eq!(view.status, "Kept the queued draft");
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.ask_to_discard_draft(id, cx);
            view.confirm_discard_draft(cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert!(view.grid_draft(id).is_none(), "confirming discards the draft");
        assert!(view.discard_draft_confirm.is_none());
    });
}

#[gpui::test]
fn a_draft_apply_goes_through_review_and_is_verified_by_re_reading_the_row(cx: &mut TestAppContext) {
    use crate::ui_tests::test_kit::until;
    use crate::write::save_ui_tests::write_session;
    let path = orders();
    let (view, cx) = draft_view(cx, &path);
    let write = write_session(&path, false);
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            let id = view.live.as_ref().and_then(|live| live.writable).expect("writable");
            view.save.write = Some((id, write));
        })
    });
    edit_first_cell(&view, cx, "Draft verified");
    assert_eq!(saved_customer(&path, 1), "Ada", "a queued draft writes nothing");
    let id = view.read_with(cx, |view, _| view.queued_drafts[0].id);
    cx.update(|window, cx| view.update(cx, |view, cx| view.review_grid_draft(id, window, cx)));
    until(&view, cx, "the draft review opens", |view| view.save.pending.is_some());
    assert_eq!(saved_customer(&path, 1), "Ada", "review alone writes nothing");
    cx.update(|_, cx| view.update(cx, |view, cx| view.confirm_save(cx)));
    until(&view, cx, "the draft is verified", |view| {
        view.status.contains("verified") || view.status.contains("Could not")
    });
    view.read_with(cx, |view, _| {
        assert!(
            view.status.contains("verified by re-reading the rows"),
            "{}",
            view.status
        )
    });
    assert_eq!(saved_customer(&path, 1), "Draft verified");
}

#[gpui::test]
fn a_queued_draft_stays_listed_while_the_query_grid_is_shown(cx: &mut TestAppContext) {
    let path = orders();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|window, cx| window.render_frame(cx));
    let mode = cx.debug_bounds("Draft").expect("draft mode");
    cx.simulate_click(mode.center(), Default::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.start_edit_mode(0, 1, EditMode::Inline, window, cx);
            view.cell_edit(cx)
                .editor
                .clone()
                .update(cx, |editor, cx| editor.set_content("Queued customer", cx));
            view.apply_active_cell_edit(window, cx);
            view.request_save(cx);
        });
    });
    settle_saving(cx);
    let id = view.read_with(cx, |view, _| view.queued_drafts[0].id);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
        })
    });
    view.read_with(cx, |view, _| {
        assert!(view.grid_is_query);
        assert!(
            view.grid_draft(id).is_some(),
            "the query grid still lists the queued draft"
        );
    });
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.debug_bounds("grid-draft-queue").is_some(),
        "the draft queue button stays in the toolbar"
    );
}
