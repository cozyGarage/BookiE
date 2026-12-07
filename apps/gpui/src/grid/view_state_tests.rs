use std::cell::Cell;
use std::sync::Arc;

use bookie_gpui::shell::{Tab, table_info};
use bookie_gpui::source::Synthetic;
use bookie_gpui::streamed_source::StreamedSource;
use bookie_results::grid_cursor::Cursor;
use bookie_results::stream_result_spool::StreamResultSpoolManager;
use gpui::{App, Entity, TestAppContext};
use gpui_kit::test::TestWindowExt;

use crate::grid::grid_pane::GridPane;
use crate::ui_tests::open;
use crate::ui_tests::streamed_grid_tests::append;
use crate::{GridView, Mode, Pager, Selection};

type ViewSnapshot = (Pager, Option<Selection>, Option<Cursor>, Option<usize>);

fn snapshot(pane: &Entity<GridPane>, cx: &App) -> ViewSnapshot {
    let view = &pane.read(cx).view;
    let kept = match &view.mode {
        Mode::All => None,
        Mode::Filtered { kept } => Some(kept.len()),
    };
    (view.pager, view.selection, view.cell_cursor, kept)
}

fn show_query(view: &mut GridView, cx: &mut gpui::Context<GridView>) {
    view.tabs.open_query();
    view.sync_grid_owner(cx);
    assert!(view.grid_is_query);
}

fn show_table(view: &mut GridView, cx: &mut gpui::Context<GridView>) {
    view.tabs.active = view
        .tabs
        .items
        .iter()
        .position(|tab| matches!(tab, Tab::Table(name) if name == view.grid_table()))
        .expect("the table tab");
    view.sync_grid_owner(cx);
    assert!(!view.grid_is_query);
}

fn move_into_page_two(view: &mut GridView, cx: &mut gpui::Context<GridView>) {
    view.continuous = false;
    assert!(view.next_page(cx));
    let row = view.base(cx) + 2;
    view.click_row(row, false, cx);
    view.place_cursor(Some(Cursor { row: 2, column: 1 }), cx);
}

#[gpui::test]
fn the_table_page_selection_cursor_and_filter_survive_a_visit_to_the_query_grid(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let before = view.update(cx, |view, cx| {
        let filter = view.filters(cx).filter.clone();
        filter.update(cx, |input, cx| input.set_content("label contains 7", cx));
        view.set_mode(
            Mode::Filtered {
                kept: Arc::new((0..150_000).step_by(2).collect()),
            },
            cx,
        );
        move_into_page_two(view, cx);
        snapshot(view.shown_table_pane(), cx)
    });
    view.update(cx, |view, cx| {
        show_query(view, cx);
        assert!(
            matches!(view.grid(cx).mode, Mode::All),
            "the query grid has no table filter"
        );
        show_table(view, cx);
        assert_eq!(snapshot(view.shown_table_pane(), cx), before);
        assert_eq!(view.filters(cx).filter.read(cx).content(), "label contains 7");
    });
}

#[gpui::test]
fn the_query_page_and_selection_survive_a_visit_to_the_table(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        show_query(view, cx);
        move_into_page_two(view, cx);
        let before = snapshot(&view.query_pane, cx);
        let source = view.grid(cx).source.clone();
        show_table(view, cx);
        show_query(view, cx);
        assert!(Arc::ptr_eq(&view.grid(cx).source, &source));
        assert_eq!(snapshot(&view.query_pane, cx), before);
    });
}

#[gpui::test]
fn a_query_page_streamed_while_the_table_is_shown_lands_in_the_query_pane(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let spool = StreamResultSpoolManager::default().create().unwrap();
    let source = Arc::new(StreamedSource::new(
        "SELECT * FROM orders".into(),
        bookie_gpui::core_bridge::column_infos(),
        spool.clone(),
    ));
    append(&source, &spool, 0, "first streamed row");
    let run = Cell::new(None);
    view.update(cx, |view, cx| {
        move_into_page_two(view, cx);
        let table = snapshot(view.shown_table_pane(), cx);
        let table_source = view.shown_table_pane().read(cx).view.source.clone();
        show_query(view, cx);
        let selected = view
            .run_tabs
            .slots
            .get(view.run_tabs.active)
            .map(|slot| slot.run.number);
        assert!(view.show_stream_page(&run, &source, selected, &Default::default(), cx));
        assert_eq!(view.grid(cx).pager.total(), 1);
        show_table(view, cx);

        append(&source, &spool, 1, "second streamed row");
        assert!(view.show_stream_page(&run, &source, selected, &Default::default(), cx));
        let query = &view.query_pane.read(cx).view;
        let shown: crate::Source = source.clone();
        assert!(Arc::ptr_eq(&query.source, &shown));
        assert_eq!(query.pager.total(), 2, "the page counts toward the query pager");
        assert!(!view.grid_is_query);
        assert!(Arc::ptr_eq(&view.grid(cx).source, &table_source));
        assert_eq!(snapshot(view.shown_table_pane(), cx), table);
    });
}

