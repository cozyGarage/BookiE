use std::sync::Arc;

use bookie_core::{ColumnInfo, QueryResult};

use crate::stream_page_budget::StreamPageLease;
use crate::stream_result_spool::StreamResultSpool;

#[derive(Debug, Clone)]
pub struct StreamExportQuery {
    pub driver_id: String,
    pub suggested_name: String,
}

#[derive(Debug, Clone)]
pub struct StreamExportRequest {
    pub query: StreamExportQuery,
    pub columns: Vec<ColumnInfo>,
    pub spool: Option<StreamResultSpool>,
    pub total_rows: usize,
    pub current_page: Option<StreamExportPage>,
    pub filtered: bool,
}

#[derive(Debug, Clone)]
pub struct StreamExportPage {
    pub result: Arc<QueryResult>,
    pub _lease: StreamPageLease,
}
