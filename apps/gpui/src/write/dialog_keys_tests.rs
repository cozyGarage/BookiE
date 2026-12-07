use gpui::{Focusable, KeyDownEvent, KeyUpEvent, Keystroke, TestAppContext};
use gpui_kit::test::TestWindowExt;

use crate::GridView;
use crate::save_ui_tests::{saving_view, settle_saving};
use crate::ui::keys::Surface;
use crate::ui_tests::test_kit::orders;
use bookie_app_services::structure_change_plan::StructureChangeKind;

fn press_key(cx: &mut gpui::VisualTestContext, key: &str) {
    let keystroke = cx.update(|_, cx| Keystroke::parse_with_os(key, cx.platform_info().os).unwrap());
    cx.simulate_event(KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(KeyUpEvent { keystroke });
}

type Opener = fn(&mut GridView, &mut gpui::Context<GridView>);

fn openers() -> Vec<(Surface, Opener)> {
    vec![
        (Surface::Import, |view, cx| view.open_import_bar(cx)),
        (Surface::ExportFile, |view, cx| view.open_export_file_bar(cx)),
        (Surface::SchemaDiagram, |view, cx| view.open_schema_diagram_bar(cx)),
        (Surface::Insert, |view, cx| view.open_insert_form(cx)),
        (Surface::Structure, |view, cx| {
            view.open_structure_bar(StructureChangeKind::DropColumn, cx)
        }),
        (Surface::SetCells, |view, cx| {
            view.update_grid(cx, |grid| {
                grid.selection = Some(crate::Selection { anchor: 0, focus: 1 })
            });
            view.update_grid(cx, |grid| {
                grid.cell_cursor = Some(bookie_results::grid_cursor::Cursor { row: 0, column: 1 })
            });
            view.open_set_cells_bar(cx);
        }),
        (Surface::SqlFile, |view, cx| view.open_sql_file_bar(false, cx)),
        (Surface::Backup, |view, _| view.search.backup.open = true),
        (Surface::TablesExport, |view, _| view.search.tables_export.open = true),
        (Surface::Resolve, |view, _| view.resolve.open = true),
        (Surface::StructureInfo, |view, _| {
            view.structure.info = Some("Column details".into())
        }),
        (Surface::FilterRule, |view, cx| view.open_filter_rule_bar(cx)),
        (Surface::SortBy, |view, cx| view.open_sort_dialog(cx)),
        (Surface::ValueSearch, |view, cx| view.open_value_search_bar(cx)),
    ]
}

fn open_surface(view: &gpui::Entity<GridView>, cx: &mut gpui::VisualTestContext, opener: Opener) {
    cx.update(|_, cx| view.update(cx, opener));
    settle_saving(cx);
    cx.update(|window, cx| window.render_frame(cx));
}

#[gpui::test]
fn escape_closes_every_one_shot_dialog_and_changes_nothing(cx: &mut TestAppContext) {
    let fixture = orders();
    let path = fixture.to_path_buf();
    let (view, cx) = saving_view(cx, &path);
    let grid_focus = cx.update(|_, cx| view.read(cx).table_focus(cx));
    for (surface, opener) in openers() {
        open_surface(&view, cx, opener);
        view.read_with(cx, |view, cx| {
            assert_eq!(view.top_surface(cx), Some(surface), "{}", view.status)
        });
        cx.simulate_keystrokes("escape");
        settle_saving(cx);
        cx.update(|window, cx| window.render_frame(cx));
        view.read_with(cx, |view, cx| {
            assert_eq!(view.top_surface(cx), None, "{surface:?} stays open");
            assert!(view.cell_edit(cx).edits.is_empty(), "{surface:?} changed a cell");
            assert!(view.save.pending.is_none(), "{surface:?} started a write");
        });
        assert!(cx.debug_bounds("bar-dialog").is_none(), "{surface:?} is still drawn");
        assert!(
            cx.update(|window, _| grid_focus.is_focused(window)),
            "{surface:?} returns focus to the grid"
        );
    }
    std::fs::remove_file(&path).ok();
}

#[gpui::test]
fn import_export_and_insert_focus_the_first_field_and_return_to_the_grid(cx: &mut TestAppContext) {
    let fixture = orders();
    let path = fixture.to_path_buf();
    let (view, cx) = saving_view(cx, &path);
    let openers = openers();
    for surface in [Surface::Import, Surface::ExportFile, Surface::Insert] {
        let opener = openers
            .iter()
            .find(|(candidate, _)| *candidate == surface)
            .expect("the surface is listed")
            .1;
        open_surface(&view, cx, opener);
        let input_focused = cx.update(|window, cx| {
            let view = view.read(cx);
            match surface {
                Surface::Import => view
                    .import
                    .input
                    .as_ref()
                    .is_some_and(|input| input.read(cx).focus_handle_for_tests().is_focused(window)),
                Surface::ExportFile => view
                    .export
                    .file
                    .input
                    .as_ref()
                    .is_some_and(|input| input.read(cx).focus_handle_for_tests().is_focused(window)),
                Surface::Insert => view
                    .insert
                    .fields
                    .first()
                    .is_some_and(|field| field.input.read(cx).focus_handle_for_tests().is_focused(window)),
                _ => false,
            }
        });
        assert!(input_focused, "{surface:?} focuses its first field");
        cx.simulate_keystrokes("escape");
        settle_saving(cx);
        assert!(
            cx.update(|window, cx| view.read(cx).table_focus(cx).is_focused(window)),
            "{surface:?} returns focus to the grid"
        );
    }
    std::fs::remove_file(&path).ok();
}

#[gpui::test]
fn one_shot_steps_open_centred_and_leave_the_grid_where_it_was(cx: &mut TestAppContext) {
    let fixture = orders();
    let path = fixture.to_path_buf();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|window, cx| window.render_frame(cx));
    let grid = cx.debug_bounds("grid-pager").expect("the grid is drawn");
    let rendered = [Surface::Structure, Surface::SetCells, Surface::SqlFile];
    for (surface, opener) in openers().into_iter().filter(|(surface, _)| rendered.contains(surface)) {
        open_surface(&view, cx, opener);
        assert!(cx.debug_bounds("bar-dialog").is_some(), "{surface:?} opens as a dialog");
        let moved = cx.debug_bounds("grid-pager").expect("the grid stays drawn");
        assert_eq!(moved.origin, grid.origin, "{surface:?} pushed the grid");
        cx.simulate_keystrokes("escape");
        settle_saving(cx);
    }
    std::fs::remove_file(&path).ok();
}

