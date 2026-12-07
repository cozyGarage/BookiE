use gpui::TestAppContext;
use gpui_kit::component::input::Position;

use crate::live_ui_tests::open_live;

#[gpui::test]
fn reopening_a_recovered_workspace_query_shows_its_original_database(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.closed_drafts
                .as_ref()
                .unwrap()
                .import(vec![bookie_app_services::closed_drafts::ClosedDraft {
                    sql: "SELECT 1".into(),
                    connection: None,
                    database: Some("archive".into()),
                    from_workspace: true,
                    bookmarks: Vec::new(),
                }])
                .unwrap();
            view.reopen_closed_tab(window, cx);
            assert_eq!(view.sql_input(cx).read(cx).value().to_string(), "SELECT 1");
            assert!(view.status.contains("archive"));
            assert!(view.status.contains("before running"));
            assert!(
                view.notices
                    .items
                    .iter()
                    .any(|notice| notice.text.contains("archive") && !notice.read)
            );
            let query_tab = view.tabs.active;
            view.close_tab(query_tab, cx);
            view.status.clear();
            view.reopen_closed_tab(window, cx);
            assert!(view.status.contains("archive"));
            assert_eq!(
                view.notices
                    .items
                    .iter()
                    .filter(|notice| notice.text.contains("archive"))
                    .count(),
                1
            );
            assert_eq!(view.closed_drafts.as_ref().unwrap().len(), 0);
            assert_eq!(
                view.recovered_query_context.as_ref().unwrap().1.as_deref(),
                Some("archive")
            );
            let query_tab = view.tabs.active;
            view.close_tab(query_tab, cx);
            view.search.closed = Default::default();
            view.reopen_closed_tab(window, cx);
            assert_eq!(view.sql_input(cx).read(cx).value().to_string(), "SELECT 1");
            assert!(view.status.contains("archive"));
            view.set_sql_text("SELECT 2", window, cx);
            assert!(view.recovered_query_context.is_none());
        })
    });
}

#[gpui::test]
fn reopening_an_unreadable_draft_reports_the_error_and_preserves_the_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("closed-drafts.json");
    std::fs::write(&path, b"not valid json").unwrap();
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.closed_drafts = Some(bookie_app_services::closed_drafts::ClosedDraftStore::at(path.clone()));
            assert!(view.closed_tab_actions()[0].enabled);
            view.reopen_closed_tab(window, cx);
            assert!(view.status.contains("Could not reopen the query draft"));
        })
    });
    assert_eq!(std::fs::read(path).unwrap(), b"not valid json");
}

#[gpui::test]
fn reopening_a_draft_from_a_different_connection_warns_before_execution(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.closed_drafts
                .as_ref()
                .unwrap()
                .remember(bookie_app_services::closed_drafts::ClosedDraft {
                    sql: "SELECT 'saved'".into(),
                    connection: Some(uuid::Uuid::new_v4()),
                    database: None,
                    from_workspace: false,
                    bookmarks: Vec::new(),
                })
                .unwrap();
            view.reopen_closed_tab(window, cx);
            assert_eq!(view.sql_input(cx).read(cx).value().to_string(), "SELECT 'saved'");
            assert!(view.status.contains("different connection"));
        })
    });
}

#[gpui::test]
fn a_query_stays_open_when_its_draft_cannot_be_saved(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temporary directory");
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.closed_drafts = Some(bookie_app_services::closed_drafts::ClosedDraftStore::at(
                dir.path().to_path_buf(),
            ));
            view.tabs.open_query();
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT 1", window, cx));
            let index = view.tabs.active;
            view.close_tab(index, cx);
            assert_eq!(view.tabs.current(), &bookie_gpui::shell::Tab::Query);
            assert_eq!(view.sql_input(cx).read(cx).value().to_string(), "SELECT 1");
            assert!(view.status.contains("Could not save"));
        })
    });
}

