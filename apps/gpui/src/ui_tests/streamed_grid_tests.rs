use std::sync::Arc;
use std::time::Instant;

use bookie_app_services::interactive_session::{RetainedCursorPage, spool_retained_page};
use bookie_core::QueryResult;
use bookie_gpui::source::ResultSource;
use bookie_gpui::streamed_source::StreamedSource;
use bookie_results::stream_page_cache::StreamTerminal;
use bookie_results::stream_result_spool::{StreamResultSpool, StreamResultSpoolManager};
use gpui::TestAppContext;

use crate::{Cell, GridView, text_input};

pub(crate) fn append(source: &StreamedSource, spool: &StreamResultSpool, index: u64, text: &str) {
    let columns = bookie_gpui::core_bridge::column_infos();
    let mut row = bookie_gpui::model::row_at(index);
    row[1] = Cell::Text(text.into());
    let result = Arc::new(QueryResult {
        columns,
        rows: vec![row].into(),
        truncated: false,
    });
    let lease = spool.page_budget().retain(&result).unwrap();
    let page = RetainedCursorPage {
        result,
        lease,
        messages: Default::default(),
        has_next_page: index == 0,
    };
    bookie_app_services::service_runtime::block_on(async {
        source
            .append(index, spool_retained_page(spool, index, page).await)
            .unwrap();
        Ok::<_, String>(())
    })
    .unwrap();
}

#[gpui::test]
fn streamed_grid_shows_the_first_page_before_completion_and_can_navigate(cx: &mut TestAppContext) {
    let manager = StreamResultSpoolManager::default();
    let spool = manager.create().unwrap();
    let source = Arc::new(StreamedSource::new(
        "SELECT * FROM orders".into(),
        bookie_gpui::core_bridge::column_infos(),
        spool.clone(),
    ));
    append(&source, &spool, 0, "first streamed row");
    cx.update(text_input::bind_keys);
    let shown = source.clone();
    let (view, cx) = cx.add_window_view(|window, cx| GridView::with_source(shown, Instant::now(), window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            assert!(source.is_receiving());
            assert_eq!(view.visible_count(cx), 1);
            view.sync_table(window, cx);
            view.table(cx).update(cx, |table, _| {
                assert_eq!(table.delegate_mut().label_of(0, 1).0, "first streamed row");
            });

            append(&source, &spool, 1, "second streamed row");
            source.finish(StreamTerminal::Complete);
            assert!(!source.is_partial());
            view.continuous = false;
            let value = view.grid(cx).pager.with_received_total(source.total()).resized(1);
            view.update_grid(cx, |grid| grid.pager = value);
            assert!(view.next_page(cx));
            view.sync_table(window, cx);
            view.table(cx).update(cx, |table, _| {
                assert_eq!(table.delegate_mut().label_of(0, 1).0, "second streamed row");
            });

            view.continuous = true;
            view.sync_table(window, cx);
            view.table(cx).update(cx, |table, _| {
                assert_eq!(table.delegate_mut().label_of(0, 1).0, "first streamed row");
                assert_eq!(table.delegate_mut().label_of(1, 1).0, "second streamed row");
            });
        })
    });
}
