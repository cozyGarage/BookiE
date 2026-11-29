use std::sync::Arc;

use bookie_core::{DriverError, MAX_QUERY_RESULT_BYTES, OperationControl, QueryResult, ServerMessages};
use bookie_policy::AuditReceipt;
use bookie_results::stream_page_budget::{StreamPageBudget, StreamPageLease};
use bookie_results::stream_result_spool::{StreamResultSpool, StreamResultSpoolError};

use super::StatementCursor;

pub struct RetainedCursorPage {
    pub result: Arc<QueryResult>,
    pub messages: ServerMessages,
    pub has_next_page: bool,
    pub lease: StreamPageLease,
}

pub struct SpooledCursorPage {
    pub page: RetainedCursorPage,
    pub spool_result: Result<(), StreamResultSpoolError>,
}

pub async fn spool_retained_page(spool: &StreamResultSpool, index: u64, page: RetainedCursorPage) -> SpooledCursorPage {
    let spool_result = spool
        .append_page_retained(index, page.result.clone(), page.lease.clone())
        .await;
    SpooledCursorPage { page, spool_result }
}

#[derive(Debug, thiserror::Error)]
pub enum CursorPageError {
    #[error("the result memory budget is full")]
    BudgetFull,
    #[error("the result page exceeds the available memory budget")]
    PageTooLarge,
    #[error(transparent)]
    Driver(#[from] DriverError),
}

impl StatementCursor {
    pub async fn fetch_spooled_page(
        &self,
        spool: &StreamResultSpool,
        index: u64,
        control: &OperationControl,
    ) -> (Result<SpooledCursorPage, CursorPageError>, Vec<AuditReceipt>) {
        let (page, receipts) = self.fetch_retained_page(&spool.page_budget(), control).await;
        let page = match page {
            Ok(page) => Ok(spool_retained_page(spool, index, page).await),
            Err(error) => Err(error),
        };
        (page, receipts)
    }

    pub async fn fetch_retained_page(
        &self,
        budget: &StreamPageBudget,
        control: &OperationControl,
    ) -> (Result<RetainedCursorPage, CursorPageError>, Vec<AuditReceipt>) {
        let Some(mut lease) = budget.reserve(MAX_QUERY_RESULT_BYTES) else {
            return (Err(CursorPageError::BudgetFull), Vec::new());
        };
        let fetched = self.fetch_page_with_audit(control).await;
        let page = fetched.result.map_err(CursorPageError::Driver).and_then(|page| {
            let result = Arc::new(page.result);
            if !lease.resize_page(&result) {
                return Err(CursorPageError::PageTooLarge);
            }
            Ok(RetainedCursorPage {
                result,
                messages: page.messages,
                has_next_page: page.has_next_page,
                lease,
            })
        });
        (page, fetched.audit_receipts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interactive_session::StatementTarget;

    #[tokio::test]
    async fn spooling_keeps_the_page_and_lease_even_when_the_write_fails() {
        let spool = bookie_results::stream_result_spool::StreamResultSpoolManager::default()
            .create()
            .unwrap();
        let result = Arc::new(QueryResult {
            columns: Vec::new(),
            rows: vec![vec![bookie_core::Value::Text("exact".into())]].into(),
            truncated: false,
        });
        let budget = spool.page_budget();
        let page = RetainedCursorPage {
            lease: budget.retain(&result).unwrap(),
            result: result.clone(),
            messages: ServerMessages::default(),
            has_next_page: true,
        };
        let stored = spool_retained_page(&spool, 0, page).await;
        assert!(stored.spool_result.is_ok());
        assert_eq!(spool.load_page(0, vec![]).await.unwrap().rows, result.rows);
        let failed = spool_retained_page(&spool, 0, stored.page).await;
        assert!(matches!(failed.spool_result, Err(StreamResultSpoolError::OutOfOrder)));
        assert_eq!(failed.page.result.rows, result.rows);
        assert!(budget.used_bytes() > 0);
        drop(failed);
        assert_eq!(budget.used_bytes(), 0);
    }

    #[tokio::test]
    async fn cursor_fetch_checks_capacity_first_and_releases_it_after_an_error() {
        let cursor = StatementCursor {
            target: StatementTarget::Session {
                id: uuid::Uuid::new_v4(),
                shared: Arc::new(tokio::sync::Mutex::new(None)),
            },
            id: bookie_core::QueryCursorId::new(),
            owned_session: false,
        };
        let control = OperationControl::with_timeout(std::time::Duration::from_secs(1));
        let unavailable = StreamPageBudget::new(MAX_QUERY_RESULT_BYTES - 1);
        let (result, receipts) = cursor.fetch_retained_page(&unavailable, &control).await;
        assert!(matches!(result, Err(CursorPageError::BudgetFull)));
        assert!(receipts.is_empty());
        assert_eq!(unavailable.used_bytes(), 0);

        let available = StreamPageBudget::new(MAX_QUERY_RESULT_BYTES);
        let (result, receipts) = cursor.fetch_retained_page(&available, &control).await;
        assert!(matches!(
            result,
            Err(CursorPageError::Driver(DriverError::Unsupported(_)))
        ));
        assert!(receipts.is_empty());
        assert_eq!(available.used_bytes(), 0);
    }
}
