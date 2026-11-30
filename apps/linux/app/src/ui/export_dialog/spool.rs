use std::sync::Arc;

use bookie_app_services::stream_result_spool::StreamResultSpool;
use bookie_core::ColumnInfo;
use bookie_core::export::ExportError;

use super::{PageFetcher, PageFetcherFactory};
use crate::services::export_pages::PageRunner;
use bookie_app_services::export_pages::spool_page_fetcher;

pub(crate) fn spool_export_factory(
    spool: StreamResultSpool,
    columns: Vec<ColumnInfo>,
    expected_rows: usize,
) -> PageFetcherFactory {
    let runner: PageRunner = Arc::new(|future| {
        let (send, receive) = async_channel::bounded(1);
        relm4::spawn(async move {
            let _ = send.send(future.await).await;
        });
        receive
            .recv_blocking()
            .unwrap_or_else(|_| Err(ExportError::Source("the export was interrupted".into())))
    });
    Arc::new(move |cancel| {
        PageFetcher::new(
            spool_page_fetcher(spool.clone(), columns.clone(), expected_rows, runner.clone(), cancel),
            || Ok(()),
        )
    })
}