#[gpui::test]
fn enter_submits_a_safe_step(cx: &mut TestAppContext) {
    let fixture = orders();
    let path = fixture.to_path_buf();
    let (view, cx) = saving_view(cx, &path);
    let (_, opener) = openers()
        .into_iter()
        .find(|(surface, _)| *surface == Surface::SetCells)
        .expect("set cells is listed");
    open_surface(&view, cx, opener);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let input = view.cell_edit(cx).set.input.clone().expect("the value field");
            input.update(cx, |input, cx| input.set_content("bulk", cx));
        })
    });
    cx.simulate_keystrokes("enter");
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.top_surface(cx), None, "{}", view.status);
        assert_eq!(view.cell_edit(cx).edits.len(), 2, "{}", view.status);
    });
    std::fs::remove_file(&path).ok();
}

#[gpui::test]
fn enter_does_not_confirm_a_destructive_review(cx: &mut TestAppContext) {
    let fixture = orders();
    let path = fixture.to_path_buf();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.open_structure_bar(StructureChangeKind::DropTable, cx)
        })
    });
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let input = view.structure.input.clone().expect("the structure field");
            input.update(cx, |input, cx| input.set_content("orders", cx));
        })
    });
    cx.simulate_keystrokes("enter");
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        let pending = view.save.pending.as_ref().expect("enter opens the review");
        assert!(pending.destructive);
    });
    cx.simulate_keystrokes("enter");
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(view.save.pending.is_some(), "enter does not drop the table");
    });
    cx.simulate_keystrokes("escape");
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert_eq!(view.top_surface(cx), Some(Surface::Structure))
    });
    std::fs::remove_file(&path).ok();
}

