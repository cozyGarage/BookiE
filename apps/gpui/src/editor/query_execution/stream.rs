use std::time::{Instant, SystemTime};

use bookie_app_services::interactive_session::{
    CursorPageError, CursorStreamFailure, CursorStreamTerminal, SpooledCursorPage,
};
use bookie_gpui::streamed_source::StreamedSource;
use tokio::sync::{mpsc, oneshot};

use super::*;

pub(crate) struct PageEvent {
    pub index: u64,
    pub page: SpooledCursorPage,
    pub source: Arc<StreamedSource>,
    pub accepted: oneshot::Sender<bool>,
}

impl Execution {
    pub fn can_stream(&self, driver: &str) -> bool {
        matches!(self.statements.as_slice(), [sql] if bookie_gpui::live::editor_stream_candidate(sql, driver, true))
    }

    pub fn stream(
        self,
        session: &Arc<LiveSession>,
        cancel: CancellationToken,
        inbox: mpsc::Sender<PageEvent>,
    ) -> Result<CursorStreamTerminal, QueryFailure> {
        let [sql] = self.statements.as_slice() else {
            return Err("Only one statement can be streamed at a time".into());
        };
        let spool = StreamedSource::create_spool()
            .map_err(|_| QueryFailure::from("Temporary result storage is unavailable"))?;
        let (started, clock) = (Instant::now(), SystemTime::now());
        let mut source = None;
        let result = session
            .run_editor_stream(
                sql,
                &self.params,
                self.schema.as_deref(),
                &spool,
                &statement_control(&cancel, session.query_timeout_secs()),
                |index, page| {
                    let source = source
                        .get_or_insert_with(|| {
                            Arc::new(StreamedSource::new(
                                sql.clone(),
                                page.page.result.columns.clone(),
                                spool.clone(),
                            ))
                        })
                        .clone();
                    send_page(&inbox, index, page, source)
                },
            )
            .map(|result| {
                if let Some(error) = result.cleanup_error {
                    bookie_app_services::driver_diagnostics::warn_driver_cleanup(&error, "finish");
                }
                result.terminal
            });
        let rows = match &result {
            Ok(CursorStreamTerminal::Complete) => source.as_ref().and_then(|source| i64::try_from(source.total()).ok()),
            _ => None,
        };
        let error = match &result {
            Ok(CursorStreamTerminal::Complete) => None,
            Ok(CursorStreamTerminal::Cancelled) => Some("Query cancelled".into()),
            Ok(CursorStreamTerminal::TimedOut) => Some("Query timed out".into()),
            Ok(CursorStreamTerminal::Failed(failure)) => Some(stream_failure(failure).message),
            Err(error) => Some(error.message.clone()),
        };
        session.record_history(sql, clock, started.elapsed(), rows, error);
        result
    }
}

async fn send_page(
    inbox: &mpsc::Sender<PageEvent>,
    index: u64,
    page: SpooledCursorPage,
    source: Arc<StreamedSource>,
) -> bool {
    let (accepted, answer) = oneshot::channel();
    inbox
        .send(PageEvent {
            index,
            page,
            source,
            accepted,
        })
        .await
        .is_ok()
        && answer.await.unwrap_or(false)
}

pub(crate) fn stream_failure(failure: &CursorStreamFailure) -> QueryFailure {
    use bookie_app_services::driver_error_presentation::classify;
    match failure {
        CursorStreamFailure::Page(CursorPageError::Driver(error) | CursorPageError::BeforeDispatch(error))
        | CursorStreamFailure::Finish(error) => QueryFailure::from(classify(error)),
        CursorStreamFailure::Page(CursorPageError::BudgetFull) => "The result memory budget is full".into(),
        CursorStreamFailure::Page(CursorPageError::PageTooLarge) | CursorStreamFailure::Truncated => {
            "A result page exceeded the memory limit".into()
        }
        CursorStreamFailure::Spool => "BookiE could not save the complete result in temporary storage".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bookie_app_services::interactive_session::RetainedCursorPage;
    use bookie_core::QueryResult;

    #[test]
    fn editor_page_delivery_waits_for_the_receiver_and_honors_rejection() {
        bookie_app_services::service_runtime::block_on(async {
            let spool = StreamedSource::create_spool().unwrap();
            let source = Arc::new(StreamedSource::new("SELECT 1".into(), vec![], spool.clone()));
            let result = Arc::new(QueryResult {
                columns: vec![],
                rows: vec![vec![]].into(),
                truncated: false,
            });
            let lease = spool.page_budget().retain(&result).unwrap();
            let page = SpooledCursorPage {
                page: RetainedCursorPage {
                    result,
                    messages: Default::default(),
                    has_next_page: false,
                    lease,
                },
                spool_result: Ok(()),
            };
            let (send, mut receive) = mpsc::channel(1);
            let mut delivery = std::pin::pin!(send_page(&send, 0, page, source));
            assert!(std::future::poll_fn(|cx| std::task::Poll::Ready(delivery.as_mut().poll(cx).is_pending())).await);
            let event = receive.recv().await.unwrap();
            event.accepted.send(false).unwrap();
            assert!(!delivery.await);
            Ok::<_, String>(())
        })
        .unwrap();
    }
}
