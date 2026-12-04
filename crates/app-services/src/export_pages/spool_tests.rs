use super::*;
use bookie_core::{ColumnInfo, QueryResult, Value};
use bookie_results::stream_result_spool::StreamResultSpoolManager;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn cancellation_interrupts_a_pending_spool_page_load() {
    let cancel = CancellationToken::new();
    let worker_cancel = cancel.clone();
    let (started, ready) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        cancel_page_load(&worker_cancel, async {
            let _ = started.send(());
            std::future::pending::<()>().await
        })
        .await
    });
    ready.await.unwrap();
    cancel.cancel();
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), task)
        .await
        .expect("cancelled load must finish")
        .unwrap();
    assert!(matches!(result, Err(ExportError::Cancelled)));
}

fn column() -> ColumnInfo {
    ColumnInfo {
        name: "value".into(),
        data_type: "BIGINT".into(),
        nullable: false,
        primary_key: false,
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

struct PageFetcher(Box<dyn FnMut() -> Result<Option<bookie_core::export::RowPage>, ExportError> + Send>);
impl PageFetcher {
    fn next_page(&mut self) -> Result<Option<bookie_core::export::RowPage>, ExportError> {
        (self.0)()
    }
    fn finish(self) -> Result<(), ExportError> {
        Ok(())
    }
}
fn spool_export_factory_with_runner(
    spool: StreamResultSpool,
    columns: Vec<ColumnInfo>,
    expected_rows: usize,
    runner: crate::export_pages::PageRunner,
) -> impl Fn(CancellationToken) -> PageFetcher {
    move |cancel| {
        PageFetcher(Box::new(spool_page_fetcher(
            spool.clone(),
            columns.clone(),
            expected_rows,
            runner.clone(),
            cancel,
        )))
    }
}
fn fixture() -> (StreamResultSpool, Vec<ColumnInfo>, crate::export_pages::PageRunner) {
    let runtime = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    let spool = StreamResultSpoolManager::default().create().unwrap();
    let columns = vec![column()];
    for (index, value) in [11, 22].into_iter().enumerate() {
        let result = Arc::new(QueryResult {
            columns: columns.clone(),
            rows: vec![vec![Value::Int(value)]].into(),
            truncated: false,
        });
        runtime.block_on(spool.append_page(index as u64, result)).unwrap();
    }
    let run = Arc::new(move |future: crate::export_pages::PageFuture| runtime.block_on(future));
    (spool, columns, run)
}

#[test]
fn spool_export_reads_original_pages_in_order_without_a_database_connection() {
    let (spool, columns, run) = fixture();
    let factory = spool_export_factory_with_runner(spool, columns, 2, run);
    let mut pages = factory(CancellationToken::new());
    assert_eq!(pages.next_page().unwrap(), Some(vec![vec![Value::Int(11)]]));
    assert_eq!(pages.next_page().unwrap(), Some(vec![vec![Value::Int(22)]]));
    assert!(pages.next_page().unwrap().is_none());
    pages.finish().unwrap();
}

#[test]
fn spool_export_counts_decoded_pages_and_releases_capacity_between_reads() {
    let (spool, columns, run) = fixture();
    let budget = spool.page_budget();
    let blocker = budget.reserve(budget.limit_bytes()).unwrap();
    let factory = spool_export_factory_with_runner(spool, columns, 2, run);
    let mut pages = factory(CancellationToken::new());

    assert!(matches!(pages.next_page(), Err(ExportError::Source(_))));
    drop(blocker);
    assert_eq!(pages.next_page().unwrap(), Some(vec![vec![Value::Int(11)]]));
    assert_eq!(budget.used_pages(), 1);
    assert_eq!(pages.next_page().unwrap(), Some(vec![vec![Value::Int(22)]]));
    assert_eq!(budget.used_pages(), 1);
    assert!(pages.next_page().unwrap().is_none());
    assert_eq!(budget.used_bytes(), 0);
    assert_eq!(budget.used_cells(), 0);
    assert_eq!(budget.used_pages(), 0);
}

#[test]
fn cancelling_after_a_page_releases_its_budget_when_export_finishes() {
    let (spool, columns, run) = fixture();
    let budget = spool.page_budget();
    let factory = spool_export_factory_with_runner(spool, columns, 2, run);
    let cancel = CancellationToken::new();
    let mut pages = factory(cancel.clone());

    assert_eq!(pages.next_page().unwrap(), Some(vec![vec![Value::Int(11)]]));
    assert_eq!(budget.used_pages(), 1);
    cancel.cancel();
    assert!(matches!(pages.next_page(), Err(ExportError::Cancelled)));
    pages.finish().unwrap();
    assert_eq!(budget.used_bytes(), 0);
    assert_eq!(budget.used_pages(), 0);
}

#[test]
fn finishing_a_cancelled_export_releases_the_last_page_without_another_fetch() {
    let (spool, columns, run) = fixture();
    let budget = spool.page_budget();
    let factory = spool_export_factory_with_runner(spool, columns, 2, run);
    let cancel = CancellationToken::new();
    let mut pages = factory(cancel.clone());

    assert!(pages.next_page().unwrap().is_some());
    assert_eq!(budget.used_pages(), 1);
    cancel.cancel();
    pages.finish().unwrap();
    assert_eq!(budget.used_bytes(), 0);
    assert_eq!(budget.used_pages(), 0);
}

#[test]
fn complete_spool_is_written_in_order_to_a_csv_file() {
    let (spool, columns, run) = fixture();
    let factory = spool_export_factory_with_runner(spool, columns.clone(), 2, run);
    let mut pages = factory(CancellationToken::new());
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("result.csv");
    let options = bookie_core::export::CsvOptions::default();
    let export = bookie_core::export::ResultExport {
        format: bookie_core::export::ResultFormat::Csv,
        csv: &options,
        sql: None,
    };
    bookie_core::export::write_paged_file(&path, &columns, 2, &export, || pages.next_page(), || false, |_| {}).unwrap();
    pages.finish().unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "value\n11\n22\n");
}

#[test]
fn spool_export_refuses_a_row_count_mismatch() {
    let (spool, columns, run) = fixture();
    let factory = spool_export_factory_with_runner(spool, columns, 3, run);
    let mut pages = factory(CancellationToken::new());
    assert!(pages.next_page().unwrap().is_some());
    assert!(pages.next_page().unwrap().is_some());
    assert!(matches!(pages.next_page(), Err(ExportError::Source(_))));
}

#[test]
fn incomplete_spool_does_not_replace_an_existing_export() {
    let (spool, columns, run) = fixture();
    let factory = spool_export_factory_with_runner(spool, columns.clone(), 3, run);
    let mut pages = factory(CancellationToken::new());
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("result.csv");
    std::fs::write(&path, "existing").unwrap();
    let options = bookie_core::export::CsvOptions::default();
    let export = bookie_core::export::ResultExport {
        format: bookie_core::export::ResultFormat::Csv,
        csv: &options,
        sql: None,
    };
    let result =
        bookie_core::export::write_paged_file(&path, &columns, 3, &export, || pages.next_page(), || false, |_| {});
    assert!(matches!(result, Err(ExportError::Source(_))));
    assert_eq!(std::fs::read_to_string(path).unwrap(), "existing");
}

#[test]
fn spool_export_honors_cancellation_before_reading() {
    let (spool, columns, run) = fixture();
    let factory = spool_export_factory_with_runner(spool, columns, 2, run);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let mut pages = factory(cancel);
    assert!(matches!(pages.next_page(), Err(ExportError::Cancelled)));
}

#[test]
fn cancelled_spool_export_releases_its_reservation_when_closed() {
    let runtime = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap(),
    );
    let manager = StreamResultSpoolManager::default();
    let spool = manager.create().unwrap();
    runtime
        .block_on(spool.append_page(
            0,
            Arc::new(QueryResult {
                columns: vec![column()],
                rows: vec![vec![Value::Int(11)]].into(),
                truncated: false,
            }),
        ))
        .unwrap();
    let run_runtime = runtime.clone();
    let cancel = CancellationToken::new();
    let run_cancel = cancel.clone();
    let run = Arc::new(move |future| {
        let result = run_runtime.block_on(future);
        run_cancel.cancel();
        result
    });
    let factory = spool_export_factory_with_runner(spool.clone(), vec![column()], 1, run);
    drop(spool);
    let mut pages = factory(cancel);
    drop(factory);
    assert!(matches!(pages.next_page(), Err(ExportError::Cancelled)));
    assert!(manager.reserved_bytes() > 0);
    pages.finish().unwrap();
    assert_eq!(manager.reserved_bytes(), 0);
}