#[gpui::test]
fn a_streamed_page_keeps_the_query_grid_selection_and_scroll(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let spool = StreamResultSpoolManager::default().create().unwrap();
    let source = Arc::new(StreamedSource::new(
        "SELECT * FROM orders".into(),
        bookie_gpui::core_bridge::column_infos(),
        spool.clone(),
    ));
    for index in 0..128 {
        append(&source, &spool, index, "streamed row");
    }
    let run = Cell::new(None);
    let selected = view.read_with(cx, |view, _cx| {
        view.run_tabs
            .slots
            .get(view.run_tabs.active)
            .map(|slot| slot.run.number)
    });
    view.update(cx, |view, cx| {
        show_query(view, cx);
        assert!(view.show_stream_page(&run, &source, selected, &Default::default(), cx));
        view.click_row(100, false, cx);
        view.place_cursor(Some(Cursor { row: 100, column: 1 }), cx);
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    let before = view.read_with(cx, |view, cx| {
        let query = view.query_pane.read(cx);
        let table = query.table.read(cx);
        (query.view.selection, query.view.cell_cursor, table.selected_cell())
    });
    assert_eq!(before.2, Some((100, 1)));
    let selected_row_offset = cx.update(|window, cx| {
        view.update(cx, |_, _| {
            let viewport = window.find("grid-table-viewport").bounds();
            let selected = window.find(crate::ui_tests::table_cell_id(100, 1)).bounds();
            assert!(selected.origin.y >= viewport.origin.y);
            assert!(selected.origin.y + selected.size.height <= viewport.origin.y + viewport.size.height);
            selected.origin.y - viewport.origin.y
        })
    });

    append(&source, &spool, 128, "later streamed row");
    view.update(cx, |view, cx| {
        assert!(view.show_stream_page(&run, &source, selected, &Default::default(), cx));
        cx.notify();
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));

    view.read_with(cx, |view, cx| {
        let query = view.query_pane.read(cx);
        let table = query.table.read(cx);
        assert_eq!(query.view.pager.total(), 65);
        assert_eq!(query.view.selection, before.0);
        assert_eq!(query.view.cell_cursor, before.1);
        assert_eq!(table.selected_cell(), before.2);
    });
    let selected_row_after = cx.update(|window, cx| {
        view.update(cx, |_, _| {
            let viewport = window.find("grid-table-viewport").bounds();
            let selected = window.find(crate::ui_tests::table_cell_id(100, 1)).bounds();
            assert!(selected.origin.y >= viewport.origin.y);
            assert!(selected.origin.y + selected.size.height <= viewport.origin.y + viewport.size.height);
            selected.origin.y - viewport.origin.y
        })
    });
    assert_eq!(
        selected_row_after, selected_row_offset,
        "page arrival preserves the visible row position"
    );
}

#[gpui::test]
fn loading_a_different_table_fills_its_own_view_and_leaves_the_others(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    view.update(cx, |view, cx| {
        move_into_page_two(view, cx);
        view.update_grid(cx, |grid| {
            grid.set_local_order(Some(Arc::new((0..10).collect())), None);
            grid.mode = Mode::Filtered {
                kept: Arc::new(vec![1, 2, 3]),
            };
        });
        show_query(view, cx);
        move_into_page_two(view, cx);
        let query = snapshot(&view.query_pane, cx);

        let kept = snapshot(view.shown_table_pane(), cx);
        assert!(view.cache_loaded_table(table_info("other"), Arc::new(Synthetic::new(50_000)), cx));
        assert!(view.grid_is_query);
        assert_eq!(snapshot(&view.query_pane, cx), query);
        assert_eq!(
            snapshot(view.shown_table_pane(), cx),
            kept,
            "the shown table keeps its view"
        );
        let table = &view.table_pane_for(&table_info("other")).unwrap().read(cx).view;
        assert!(matches!(table.mode, Mode::All));
        assert_eq!(table.pager.range().0, 1);
        assert_eq!(table.pager.total(), 50_000);
        assert!(table.selection.is_none() && table.cell_cursor.is_none());
        assert!(table.compare.is_none() && table.local_order.is_none() && table.local_sort.is_none());

        view.tabs.open_table(&table_info("other"));
        view.sync_grid_owner(cx);
        assert_eq!(*view.grid_table(), table_info("other"));
        move_into_page_two(view, cx);
        assert!(view.show_loaded_table(table_info("third"), Arc::new(Synthetic::new(40_000)), cx));
        let table = &view.shown_table_pane().read(cx).view;
        assert_eq!(table.pager.range().0, 1);
        assert!(table.selection.is_none() && table.cell_cursor.is_none());
    });
}

#[gpui::test]
fn focus_in_the_hidden_grid_find_field_moves_to_the_shown_grid(cx: &mut TestAppContext) {
    let (view, cx) = open(cx);
    let table_find = view.update(cx, |view, cx| view.shown_table_pane().read(cx).filters.find.clone());
    cx.update(|window, cx| {
        let handle = table_find.read(cx).focus_handle_for_tests();
        window.focus(&handle, cx);
    });
    view.update(cx, show_query);
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert!(!table_find.read(cx).focus_handle_for_tests().is_focused(window));
        let query_find = view.read(cx).query_pane.read(cx).filters.find.clone();
        assert!(query_find.read(cx).focus_handle_for_tests().is_focused(window));
    });
}