#[gpui::test]
fn the_host_key_prompt_cancels_on_escape_and_has_no_enter_default(cx: &mut TestAppContext) {
    let fixture = orders();
    let path = fixture.to_path_buf();
    let (view, cx) = saving_view(cx, &path);
    let grid_focus = cx.update(|_, cx| view.read(cx).table_focus(cx));
    let (respond, mut answer) = tokio::sync::oneshot::channel();
    let pending = bookie_app_services::ssh_prompt::PendingHostKey {
        host: "db.example".into(),
        algorithm: "ssh-ed25519".into(),
        fingerprint: "SHA256:abc".into(),
        respond,
    };
    cx.update(|_, cx| view.update(cx, |view, _| view.host_key.current = Some(pending.into())));
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("host-key-dialog").is_some());
    cx.simulate_keystrokes("enter");
    view.read_with(cx, |view, cx| assert_eq!(view.top_surface(cx), Some(Surface::HostKey)));
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |view, cx| assert_eq!(view.top_surface(cx), None));
    assert_eq!(answer.try_recv().ok(), Some(false), "escape refuses the key");
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.update(|window, _| grid_focus.is_focused(window)),
        "Escape returns focus to the grid"
    );

    let (respond, mut trust_answer) = tokio::sync::oneshot::channel();
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            view.host_key.current = Some(
                bookie_app_services::ssh_prompt::PendingHostKey {
                    host: "db.example".into(),
                    algorithm: "ssh-ed25519".into(),
                    fingerprint: "SHA256:abc".into(),
                    respond,
                }
                .into(),
            );
        })
    });
    cx.update(|window, cx| window.render_frame(cx));
    let focus = cx.update(|_, cx| view.read(cx).surface_focus.handles[&Surface::HostKey].clone());
    cx.simulate_keystrokes("tab");
    assert!(
        !cx.update(|window, _| focus.is_focused(window)),
        "Tab moves from the dialog to Trust"
    );
    press_key(cx, "enter");
    assert_eq!(trust_answer.try_recv().ok(), Some(true), "Tab and Enter trust the key");
    cx.update(|window, cx| window.render_frame(cx));
    assert!(
        cx.update(|window, _| grid_focus.is_focused(window)),
        "Trust returns focus to the grid"
    );
    std::fs::remove_file(&path).ok();
}

#[gpui::test]
fn host_key_dialog_keeps_tab_traversal_inside_its_focus_trap(cx: &mut TestAppContext) {
    let fixture = orders();
    let path = fixture.to_path_buf();
    let (view, cx) = saving_view(cx, &path);
    let (respond, _answer) = tokio::sync::oneshot::channel();
    cx.update(|_, cx| {
        view.update(cx, |view, _| {
            view.host_key.current = Some(
                bookie_app_services::ssh_prompt::PendingHostKey {
                    host: "db.example".into(),
                    algorithm: "ssh-ed25519".into(),
                    fingerprint: "SHA256:abc".into(),
                    respond,
                }
                .into(),
            );
        })
    });
    cx.update(|window, cx| window.render_frame(cx));
    let trap = cx.update(|_, cx| view.read(cx).surface_focus.handles[&Surface::HostKey].clone());
    assert!(cx.update(|window, cx| {
        gpui_kit::base::active_focus_trap(window, cx).is_some_and(|active| active.contains(&trap, window))
    }));
    for _ in 0..12 {
        cx.simulate_keystrokes("tab");
        assert!(cx.update(|window, cx| trap.contains_focused(window, cx)));
    }
    cx.simulate_keystrokes("shift-tab");
    assert!(cx.update(|window, cx| trap.contains_focused(window, cx)));
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |view, cx| assert_eq!(view.top_surface(cx), None));
    std::fs::remove_file(&path).ok();
}

