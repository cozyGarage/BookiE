use async_trait::async_trait;
use bookie_core::{
    ConnectOptions, DriverError, MAX_QUERY_ROWS, OperationControl, QueryResult, QueryResultBatch, Value,
    check_pre_dispatch,
};

use crate::attention;
use crate::variant_guard::is_unsupported_result;
use crate::{MssqlClient, open_for, run_batch_sets, run_query_sets};

pub(crate) struct MssqlSession {
    client: Option<MssqlClient>,
}

pub(crate) async fn open(options: &ConnectOptions) -> Result<Box<dyn bookie_core::Session>, DriverError> {
    let client = open_for(options).await?;
    Ok(Box::new(MssqlSession { client: Some(client) }))
}

impl MssqlSession {
    async fn run(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
        retain_additional_sets: bool,
    ) -> Result<QueryResultBatch, DriverError> {
        check_pre_dispatch(control)?;
        let mut client = self
            .client
            .take()
            .ok_or_else(|| DriverError::Internal("the session's connection was lost".into()))?;
        let result: Result<QueryResultBatch, DriverError> = async {
            attention::with_attention!(client, control, async {
                match params.is_empty() {
                    true => run_batch_sets(&mut client, sql, MAX_QUERY_ROWS, retain_additional_sets).await,
                    false => run_query_sets(&mut client, sql, params, MAX_QUERY_ROWS, retain_additional_sets).await,
                }
            })
        }
        .await;
        if !matches!(
            result,
            Err(DriverError::OperationOutcomeUnknown { .. }
                | DriverError::Disconnected
                | DriverError::SessionEndedByServer { .. }
                | DriverError::TransactionRolledBackByServer { .. })
        ) && !result.as_ref().is_err_and(is_unsupported_result)
        {
            self.client = Some(client);
        }
        result
    }
}

#[async_trait]
impl bookie_core::Session for MssqlSession {
    async fn query_params_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResult, DriverError> {
        self.run(sql, params, control, false)
            .await
            .map(QueryResultBatch::into_first)
    }

    async fn query_result_sets_params_controlled(
        &mut self,
        sql: &str,
        params: &[Value],
        control: &OperationControl,
    ) -> Result<QueryResultBatch, DriverError> {
        self.run(sql, params, control, true).await
    }

    fn is_usable(&self) -> bool {
        self.client.is_some()
    }

    async fn close(mut self: Box<Self>) -> Result<(), DriverError> {
        if let Some(client) = self.client.take() {
            let _ = client.close().await;
        }
        Ok(())
    }
}
