use std::sync::Arc;

use bookie_core::{DriverError, MAX_QUERY_RESULT_BYTES, OperationControl, QueryResult, ServerMessages};
use bookie_policy::AuditReceipt;
use bookie_results::stream_page_budget::{StreamPageBudget, StreamPageLease};

use super::StatementCursor;

pub struct RetainedCursorPage {
    pub result: Arc<QueryResult>,
    pub messages: ServerMessages,
    pub has_next_page: bool,
    pub lease: StreamPageLease,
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