#[gpui::test]
fn approval_actions_can_be_approved_and_denied_with_the_keyboard(cx: &mut TestAppContext) {
    use bookie_app_services::approval_prompt::{ApprovalOutcome, PendingApproval, sample_request};

    let fixture = orders();
    let path = fixture.to_path_buf();
    let (view, cx) = saving_view(cx, &path);
    for (keys, expected) in [
        ("tab enter", ApprovalOutcome::AllowOnce),
        ("tab tab space", ApprovalOutcome::Deny),
    ] {
        let grid_focus = cx.update(|_, cx| view.read(cx).table_focus(cx));
        let (respond, mut answer) = tokio::sync::oneshot::channel();
        cx.update(|_, cx| {
            view.update(cx, |view, cx| {
                view.approval.current = Some(PendingApproval {
                    request: sample_request("UPDATE t SET a = 1"),
                    respond,
                });
                cx.notify();
            })
        });
        cx.update(|window, cx| window.render_frame(cx));
        let focus = cx.update(|_, cx| view.read(cx).surface_focus.handles[&Surface::Approval].clone());
        for key in keys.split_whitespace() {
            if key == "tab" {
                cx.simulate_keystrokes("tab");
            } else {
                press_key(cx, key);
            }
        }
        assert!(
            !cx.update(|window, _| focus.is_focused(window)),
            "Tab reaches an approval action"
        );
        cx.run_until_parked();
        assert_eq!(answer.try_recv().ok(), Some(expected), "{keys} answers the prompt");
        cx.update(|window, cx| window.render_frame(cx));
        assert!(
            cx.update(|window, _| grid_focus.is_focused(window)),
            "{keys} returns focus to the grid"
        );
    }
    std::fs::remove_file(&path).ok();
}

#[gpui::test]
fn escape_closes_the_connection_dialog_above_the_notification_drawer(cx: &mut TestAppContext) {
    let fixture = orders();
    let path = fixture.to_path_buf();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.notices.open = true;
            view.open_connection_dialog(cx);
        })
    });
    cx.update(|window, cx| window.render_frame(cx));
    assert!(cx.debug_bounds("notifications-list").is_some());
    assert!(cx.debug_bounds("connection-dialog").is_some());

    cx.simulate_keystrokes("escape");
    view.read_with(cx, |view, _| {
        assert!(!view.connection_form.open, "Escape closes the topmost dialog");
        assert!(view.notices.open, "the covered notification drawer stays open");
    });
    std::fs::remove_file(&path).ok();
}

#[gpui::test]
fn escape_closes_notifications_without_stopping_a_focused_query(cx: &mut TestAppContext) {
    let fixture = orders();
    let path = fixture.to_path_buf();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.notices.open = true;
            view.queries.cancel = tokio_util::sync::CancellationToken::new();
            view.panel.running = Some((view.queries.generation, std::time::Instant::now()));
            view.sql_input(cx).update(cx, |editor, cx| editor.focus(window, cx));
        })
    });
    view.read_with(cx, |view, _| assert!(view.can_stop_query(), "the test query is active"));
    assert!(
        cx.update(|window, cx| { view.read(cx).surface_focus.handles[&Surface::Notifications].is_focused(window) })
    );
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| window.render_frame(cx));
    view.read_with(cx, |view, _| {
        assert!(!view.notices.open, "Escape closes the notification drawer");
        assert!(
            !view.queries.cancel.is_cancelled(),
            "closing the drawer does not stop the query"
        );
    });
    assert!(
        cx.update(|window, cx| { view.read(cx).sql_input(cx).read(cx).focus_handle(cx).is_focused(window) }),
        "closing the drawer returns focus to the query editor"
    );
    std::fs::remove_file(&path).ok();
}

