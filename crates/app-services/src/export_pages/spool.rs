use std::sync::Arc;

use bookie_core::ColumnInfo;
use bookie_core::export::ExportError;
use bookie_results::stream_result_spool::StreamResultSpool;

use super::PageRunner;
use bookie_core::export::RowPage;
use tokio_util::sync::CancellationToken;

async fn cancel_page_load<T>(
    cancel: &CancellationToken,
    load: impl std::future::Future<Output = T>,
) -> Result<T, ExportError> {
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(ExportError::Cancelled),
        result = load => Ok(result),
    }
}

pub fn spool_page_fetcher(
    spool: StreamResultSpool,
    columns: Vec<ColumnInfo>,
    expected_rows: usize,
    runner: PageRunner,
    cancel: CancellationToken,
) -> impl FnMut() -> Result<Option<RowPage>, ExportError> + Send {
    let page_count = spool.page_count();
    let mut index = 0_usize;
    let mut rows_read = 0_usize;
    let page_lease = Arc::new(std::sync::Mutex::new(None));
    move || {
        page_lease
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if cancel.is_cancelled() {
            return Err(ExportError::Cancelled);
        }
        if index == page_count {
            return if page_count > 0 && rows_read == expected_rows {
                Ok(None)
            } else {
                Err(ExportError::Source("the saved query result is incomplete".into()))
            };
        }
        let spool = spool.clone();
        let columns = columns.clone();
        let page_index = index as u64;
        let lease_holder = page_lease.clone();
        let load_cancel = cancel.clone();
        let rows = runner(Box::pin(async move {
            let mut lease = spool
                .page_budget()
                .reserve(bookie_core::MAX_QUERY_RESULT_BYTES)
                .ok_or_else(|| ExportError::Source("the result memory budget is full".into()))?;
            let page = cancel_page_load(
                &load_cancel,
                spool.load_page_retained(page_index, columns, lease.clone()),
            )
            .await?
            .map_err(|_| ExportError::Source("a saved result page could not be read".into()))?;
            if !lease.resize_detached_page(&page) {
                return Err(ExportError::Source("the result memory budget is full".into()));
            }
            *lease_holder.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(lease);
            let page = Arc::try_unwrap(page).unwrap_or_else(|page| (*page).clone());
            Ok(page.rows.into_rows())
        }))?;
        if cancel.is_cancelled() {
            page_lease
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            return Err(ExportError::Cancelled);
        }
        rows_read = rows_read
            .checked_add(rows.len())
            .ok_or_else(|| ExportError::Source("the saved result row count is too large".into()))?;
        index += 1;
        Ok(Some(rows))
    }
}

#[cfg(test)]
#[path = "spool_tests.rs"]
mod tests;
