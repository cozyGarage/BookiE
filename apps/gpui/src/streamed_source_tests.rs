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
async fn row_snapshot_keeps_selected_page_alive_and_releases_it_after_drop() {
    let source = source();
    let budget = source.spool.page_budget();
    let expected = vec![crate::model::row_at(0), crate::model::row_at(1)];
    append(&source, 0, expected.clone(), false).await;
    assert_eq!(budget.used_pages(), 1);

    let snapshot = source.snapshot_rows(&[1, 0]).unwrap();
    source.state().cache.release_spooled_pages();
    assert!(source.available_row(0).is_none());
    drop(source);
    assert_eq!(budget.used_pages(), 1, "the snapshot is the last page owner");

    assert_eq!(snapshot.row_count(), 2);
    assert_eq!(snapshot.row(0), Some(expected[1].as_slice()));
    assert_eq!(snapshot.row(1), Some(expected[0].as_slice()));
    drop(snapshot);
    assert_eq!(budget.used_bytes(), 0);
    assert_eq!(budget.used_cells(), 0);
    assert_eq!(budget.used_pages(), 0);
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
    source.show_rows(&[0, 1]);
    assert_eq!(source.next_request(), Some(0));
    assert_eq!(source.next_request(), None);
    source.load_requested_page(0).await;
    assert_eq!(source.row(0), row);
    assert!(!source.visit_row_bounded(1, &mut |_| panic!("empty EOF page contains no row")));
}