#[gpui::test]
fn notifications_can_be_dismissed_with_tab_and_space(cx: &mut TestAppContext) {
    use crate::ui::notifications::NoticeKind;

    let fixture = orders();
    let path = fixture.to_path_buf();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.notices
                .push("A connection needs attention".into(), NoticeKind::Error);
            view.notices.open = true;
            cx.notify();
        })
    });
    cx.update(|window, cx| window.render_frame(cx));
    let focus = cx.update(|_, cx| view.read(cx).surface_focus.handles[&Surface::Notifications].clone());
    cx.simulate_keystrokes("tab");
    assert!(
        !cx.update(|window, _| focus.is_focused(window)),
        "Tab reaches the close button"
    );
    cx.simulate_keystrokes("tab");
    press_key(cx, "space");
    cx.run_until_parked();
    view.read_with(cx, |view, _| {
        assert!(view.notices.open, "dismissing an item leaves the drawer open");
        assert!(view.notices.items.is_empty(), "Tab and Space dismiss the notice");
    });
    std::fs::remove_file(&path).ok();
}

#[gpui::test]
fn escape_closes_notifications_above_the_palette_first(cx: &mut TestAppContext) {
    let fixture = orders();
    let path = fixture.to_path_buf();
    let (view, cx) = saving_view(cx, &path);
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.notices.open = true;
            cx.notify();
        })
    });
    cx.simulate_keystrokes("ctrl-shift-p");
    view.read_with(cx, |view, _| assert!(view.palette.open));

    cx.simulate_keystrokes("escape");
    view.read_with(cx, |view, _| {
        assert!(
            !view.notices.open,
            "Escape closes the visually higher notification drawer"
        );
        assert!(view.palette.open, "the covered palette stays open");
    });
    cx.simulate_keystrokes("escape");
    view.read_with(cx, |view, _| assert!(!view.palette.open));
    std::fs::remove_file(&path).ok();
}

#[gpui::test]
fn enter_runs_the_value_search_dialog(cx: &mut TestAppContext) {
    let fixture = orders();
    let path = fixture.to_path_buf();
    let (view, cx) = saving_view(cx, &path);
    open_surface(&view, cx, |view, cx| view.open_value_search_bar(cx));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let input = view.value_search.input.clone().expect("value search input");
            input.update(cx, |input, cx| input.set_content("1", cx));
        })
    });
    cx.simulate_keystrokes("enter");
    settle_saving(cx);
    view.read_with(cx, |view, _| {
        assert!(!view.value_search.open, "Enter runs the search and closes the dialog");
    });
    std::fs::remove_file(&path).ok();
}

#[gpui::test]
fn enter_runs_the_filter_rule_dialog(cx: &mut TestAppContext) {
    let fixture = orders();
    let path = fixture.to_path_buf();
    let (view, cx) = saving_view(cx, &path);
    open_surface(&view, cx, |view, cx| view.open_filter_rule_bar(cx));
    cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            let column = view.grid(cx).source.columns()[0].name.clone();
            let (column_input, value_input) = (
                view.filters(cx).rule.column.clone().expect("column input"),
                view.filters(cx).rule.value.clone().expect("value input"),
            );
            column_input.update(cx, |input, cx| input.set_content(&column, cx));
            value_input.update(cx, |input, cx| input.set_content("1", cx));
        })
    });
    cx.simulate_keystrokes("enter");
    settle_saving(cx);
    view.read_with(cx, |view, cx| {
        assert!(
            !view.filters(cx).rule.open,
            "Enter runs the rule and closes the dialog: {}",
            view.status
        );
    });
    std::fs::remove_file(&path).ok();
}
