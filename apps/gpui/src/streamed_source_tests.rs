use super::*;
use bookie_app_services::interactive_session::{RetainedCursorPage, spool_retained_page};
use bookie_results::stream_result_spool::StreamResultSpoolManager;

async fn append(source: &StreamedSource, index: u64, rows: Vec<Vec<Cell>>, truncated: bool) {
    let result = Arc::new(QueryResult {
        columns: source.schema.clone(),
        rows: rows.into(),
        truncated,
    });
    let lease = source.spool.page_budget().retain(&result).unwrap();
    let page = RetainedCursorPage {
        result,
        lease,
        messages: Default::default(),
        has_next_page: false,
    };
    source
        .append(index, spool_retained_page(&source.spool, index, page).await)
        .unwrap();
}

fn source() -> StreamedSource {
    let spool = StreamResultSpoolManager::default().create().unwrap();
    StreamedSource::new(
        "SELECT * FROM example".into(),
        crate::core_bridge::column_infos(),
        spool,
    )
}

#[tokio::test]
async fn first_page_is_readable_while_result_is_receiving_and_evicted_rows_reload() {
    let source = source();
    let row = crate::model::row_at(0);
    append(&source, 0, vec![row.clone()], false).await;
    assert!(source.is_partial());
    assert_eq!(source.total(), 1);
    assert_eq!(source.row(0), row);
    assert!(source.complete_spool().is_none());

    append(&source, 1, vec![], false).await;
    source.finish(StreamTerminal::Complete);
    assert!(!source.is_partial());
    assert_eq!(source.complete_spool().map(|(_, _, rows)| rows), Some(1));

    source.state().cache.release_spooled_pages();
    assert!(!source.visit_row_bounded(0, &mut |_| panic!("row is unloaded")));
    source.show_rows(0, 10);
    assert_eq!(source.next_request(), Some(0));
    assert_eq!(source.next_request(), None);
    source.load_requested_page(0).await;
    assert_eq!(source.row(0), row);
    assert!(!source.visit_row_bounded(1, &mut |_| panic!("empty EOF page contains no row")));
}

#[tokio::test]
async fn a_truncated_page_never_offers_a_complete_export() {
    let source = source();
    append(&source, 0, vec![crate::model::row_at(1)], true).await;
    source.finish(StreamTerminal::Complete);
    assert!(source.is_partial());
    assert_eq!(source.total(), 1);
    assert!(source.complete_spool().is_none());
}