#[gpui::test]
fn a_window_stays_open_when_its_query_draft_cannot_be_saved(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().expect("temporary directory");
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.closed_drafts = Some(bookie_app_services::closed_drafts::ClosedDraftStore::at(
                dir.path().to_path_buf(),
            ));
            view.tabs.open_query();
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT 1", window, cx));
        })
    });
    assert!(!cx.simulate_close());
    assert_eq!(
        view.read_with(cx, |view, cx| view.sql_input(cx).read(cx).value().to_string()),
        "SELECT 1"
    );
}

#[gpui::test]
fn reopening_a_saved_draft_does_not_replace_an_open_query(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let drafts = view.closed_drafts.as_ref().expect("a draft store");
            drafts
                .remember(bookie_app_services::closed_drafts::ClosedDraft {
                    sql: "SELECT 'saved'".into(),
                    connection: None,
                    database: None,
                    from_workspace: false,
                    bookmarks: Vec::new(),
                })
                .expect("save draft");
            view.tabs.open_query();
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT 'current'", window, cx));
            view.reopen_closed_tab(window, cx);
            assert_eq!(view.sql_input(cx).read(cx).value().to_string(), "SELECT 'current'");
            assert_eq!(view.closed_drafts.as_ref().map(|drafts| drafts.len()), Some(1));
        })
    });
}

#[gpui::test]
fn a_closed_query_comes_back_from_the_draft_store_when_no_closed_tab_is_left(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT 'kept' AS draft", window, cx));
            let index = view.tabs.active;
            view.close_tab(index, cx);
            assert_eq!(view.closed_drafts.as_ref().map(|drafts| drafts.len()), Some(1));
            view.search.closed = Default::default();
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("", window, cx));
            assert!(
                view.closed_tab_actions()[0].enabled,
                "saved drafts must be reachable from the palette"
            );
            view.reopen_closed_tab(window, cx);
            assert_eq!(view.tabs.current(), &bookie_gpui::shell::Tab::Query);
            assert_eq!(
                view.sql_input(cx).read(cx).value().to_string(),
                "SELECT 'kept' AS draft"
            );
            assert_eq!(view.closed_drafts.as_ref().map(|drafts| drafts.len()), Some(0));
            assert!(!view.closed_tab_actions()[0].enabled);
        })
    });
}

#[gpui::test]
fn go_to_last_edit_returns_the_caret_to_where_the_query_was_last_changed(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.tabs.open_query();
            view.sync_grid_owner(cx);
            view.sql_input(cx).update(cx, |input, cx| {
                input.set_value("SELECT 1;\nSELECT 2;\nSELECT 3;", window, cx);
                input.set_cursor_position(Position::new(1, 6), window, cx);
            });
        })
    });
    cx.simulate_input("x");
    cx.run_until_parked();
    let edited = view.read_with(cx, |view, cx| view.sql_input(cx).read(cx).cursor_position());
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx).update(cx, |input, cx| {
                input.set_cursor_position(Position::new(0, 0), window, cx)
            });
            view.run_palette_id("go-to-last-edit", window, cx);
        })
    });
    cx.run_until_parked();
    let now = view.read_with(cx, |view, cx| view.sql_input(cx).read(cx).cursor_position());
    assert_eq!(now, edited);
    assert_eq!(edited, Position::new(1, 7), "the caret sits after the typed character");
}

#[gpui::test]
fn closing_the_window_keeps_the_query_text_for_reopen_but_not_an_empty_editor(cx: &mut TestAppContext) {
    let (view, cx, _orders) = open_live(cx);
    let store = view.read_with(cx, |view, _| view.closed_drafts.clone().expect("a draft store"));
    assert!(cx.simulate_close());
    assert_eq!(store.len(), 0, "an empty editor leaves no draft");
    let (view, cx, _orders) = open_live(cx);
    let store = view.read_with(cx, |view, _| view.closed_drafts.clone().expect("a draft store"));
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.sql_input(cx)
                .update(cx, |input, cx| input.set_value("SELECT 'before quit'", window, cx));
        })
    });
    assert!(cx.simulate_close());
    assert_eq!(store.len(), 1);
    assert_eq!(
        store.take_latest().unwrap().map(|draft| draft.sql).as_deref(),
        Some("SELECT 'before quit'")
    );
}
