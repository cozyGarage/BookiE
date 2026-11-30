use std::sync::Weak;

use bookie_core::{ColumnInfo, QueryResult};

use crate::resident_pages::ResidentPageStore;
use crate::stream_export::StreamExportRequest;
use crate::stream_page_cache::StreamTerminal;
use crate::stream_result_spool::StreamResultSpool;

#[derive(Debug, Clone)]
pub struct StreamedResult<Failure> {
    pub pages: Vec<Weak<QueryResult>>,
    pub page_indices: Vec<u64>,
    pub page_row_counts: Vec<usize>,
    pub page_row_starts: Vec<usize>,
    pub retained_rows: usize,
    pub columns: Vec<ColumnInfo>,
    pub total_pages: u64,
    pub total_rows: usize,
    pub terminal: StreamTerminal<Failure>,
    pub export: Option<StreamExportRequest>,
    pub generation: u64,
    pub spool: Option<StreamResultSpool>,
    pub resident_pages: ResidentPageStore,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream_result_spool::StreamResultSpoolManager;

    #[test]
    fn cloned_result_keeps_its_spool_until_the_last_owner_drops() {
        let manager = StreamResultSpoolManager::default();
        let spool = manager.create().unwrap();
        let page = QueryResult {
            columns: vec![],
            rows: vec![vec![]].into(),
            truncated: false,
        };
        spool.append_page_sync(0, &page).unwrap();
        let result = StreamedResult::<()> {
            pages: vec![],
            page_indices: vec![],
            page_row_counts: vec![1],
            page_row_starts: vec![1],
            retained_rows: 0,
            columns: vec![],
            total_pages: 1,
            total_rows: 1,
            terminal: StreamTerminal::Complete,
            export: None,
            generation: 1,
            spool: Some(spool),
            resident_pages: ResidentPageStore::default(),
        };
        let copy = result.clone();
        drop(result);
        assert!(manager.reserved_bytes() > 0);
        drop(copy);
        assert_eq!(manager.reserved_bytes(), 0);
    }
}
