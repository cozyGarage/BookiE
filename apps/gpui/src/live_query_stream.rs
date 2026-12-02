use std::future::Future;

use bookie_app_services::driver_error_presentation::classify;
use bookie_app_services::interactive_session::{
    CursorStreamResult, SpooledCursorPage, StatementTarget, lock_session, merge_audit_receipts,
    open_query_cursor_on_target, stream_cursor_pages,
};
use bookie_core::{DriverError, OperationControl, Value};
use bookie_results::stream_result_spool::StreamResultSpool;

use super::{LiveSession, QueryFailure};

pub fn editor_stream_candidate(sql: &str, driver_id: &str, single_statement: bool) -> bool {
    let registry = drivers_registry::default_registry();
    let supported = registry
        .get(driver_id)
        .is_some_and(|driver| driver.supports_streaming_query_cursor());
    bookie_app_services::stream_functions::stream_candidate(sql, driver_id, supported, single_statement)
}

impl LiveSession {
    pub fn run_editor_stream<F, Fut>(
        &self,
        sql: &str,
        params: &[Value],
        schema: Option<&str>,
        spool: &StreamResultSpool,
        control: &OperationControl,
        on_page: F,
    ) -> Result<CursorStreamResult, QueryFailure>
    where
        F: FnMut(u64, SpooledCursorPage) -> Fut,
        Fut: Future<Output = bool>,
    {
        if !editor_stream_candidate(sql, &self.driver_id, true) {
            return Err(QueryFailure::from("This statement cannot be streamed"));
        }
        let shared = self.open_editor_session(control)?;
        self.runtime.block_on(async {
            let mut schema_receipts = Vec::new();
            if let Some(schema) = schema {
                let applied = async {
                    let mut handle = lock_session(&shared, control).await?;
                    let session = handle.as_mut().ok_or(DriverError::Disconnected)?;
                    let applied = session.query_result_sets_with_audit(schema, &[], control).await;
                    applied.result.map(|_| applied.audit_receipts)
                }
                .await;
                match applied {
                    Ok(receipts) => schema_receipts = receipts,
                    Err(error) => {
                        if let Err(cleanup) = tokio::time::timeout(
                            super::PAGE_TIMEOUT,
                            bookie_app_services::interactive_session::close_for_teardown(shared),
                        )
                        .await
                        .unwrap_or(Err(DriverError::TimedOut))
                        {
                            bookie_app_services::driver_diagnostics::warn_driver_cleanup(&cleanup, "setup_close");
                        }
                        let mut failure = QueryFailure::from(classify(&error));
                        failure.message = format!("Could not apply the selected schema: {}", failure.message);
                        failure.position = None;
                        return Err(failure);
                    }
                }
            }
            let target = StatementTarget::Session {
                id: uuid::Uuid::new_v4(),
                shared,
            };
            let opened = open_query_cursor_on_target(target, true, sql, params, control).await;
            let cursor = opened
                .result
                .map_err(|error| QueryFailure::from(classify(&error)))?
                .ok_or_else(|| QueryFailure::from("The server could not open a cursor for this query"))?;
            merge_audit_receipts(&mut schema_receipts, opened.audit_receipts);
            let mut streamed = stream_cursor_pages(cursor, spool, control, on_page).await;
            merge_audit_receipts(&mut schema_receipts, streamed.audit_receipts);
            streamed.audit_receipts = schema_receipts;
            Ok(streamed)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_eligible_single_postgres_reads_enter_the_live_cursor_path() {
        let query = "SELECT i FROM generate_series(1, 200000) AS i ORDER BY i LIMIT 120000 OFFSET 2";
        assert!(editor_stream_candidate(query, "postgres", true));
        assert!(!editor_stream_candidate(query, "postgres", false));
        assert!(!editor_stream_candidate(query, "sqlite", true));
        assert!(!editor_stream_candidate("SELECT archive_rows()", "postgres", true));
        assert!(!editor_stream_candidate(
            "SELECT * FROM items FOR UPDATE",
            "postgres",
            true
        ));
        assert!(!editor_stream_candidate(
            "UPDATE items SET n = 1 RETURNING n",
            "postgres",
            true
        ));
    }
}