#[tokio::test]
async fn export_reads_evicted_pages_in_order_and_stops_at_eof() {
    let source = source();
    let first = crate::model::row_at(0);
    let second = crate::model::row_at(1);
    append(&source, 0, vec![first.clone()], false).await;
    append(&source, 1, vec![second.clone()], false).await;
    source.finish(StreamTerminal::Complete);
    source.state().cache.release_spooled_pages();
    assert!(source.available_row(0).is_none());

    bookie_app_services::export_pages::export_with_async_pages(move |run| {
        let mut pages = source.saved_export_pages(run, CancellationToken::new()).unwrap();
        assert_eq!(pages().unwrap(), Some(vec![first]));
        assert_eq!(pages().unwrap(), Some(vec![second]));
        assert_eq!(pages().unwrap(), None);
        Ok(())
    })
    .await
    .unwrap();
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

#[tokio::test]
async fn cancelled_timed_out_and_failed_streams_keep_rows_but_reject_complete_export() {
    for (terminal, expected_prefix) in [
        (StreamTerminal::Cancelled, "Canceled"),
        (StreamTerminal::TimedOut, "Timed out"),
        (StreamTerminal::Failed("fetch failed".into()), "Incomplete"),
    ] {
        let source = source();
        let row = crate::model::row_at(0);
        append(&source, 0, vec![row.clone()], false).await;

        source.finish(terminal);

        assert_eq!(source.row(0), row);
        assert!(source.is_partial());
        assert!(source.complete_spool().is_none());
        assert!(source.origin().starts_with(expected_prefix), "{}", source.origin());
        assert!(source.origin().contains("received"), "{}", source.origin());
    }
}

#[tokio::test]
async fn find_filter_and_filtered_navigation_use_saved_noncontiguous_pages() {
    let source = source();
    let mut row = crate::model::row_at(0);
    row[1] = Cell::Text("unique-needle".into());
    append(&source, 0, vec![row.clone()], false).await;
    append(&source, 1, vec![crate::model::row_at(1)], false).await;
    append(&source, 2, vec![row.clone()], false).await;
    let cancel = CancellationToken::new();
    assert!(source.find("unique-needle", 10, &cancel).is_err());
    source.finish(StreamTerminal::Complete);
    source.state().cache.release_spooled_pages();

    let found = source.find("unique-needle", 10, &cancel).unwrap();
    assert_eq!(found.matches, [0, 2]);
    let predicate = Predicate {
        column: 1,
        op: crate::model::Op::Contains,
        text: "unique-needle".into(),
        rules: None,
    };
    assert_eq!(source.filter(&predicate, &cancel).unwrap(), [0, 2]);

    source.show_rows(&[2, 0]);
    assert_eq!(source.next_request(), Some(2));
    assert_eq!(source.next_request(), Some(0));
    assert_eq!(source.next_request(), None);
}

#[tokio::test]
async fn quota_exhaustion_keeps_received_values_without_enabling_full_export() {
    let spool = StreamResultSpoolManager::with_limit(1).create().unwrap();
    let source = StreamedSource::new(
        "SELECT * FROM example".into(),
        crate::core_bridge::column_infos(),
        spool,
    );
    let row = crate::model::row_at(0);
    append(&source, 0, vec![row.clone()], false).await;

    source.finish(StreamTerminal::Complete);
    assert_eq!(source.row(0), row);
    assert!(source.origin().contains("Incomplete"));
    assert!(source.complete_spool().is_none());
}

#[tokio::test]
async fn a_page_with_changed_schema_never_replaces_received_rows() {
    let source = source();
    let row = crate::model::row_at(0);
    append(&source, 0, vec![row.clone()], false).await;
    let mut columns = source.schema.clone();
    columns[0].name.push_str("_changed");
    let result = Arc::new(QueryResult {
        columns,
        rows: vec![crate::model::row_at(1)].into(),
        truncated: false,
    });
    let lease = source.spool.page_budget().retain(&result).unwrap();
    let page = RetainedCursorPage {
        result,
        lease,
        messages: Default::default(),
        has_next_page: false,
    };
    let page = spool_retained_page(&source.spool, 1, page).await;

    assert_eq!(source.append(1, page), Err(PageAppendError::SchemaChanged));
    assert_eq!(source.total(), 1);
    assert_eq!(source.row(0), row);
    assert!(source.complete_spool().is_none());
}

#[tokio::test]
async fn retry_reloads_a_failed_visible_page_from_the_original_spool() {
    let source = source();
    let row = crate::model::row_at(0);
    append(&source, 0, vec![row.clone()], false).await;
    source.finish(StreamTerminal::Complete);
    source.state().cache.release_spooled_pages();

    source.show_rows(&[0]);
    assert_eq!(source.next_request(), Some(0));
    source.fail_page_load(0);
    assert!(source.visible_pages_unavailable());
    assert_eq!(source.unavailable_row_label(0), "Page unavailable");
    assert_eq!(source.next_request(), None);

    source.retry_visible_pages();
    assert_eq!(source.next_request(), Some(0));
    source.load_requested_page(0).await;
    assert!(!source.visible_pages_unavailable());
    assert_eq!(source.row(0), row);
}

#[tokio::test]
async fn a_deferred_page_does_not_mislabel_another_loading_page() {
    let source = source();
    append(&source, 0, vec![crate::model::row_at(0)], false).await;
    append(&source, 1, vec![crate::model::row_at(1)], false).await;
    source.state().cache.release_spooled_pages();

    source.show_rows(&[0, 1]);
    assert_eq!(source.next_request(), Some(0));
    assert_eq!(source.next_request(), Some(1));
    source.state().window.defer(0);

    assert_eq!(source.unavailable_row_label(0), "Waiting for result memory");
    assert_eq!(source.unavailable_row_label(1), "Loading page…");
}

#[tokio::test]
async fn an_evicted_zero_column_row_is_distinct_from_a_loaded_empty_row() {
    let spool = StreamResultSpoolManager::default().create().unwrap();
    let source = StreamedSource::new("SELECT FROM example".into(), vec![], spool);
    append(&source, 0, vec![vec![]], false).await;
    assert_eq!(source.available_row(0).as_deref(), Some(&[][..]));
    source.state().cache.release_spooled_pages();
    assert!(source.available_row(0).is_none());
}
